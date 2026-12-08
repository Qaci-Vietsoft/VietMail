//! OpenPGP private-key operations delegated to `ports::KeyProvider` (`gpg-agent` `PKSIGN` /
//! `PKDECRYPT` on Windows): the secret key and its PIN never enter this process.

use pgp::composed::PlainSessionKey;
use pgp::crypto::hash::HashAlgorithm;
use pgp::crypto::public_key::PublicKeyAlgorithm;
use pgp::crypto::sym::SymmetricKeyAlgorithm;
use pgp::packet::PublicKeyEncryptedSessionKey;
use pgp::types::{
    EcdhPublicParams, Fingerprint, KeyDetails, KeyId, KeyVersion, Mpi, Password, PkeskBytes, PublicParams,
    SignatureBytes, SigningKey, Timestamp,
};
use vietmail_core_types::{CryptoFeature, ErrorCode};
use vietmail_ports::{KeyEncryptionAlgorithm, KeyHandle, KeyProvider, SignatureAlgorithm};
use zeroize::Zeroizing;

/// A public (sub)key whose secret half lives in the key provider.
pub(crate) struct DelegatedKey<'a, K: KeyDetails> {
    pub key: &'a K,
    pub provider: &'a dyn KeyProvider,
    pub handle: &'a KeyHandle,
}

impl<K: KeyDetails> KeyDetails for DelegatedKey<'_, K> {
    fn version(&self) -> KeyVersion {
        self.key.version()
    }
    fn legacy_key_id(&self) -> KeyId {
        self.key.legacy_key_id()
    }
    fn fingerprint(&self) -> Fingerprint {
        self.key.fingerprint()
    }
    fn algorithm(&self) -> PublicKeyAlgorithm {
        self.key.algorithm()
    }
    fn created_at(&self) -> Timestamp {
        self.key.created_at()
    }
    fn legacy_v3_expiration_days(&self) -> Option<u16> {
        self.key.legacy_v3_expiration_days()
    }
    fn public_params(&self) -> &PublicParams {
        self.key.public_params()
    }
}

impl<K: KeyDetails> std::fmt::Debug for DelegatedKey<'_, K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DelegatedKey").field("key", self.key).field("handle", self.handle).finish_non_exhaustive()
    }
}

fn provider_error(e: ErrorCode) -> pgp::errors::Error {
    pgp::errors::Error::Message { message: format!("key provider: {e}"), backtrace: None }
}

/// The signature scheme the provider is asked for, for this key and digest.
fn scheme(alg: PublicKeyAlgorithm, hash: HashAlgorithm) -> Option<SignatureAlgorithm> {
    match (alg, hash) {
        (PublicKeyAlgorithm::RSA | PublicKeyAlgorithm::RSASign, HashAlgorithm::Sha256) => Some(SignatureAlgorithm::RsaPkcs1Sha256),
        (PublicKeyAlgorithm::RSA | PublicKeyAlgorithm::RSASign, HashAlgorithm::Sha384) => Some(SignatureAlgorithm::RsaPkcs1Sha384),
        (PublicKeyAlgorithm::RSA | PublicKeyAlgorithm::RSASign, HashAlgorithm::Sha512) => Some(SignatureAlgorithm::RsaPkcs1Sha512),
        (PublicKeyAlgorithm::EdDSALegacy | PublicKeyAlgorithm::Ed25519, _) => Some(SignatureAlgorithm::Ed25519),
        (PublicKeyAlgorithm::ECDSA, HashAlgorithm::Sha256) => Some(SignatureAlgorithm::EcdsaP256Sha256),
        (PublicKeyAlgorithm::ECDSA, HashAlgorithm::Sha384) => Some(SignatureAlgorithm::EcdsaP384Sha384),
        _ => None,
    }
}

impl<K: KeyDetails> SigningKey for DelegatedKey<'_, K> {
    fn sign(&self, _key_pw: &Password, hash: HashAlgorithm, data: &[u8]) -> pgp::errors::Result<SignatureBytes> {
        let alg = self.key.algorithm();
        let scheme = scheme(alg, hash).ok_or_else(|| provider_error(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType }))?;
        let raw = self.provider.sign_digest(self.handle, scheme, data).map_err(provider_error)?;
        Ok(match alg {
            PublicKeyAlgorithm::Ed25519 => SignatureBytes::Native(raw.into()),
            PublicKeyAlgorithm::EdDSALegacy | PublicKeyAlgorithm::ECDSA => {
                // r ‖ s, each half of the signature.
                let (r, s) = raw.split_at(raw.len() / 2);
                SignatureBytes::Mpis(vec![Mpi::from_slice(r), Mpi::from_slice(s)])
            }
            _ => SignatureBytes::Mpis(vec![Mpi::from_slice(&raw)]),
        })
    }

    fn hash_alg(&self) -> HashAlgorithm {
        HashAlgorithm::Sha256
    }
}

/// Reads `algo ‖ key ‖ checksum` (a v3 PKESK session key) and checks the checksum.
fn session_key_v3(decoded: &[u8]) -> Result<PlainSessionKey, ErrorCode> {
    let failed = ErrorCode::CryptoDecryptionFailed;
    let (alg, rest) = decoded.split_first().ok_or(failed.clone())?;
    if rest.len() < 3 {
        return Err(failed);
    }
    let (key, checksum) = rest.split_at(rest.len() - 2);
    let sum = key.iter().fold(0u16, |acc, b| acc.wrapping_add(u16::from(*b)));
    if checksum != sum.to_be_bytes() {
        return Err(failed);
    }
    let sym_alg = SymmetricKeyAlgorithm::from(*alg);
    if sym_alg.key_size() != key.len() {
        return Err(failed);
    }
    Ok(PlainSessionKey::V3_4 { sym_alg, key: key.into() })
}

/// Recovers the session key of `pkesk`, addressed to `key`, through the provider.
pub(crate) fn decrypt_session_key<K: KeyDetails>(
    pkesk: &PublicKeyEncryptedSessionKey,
    key: &K,
    provider: &dyn KeyProvider,
    handle: &KeyHandle,
) -> Result<PlainSessionKey, ErrorCode> {
    let unsupported = ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType };
    let values = pkesk.values().map_err(|_| ErrorCode::CryptoMalformed)?;
    match (values, key.public_params()) {
        (PkeskBytes::Rsa { mpi }, PublicParams::RSA(_)) => {
            let decoded = provider.decrypt_key(handle, KeyEncryptionAlgorithm::RsaPkcs1v15, mpi.as_ref())?;
            session_key_v3(&decoded)
        }
        (
            PkeskBytes::Ecdh { public_point, encrypted_session_key },
            PublicParams::ECDH(params @ EcdhPublicParams::Curve25519Legacy { hash, alg_sym, .. }),
        ) => {
            let shared = provider.decrypt_key(handle, KeyEncryptionAlgorithm::X25519, public_point.as_ref())?;
            let fingerprint = key.fingerprint();
            let decoded: Zeroizing<Vec<u8>> = pgp::crypto::ecdh::derive_session_key(
                &shared,
                encrypted_session_key,
                encrypted_session_key.len(),
                params.curve(),
                *hash,
                *alg_sym,
                fingerprint.as_bytes(),
            )
            .map_err(|_| ErrorCode::CryptoDecryptionFailed)?;
            session_key_v3(&decoded)
        }
        _ => Err(unsupported),
    }
}
