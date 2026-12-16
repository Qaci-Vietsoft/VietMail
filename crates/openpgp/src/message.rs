//! PGP/MIME (RFC 3156): `multipart/signed`, `multipart/encrypted`, verification and decryption.

use pgp::composed::{ArmorOptions, DetachedSignature, Deserializable, Edata, Esk, Message, MessageBuilder, SignedPublicKey};
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::Signature;
use pgp::types::{KeyDetails, Password};
use vietmail_core_types::{
    CryptoFeature, EmailAddress, ErrorCode, SignatureCoverage, SignatureReport, SignatureStatus, UnverifiableReason,
    UtcTimestamp,
};
use vietmail_ports::{KeyHandle, KeyProvider, SecretBytes};
use zeroize::Zeroizing;

use crate::delegated::{DelegatedKey, decrypt_session_key};
use crate::keyring::{self, KeyTrust, PublicKeyring, fingerprint_hex};
use crate::policy;

/// The user's own OpenPGP key: the public certificate here, the secret halves in the provider.
pub struct OwnKey<'a> {
    pub provider: &'a dyn KeyProvider,
    /// The user's certificate (armored or binary).
    pub certificate: &'a [u8],
    /// The provider's handle (`gpg-agent` keygrip) of the signing key.
    pub signing: &'a KeyHandle,
    /// The provider's handle of the encryption subkey.
    pub decryption: &'a KeyHandle,
}

/// What verification needs besides the signature.
pub struct VerifyContext<'a> {
    /// The message's `From` addresses: a user ID of the signer must match one.
    pub from: &'a [EmailAddress],
    pub keyring: &'a PublicKeyring,
    pub now: UtcTimestamp,
    pub coverage: SignatureCoverage,
}

/// A verification verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verification {
    pub report: SignatureReport,
    /// The signer's primary fingerprint, when the key is in the keyring.
    pub signer: Option<String>,
}

/// A decrypted message: the inner MIME entity (wiped on drop) and, when it was signed inside
/// the encryption, the signature verdict (or why there is none).
#[derive(Debug)]
pub struct Decrypted {
    pub entity: SecretBytes,
    pub signature: Option<Result<Verification, ErrorCode>>,
}

fn malformed<E>(_: E) -> ErrorCode {
    ErrorCode::CryptoMalformed
}

pub(crate) fn own_certificate(bytes: &[u8]) -> Result<SignedPublicKey, ErrorCode> {
    keyring::parse_keys(bytes)?.into_iter().next().ok_or(ErrorCode::CryptoMalformed)
}

fn boundary(prefix: &str, seed: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(seed).iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("vm-{prefix}-{hex}")
}

/// Runs `f` with the user's signing key wrapped for delegation.
fn with_signer<T>(
    cert: &SignedPublicKey,
    own: &OwnKey<'_>,
    f: impl FnOnce(&dyn pgp::types::SigningKey) -> Result<T, ErrorCode>,
) -> Result<T, ErrorCode> {
    if cert.primary_key.algorithm().can_sign() {
        policy::check_key(&cert.primary_key)?;
        return f(&DelegatedKey { key: &cert.primary_key, provider: own.provider, handle: own.signing });
    }
    let now = policy::to_utc(pgp::types::Timestamp::now());
    let sub = cert
        .public_subkeys
        .iter()
        .find(|s| policy::signing_subkey_valid(s, now))
        .ok_or(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType })?;
    policy::check_key(&sub.key)?;
    f(&DelegatedKey { key: &sub.key, provider: own.provider, handle: own.signing })
}

/// Signs `entity` (CRLF MIME entity) and returns the `multipart/signed` entity (RFC 3156
/// section 5) with an armored detached SHA-256 signature.
///
/// # Errors
/// `crypto_weak_algorithm` for a short RSA key; the provider's error when signing fails.
pub fn sign_entity(entity: &[u8], own: &OwnKey<'_>) -> Result<Vec<u8>, ErrorCode> {
    let cert = own_certificate(own.certificate)?;
    let armored = with_signer(&cert, own, |key| {
        let sig = DetachedSignature::sign_binary_data(rand_core::OsRng, &Box::new(key), &Password::empty(), HashAlgorithm::Sha256, entity)
            .map_err(|_| ErrorCode::CryptoMalformed)?;
        sig.to_armored_string(ArmorOptions::default()).map_err(malformed)
    })?;
    let b = boundary("signed", armored.as_bytes());
    let mut out = format!(
        "Content-Type: multipart/signed; micalg=pgp-sha256; protocol=\"application/pgp-signature\";\r\n \
         boundary=\"{b}\"\r\n\r\nThis is an OpenPGP/MIME signed message (RFC 4880 and 3156)\r\n--{b}\r\n"
    )
    .into_bytes();
    out.extend_from_slice(entity);
    out.extend_from_slice(
        format!(
            "\r\n--{b}\r\nContent-Type: application/pgp-signature; name=\"signature.asc\"\r\n\
             Content-Description: OpenPGP digital signature\r\nContent-Disposition: attachment; filename=\"signature.asc\"\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(armored.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
    out.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
    Ok(out)
}

/// Encrypts `entity` to every recipient certificate and to the user's own key (the Sent copy
/// stays readable), optionally signed inside (RFC 3156 section 6.2, combined method), and returns
/// the `multipart/encrypted` entity.
///
/// # Errors
/// `crypto_weak_algorithm` for a short RSA subkey; `crypto_unsupported { key_type }` for a
/// certificate without a usable encryption subkey; `crypto_malformed` for unreadable keys.
pub fn encrypt_entity(entity: &[u8], recipients: &[&[u8]], own: &OwnKey<'_>, sign: bool) -> Result<Vec<u8>, ErrorCode> {
    let own_cert = own_certificate(own.certificate)?;
    let mut certs = Vec::with_capacity(recipients.len() + 1);
    for r in recipients {
        certs.push(own_certificate(r)?);
    }
    certs.push(own_cert.clone());
    let mut subkeys = Vec::with_capacity(certs.len());
    for c in &certs {
        subkeys.push(policy::encryption_subkey(c)?);
    }
    let build = |signer: Option<&dyn pgp::types::SigningKey>| -> Result<String, ErrorCode> {
        let mut builder = MessageBuilder::from_bytes("", entity.to_vec()).seipd_v1(rand_core::OsRng, SymmetricKeyAlgorithm::AES256);
        for sub in &subkeys {
            builder.encrypt_to_key(rand_core::OsRng, &sub.key).map_err(malformed)?;
        }
        if let Some(key) = signer {
            builder.sign(key, Password::empty(), HashAlgorithm::Sha256);
        }
        builder.to_armored_string(rand_core::OsRng, ArmorOptions::default()).map_err(|_| ErrorCode::CryptoMalformed)
    };
    let armored = if sign { with_signer(&own_cert, own, |k| build(Some(k)))? } else { build(None)? };
    let b = boundary("encrypted", armored.as_bytes());
    let mut out = format!(
        "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\";\r\n boundary=\"{b}\"\r\n\r\n\
         This is an OpenPGP/MIME encrypted message (RFC 4880 and 3156)\r\n--{b}\r\n\
         Content-Type: application/pgp-encrypted\r\nContent-Description: PGP/MIME version identification\r\n\r\n\
         Version: 1\r\n\r\n--{b}\r\nContent-Type: application/octet-stream; name=\"encrypted.asc\"\r\n\
         Content-Description: OpenPGP encrypted message\r\nContent-Disposition: inline; filename=\"encrypted.asc\"\r\n\r\n"
    )
    .into_bytes();
    out.extend_from_slice(armored.replace("\r\n", "\n").replace('\n', "\r\n").as_bytes());
    out.extend_from_slice(format!("\r\n--{b}--\r\n").as_bytes());
    Ok(out)
}

/// The key component handed to the cryptographic check.
enum IssuerKey<'a> {
    Primary(&'a pgp::packet::PublicKey),
    Subkey(&'a pgp::packet::PublicSubkey),
}

/// Which component of a certificate issued a signature.
enum Issuer {
    Primary,
    Subkey(usize),
}

fn issuer_of(sig: &Signature, key: &SignedPublicKey) -> Option<Issuer> {
    let fps: Vec<Vec<u8>> = sig.issuer_fingerprint().iter().map(|f| f.as_bytes().to_vec()).collect();
    let ids: Vec<Vec<u8>> = sig.issuer_key_id().iter().map(|k| k.as_ref().to_vec()).collect();
    let matches = |k: &dyn KeyDetails| fps.contains(&k.fingerprint().as_bytes().to_vec()) || ids.contains(&k.legacy_key_id().as_ref().to_vec());
    if matches(&key.primary_key) {
        return Some(Issuer::Primary);
    }
    key.public_subkeys.iter().position(|s| matches(&s.key)).map(Issuer::Subkey)
}

/// The unified verdict on one signature. `check` runs the cryptographic verification with the
/// issuing key.
fn judge(sig: &Signature, check: &dyn Fn(IssuerKey<'_>) -> bool, ctx: &VerifyContext<'_>) -> Result<Verification, ErrorCode> {
    policy::check_hash(sig.hash_alg())?;
    let report = |status| SignatureReport::new(status, false, ctx.coverage);
    let fps: Vec<Vec<u8>> = sig.issuer_fingerprint().iter().map(|f| f.as_bytes().to_vec()).collect();
    let ids: Vec<Vec<u8>> = sig.issuer_key_id().iter().map(|k| k.as_ref().to_vec()).collect();
    let Some((entry, key)) = ctx.keyring.signer(&fps, &ids) else {
        return Ok(Verification {
            report: report(SignatureStatus::Unverifiable { reason: UnverifiableReason::MissingSignerKey }),
            signer: None,
        });
    };
    let signer = Some(entry.fingerprint.clone());
    let at = sig.created().map(policy::to_utc).filter(|t| *t <= ctx.now).unwrap_or(ctx.now);
    let (intact, component_valid) = match issuer_of(sig, &key) {
        Some(Issuer::Primary) => {
            policy::check_key(&key.primary_key)?;
            (check(IssuerKey::Primary(&key.primary_key)), true)
        }
        Some(Issuer::Subkey(i)) => {
            let sub = key.public_subkeys.get(i).ok_or(ErrorCode::CryptoMalformed)?;
            policy::check_key(&sub.key)?;
            (check(IssuerKey::Subkey(&sub.key)), policy::signing_subkey_valid(sub, at))
        }
        None => return Err(ErrorCode::CryptoMalformed),
    };
    let status = if !intact {
        SignatureStatus::Tampered
    } else if !component_valid || !policy::primary_valid_at(&key, at) {
        SignatureStatus::Unverifiable { reason: UnverifiableReason::CertificateExpired }
    } else if !ctx.from.iter().any(|f| entry.emails.contains(&f.addr.to_ascii_lowercase())) {
        SignatureStatus::Unverifiable { reason: UnverifiableReason::SignerMismatchesFrom }
    } else if entry.trust == KeyTrust::Verified {
        SignatureStatus::Verified
    } else {
        // Intact, but the key was collected automatically and its fingerprint never confirmed.
        SignatureStatus::ValidUntrustedSigner
    };
    // OpenPGP has no online revocation service here: never claim it was checked.
    Ok(Verification { report: report(status), signer })
}

/// Verifies an armored (or binary) detached signature over `content`, the exact bytes of the
/// first part of a PGP/MIME `multipart/signed`.
///
/// # Errors
/// `crypto_weak_algorithm` for MD5 / SHA-1 digests or RSA < 2048 bits; `crypto_malformed`.
pub fn verify_detached(content: &[u8], signature: &[u8], ctx: &VerifyContext<'_>) -> Result<Verification, ErrorCode> {
    let (sig, _) = DetachedSignature::from_reader_single(signature).map_err(malformed)?;
    judge(
        &sig.signature,
        &|key| match key {
            IssuerKey::Primary(k) => sig.verify(k, content).is_ok(),
            IssuerKey::Subkey(k) => sig.verify(k, content).is_ok(),
        },
        ctx,
    )
}

/// Decrypts a PGP/MIME payload (armored or binary) with the user's key through the provider.
///
/// # Errors
/// `crypto_missing_mdc` for a packet without Modification Detection Code (refused before any
/// decryption); `crypto_no_decryption_key` when not addressed to the user;
/// `crypto_decryption_failed` for a wrong key or a failed integrity check (no plaintext is
/// released); `crypto_malformed`.
pub fn decrypt(data: &[u8], own: &OwnKey<'_>, ctx: &VerifyContext<'_>) -> Result<Decrypted, ErrorCode> {
    let (msg, _) = Message::from_reader(data).map_err(malformed)?;
    let Message::Encrypted { esk, edata, is_nested } = msg else {
        return Err(ErrorCode::CryptoMalformed);
    };
    if matches!(edata, Edata::SymEncryptedData { .. }) {
        return Err(ErrorCode::CryptoMissingMdc);
    }
    let cert = own_certificate(own.certificate)?;
    let target = esk.iter().find_map(|e| match e {
        Esk::PublicKeyEncryptedSessionKey(p) => {
            cert.public_subkeys.iter().find(|s| s.key.algorithm().can_encrypt() && p.match_identity(&s.key)).map(|s| (p, s))
        }
        Esk::SymKeyEncryptedSessionKey(_) => None,
    });
    let (pkesk, sub) = target.ok_or(ErrorCode::CryptoNoDecryptionKey)?;
    let session_key = decrypt_session_key(pkesk, &sub.key, own.provider, own.decryption)?;
    let mut msg = Message::Encrypted { esk, edata, is_nested }
        .decrypt_with_session_key(session_key)
        .map_err(|_| ErrorCode::CryptoDecryptionFailed)?;
    if msg.is_compressed() {
        msg = msg.decompress().map_err(malformed)?;
    }
    // Read to the end: the MDC is checked there, and a failure releases nothing.
    let entity = Zeroizing::new(msg.as_data_vec().map_err(|_| ErrorCode::CryptoDecryptionFailed)?);
    let signature = match &msg {
        Message::Signed { reader, .. } => {
            let sig = reader.signature(0).ok().flatten().cloned();
            sig.map(|sig| {
                judge(
                    &sig,
                    &|key| match key {
                        IssuerKey::Primary(k) => msg.verify(k).is_ok(),
                        IssuerKey::Subkey(k) => msg.verify(k).is_ok(),
                    },
                    ctx,
                )
            })
        }
        _ => None,
    };
    Ok(Decrypted { entity, signature })
}

/// The fingerprint (upper-case hex) of the first key in `data`.
///
/// # Errors
/// `crypto_malformed`.
pub fn certificate_fingerprint(data: &[u8]) -> Result<String, ErrorCode> {
    Ok(fingerprint_hex(own_certificate(data)?.primary_key.fingerprint().as_bytes()))
}
