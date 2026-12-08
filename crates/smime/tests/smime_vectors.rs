//! S/MIME against independent vectors (OpenSSL 3.5 `cms`, see `testdata/crypto/generate.sh`) and
//! round trips through the crate's own writer.
//!
//! The key provider here is a software stand-in for Windows CNG holding throw-away test keys;
//! the real CNG / CryptoAPI adapters are exercised in `platform-win`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::HashMap;
use std::sync::Mutex;

use rsa::pkcs8::DecodePrivateKey;
use rsa::{Pkcs1v15Encrypt, Pkcs1v15Sign, RsaPrivateKey};
use vietmail_core_types::{
    CryptoAlgorithm, EmailAddress, ErrorCode, SignatureCoverage, SignatureStatus, UnverifiableReason, UtcTimestamp,
};
use vietmail_mime_codec::{ParseLimits, SecurePart, SignatureProtocol, secure_parts};
use vietmail_ports::{
    CertChainVerifier, CertMetadata, ChainFailure, ChainVerdict, KeyEncryptionAlgorithm, KeyHandle, KeyInfo,
    KeyProvider, RevocationMode, SecretBytes, SecretString, SignatureAlgorithm,
};
use vietmail_smime::{
    ContentCipher, Signer, Verification, VerifyContext, certificate_info, decrypt, encrypt, encrypt_entity,
    sign_detached, sign_entity, verify_detached, verify_opaque,
};
use zeroize::Zeroizing;

/// 2026-12-08T00:00:00Z.
const NOW: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_796_688_000);

fn fx(name: &str) -> Vec<u8> {
    let path = format!("{}/../../testdata/crypto/smime/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

enum SoftKey {
    Rsa(Box<RsaPrivateKey>),
    P256(p256::ecdsa::SigningKey),
}

/// Software stand-in for the OS key store: answers by handle, records every call.
#[derive(Default)]
struct SoftKeys {
    keys: HashMap<String, (Vec<u8>, SoftKey)>,
    calls: Mutex<Vec<String>>,
}

impl SoftKeys {
    fn with(names: &[&str]) -> Self {
        let mut s = Self::default();
        for n in names {
            let pkcs8 = fx(&format!("{n}.key.der"));
            let key = match RsaPrivateKey::from_pkcs8_der(&pkcs8) {
                Ok(k) => SoftKey::Rsa(Box::new(k)),
                Err(_) => SoftKey::P256(p256::ecdsa::SigningKey::from_pkcs8_der(&pkcs8).unwrap()),
            };
            s.keys.insert((*n).to_owned(), (fx(&format!("{n}.der")), key));
        }
        s
    }

    fn info(&self, name: &str) -> KeyInfo {
        KeyInfo { handle: KeyHandle(name.to_owned()), public: self.keys[name].0.clone() }
    }
}

impl KeyProvider for SoftKeys {
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        Ok(self.keys.keys().map(|k| self.info(k)).collect())
    }

    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        self.calls.lock().unwrap().push(format!("sign {} {algorithm:?}", key.0));
        match (&self.keys[&key.0].1, algorithm) {
            (SoftKey::Rsa(k), SignatureAlgorithm::RsaPkcs1Sha256) => {
                Ok(k.sign(Pkcs1v15Sign::new::<sha2::Sha256>(), digest).unwrap())
            }
            (SoftKey::P256(k), SignatureAlgorithm::EcdsaP256Sha256) => {
                use p256::ecdsa::signature::hazmat::PrehashSigner;
                let sig: p256::ecdsa::Signature = k.sign_prehash(digest).unwrap();
                Ok(sig.to_bytes().to_vec())
            }
            _ => Err(ErrorCode::CryptoMalformed),
        }
    }

    fn decrypt_key(&self, key: &KeyHandle, algorithm: KeyEncryptionAlgorithm, wrapped: &[u8]) -> Result<SecretBytes, ErrorCode> {
        self.calls.lock().unwrap().push(format!("decrypt {} {algorithm:?}", key.0));
        match (&self.keys[&key.0].1, algorithm) {
            (SoftKey::Rsa(k), KeyEncryptionAlgorithm::RsaPkcs1v15) => {
                k.decrypt(Pkcs1v15Encrypt, wrapped).map(Zeroizing::new).map_err(|_| ErrorCode::CryptoDecryptionFailed)
            }
            _ => Err(ErrorCode::CryptoMalformed),
        }
    }
}

/// Stand-in for the OS chain engine: returns a fixed verdict and records what it was asked.
struct Chain {
    verdict: ChainVerdict,
    asked: Mutex<Vec<(UtcTimestamp, RevocationMode, usize)>>,
}

impl Chain {
    fn new(trusted: bool, revocation_checked: bool, failure: Option<ChainFailure>) -> Self {
        Self { verdict: ChainVerdict { trusted, revocation_checked, failure }, asked: Mutex::new(Vec::new()) }
    }
    fn trusted() -> Self {
        Self::new(true, false, None)
    }
}

impl CertChainVerifier for Chain {
    fn verify_email_protection(
        &self,
        _leaf: &[u8],
        intermediates: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<ChainVerdict, ErrorCode> {
        self.asked.lock().unwrap().push((at, revocation, intermediates.len()));
        Ok(self.verdict)
    }

    fn import_pkcs12(&self, _pfx: &[u8], _password: &SecretString) -> Result<CertMetadata, ErrorCode> {
        Err(ErrorCode::CryptoMalformed)
    }
}

fn addr(a: &str) -> Vec<EmailAddress> {
    vec![EmailAddress { name: None, addr: a.to_owned() }]
}

fn ctx<'a>(from: &'a [EmailAddress], chain: &'a Chain, revocation: RevocationMode) -> VerifyContext<'a> {
    VerifyContext { from, now: NOW, revocation, chain, coverage: SignatureCoverage::Whole }
}

/// Verifies a `.eml` fixture the way the engine does: locate the layer, then check it.
fn verify_eml(name: &str, from: &str, chain: &Chain, revocation: RevocationMode) -> Result<Verification, ErrorCode> {
    let raw = fx(name);
    let from = addr(from);
    let c = ctx(&from, chain, revocation);
    match secure_parts(&raw, &ParseLimits::default()).unwrap().remove(0) {
        SecurePart::Signed { protocol: SignatureProtocol::Smime, content, signature } => {
            verify_detached(&content, &signature, &c)
        }
        SecurePart::SmimeOpaque { der } => verify_opaque(&der, &c),
        other => panic!("{name}: unexpected {other:?}"),
    }
}

fn status(v: &Result<Verification, ErrorCode>) -> SignatureStatus {
    v.as_ref().unwrap().report.status.clone()
}

fn smime_der(name: &str) -> Vec<u8> {
    match secure_parts(&fx(name), &ParseLimits::default()).unwrap().remove(0) {
        SecurePart::SmimeOpaque { der } => der,
        other => panic!("{name}: unexpected {other:?}"),
    }
}

// ---- email-encryption › Xác minh chữ ký S/MIME hợp lệ và từ chối chứng thư hết hạn hoặc lệch From

#[test]
fn openssl_signed_message_is_verified_and_reports_the_os_revocation_flag_unchanged() {
    for (revocation, checked) in [(RevocationMode::Offline, false), (RevocationMode::Online, true)] {
        let chain = Chain::new(true, checked, None);
        let v = verify_eml("signed-alice.eml", "Alice@Example.com", &chain, revocation).unwrap();
        assert_eq!(v.report.status, SignatureStatus::Verified);
        assert_eq!(v.report.revocation_checked, checked, "never faked: the OS flag passes through");
        assert_eq!(v.signer_certificate.as_deref(), Some(fx("alice.der").as_slice()));
        // The chain was judged at the signing time, with the mode asked for.
        let asked = chain.asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, revocation);
        assert!(asked[0].0 <= NOW);
    }
}

#[test]
fn ecdsa_p256_and_opaque_signed_data_verify() {
    let chain = Chain::trusted();
    assert_eq!(status(&verify_eml("signed-carol.eml", "carol@example.com", &chain, RevocationMode::Offline)), SignatureStatus::Verified);
    let v = verify_eml("signed-opaque.eml", "alice@example.com", &chain, RevocationMode::Offline).unwrap();
    assert_eq!(v.report.status, SignatureStatus::Verified);
    assert_eq!(v.content.as_deref(), Some(fx("entity.txt").as_slice()));
}

#[test]
fn content_changed_after_signing_is_tampered() {
    let chain = Chain::trusted();
    assert_eq!(
        status(&verify_eml("signed-tampered.eml", "alice@example.com", &chain, RevocationMode::Offline)),
        SignatureStatus::Tampered
    );
    assert!(chain.asked.lock().unwrap().is_empty(), "no trust question for a broken signature");
}

#[test]
fn expired_certificate_is_never_verified() {
    let chain = Chain::trusted();
    assert_eq!(
        status(&verify_eml("signed-old.eml", "old@example.com", &chain, RevocationMode::Offline)),
        SignatureStatus::Unverifiable { reason: UnverifiableReason::CertificateExpired }
    );
}

#[test]
fn signer_not_matching_from_is_never_verified() {
    let chain = Chain::trusted();
    assert_eq!(
        status(&verify_eml("signed-alice.eml", "mallory@example.com", &chain, RevocationMode::Offline)),
        SignatureStatus::Unverifiable { reason: UnverifiableReason::SignerMismatchesFrom }
    );
}

#[test]
fn a_chain_the_os_does_not_anchor_for_email_protection_is_never_verified() {
    let untrusted = Chain::new(false, false, Some(ChainFailure::UntrustedRoot));
    assert_eq!(
        status(&verify_eml("signed-alice.eml", "alice@example.com", &untrusted, RevocationMode::Offline)),
        SignatureStatus::ValidUntrustedSigner
    );
    let no_eku = Chain::new(false, false, Some(ChainFailure::MissingEmailProtectionEku));
    assert_eq!(
        status(&verify_eml("signed-noeku.eml", "noeku@example.com", &no_eku, RevocationMode::Offline)),
        SignatureStatus::Unverifiable { reason: UnverifiableReason::UntrustedChain }
    );
    let revoked = Chain::new(false, true, Some(ChainFailure::Revoked));
    let v = verify_eml("signed-alice.eml", "alice@example.com", &revoked, RevocationMode::Online).unwrap();
    assert_eq!(v.report.status, SignatureStatus::Unverifiable { reason: UnverifiableReason::UntrustedChain });
    assert!(v.report.revocation_checked);
}

#[test]
fn a_signature_covering_only_part_of_the_message_is_never_verified() {
    let raw = fx("signed-alice.eml");
    let SecurePart::Signed { content, signature, .. } = secure_parts(&raw, &ParseLimits::default()).unwrap().remove(0) else {
        panic!()
    };
    let from = addr("alice@example.com");
    let chain = Chain::trusted();
    let c = VerifyContext { coverage: SignatureCoverage::Partial, ..ctx(&from, &chain, RevocationMode::Offline) };
    let v = verify_detached(&content, &signature, &c).unwrap();
    assert_eq!(v.report.status, SignatureStatus::ValidUntrustedSigner);
    assert_eq!(v.report.coverage, SignatureCoverage::Partial);
}

// ---- email-encryption › Từ chối thuật toán mật mã yếu (S/MIME half)

#[test]
fn md5_sha1_and_short_rsa_signatures_are_refused_with_a_crypto_error() {
    let chain = Chain::trusted();
    for (name, from, algorithm) in [
        ("signed-md5.eml", "alice@example.com", CryptoAlgorithm::Md5),
        ("signed-sha1.eml", "alice@example.com", CryptoAlgorithm::Sha1),
        ("signed-weak-rsa.eml", "weak@example.com", CryptoAlgorithm::RsaKeyTooShort),
    ] {
        assert_eq!(
            verify_eml(name, from, &chain, RevocationMode::Offline),
            Err(ErrorCode::CryptoWeakAlgorithm { algorithm }),
            "{name}"
        );
    }
    assert!(chain.asked.lock().unwrap().is_empty());
}

#[test]
fn signing_with_or_encrypting_to_a_short_rsa_key_is_refused() {
    let keys = SoftKeys::with(&["weak"]);
    let weak_cert = fx("weak.der");
    let signer = Signer { provider: &keys, key: &KeyHandle("weak".into()), certificate: &weak_cert, chain: &[] };
    let weak = Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::RsaKeyTooShort });
    assert_eq!(sign_detached(b"x", &signer, NOW), weak);
    assert_eq!(encrypt(b"x", &[&weak_cert], ContentCipher::Aes256Cbc), weak);
    assert!(keys.calls.lock().unwrap().is_empty(), "the key store is never asked to use a weak key");
}

// ---- email-encryption › Ký, mã hóa khi gửi và giải mã khi nhận thư S/MIME qua kho khóa hệ điều hành

#[test]
fn openssl_cbc_and_gcm_messages_decrypt_through_the_key_provider() {
    let keys = SoftKeys::with(&["bob"]);
    let mine = [keys.info("bob")];
    for name in ["enveloped-cbc.eml", "auth-enveloped-gcm.eml"] {
        let plain = decrypt(&smime_der(name), &keys, &mine).unwrap();
        assert_eq!(plain.as_slice(), fx("entity.txt").as_slice(), "{name}");
    }
    assert_eq!(
        *keys.calls.lock().unwrap(),
        vec!["decrypt bob RsaPkcs1v15".to_owned(), "decrypt bob RsaPkcs1v15".to_owned()],
        "only the wrapped content key goes to the key store"
    );
}

#[test]
fn streaming_ber_input_from_other_clients_is_read() {
    let keys = SoftKeys::with(&["bob"]);
    let plain = decrypt(&fx("enveloped-stream.ber"), &keys, &[keys.info("bob")]).unwrap();
    assert_eq!(plain.as_slice(), fx("entity.txt").as_slice());
    let from = addr("alice@example.com");
    let chain = Chain::trusted();
    let v = verify_opaque(&fx("signed-opaque-stream.ber"), &ctx(&from, &chain, RevocationMode::Offline)).unwrap();
    assert_eq!(v.report.status, SignatureStatus::Verified);
    assert_eq!(v.content.as_deref(), Some(fx("entity.txt").as_slice()));
}

#[test]
fn legacy_ciphers_missing_keys_and_broken_tags_are_explicit_errors() {
    let keys = SoftKeys::with(&["bob", "alice"]);
    assert_eq!(
        decrypt(&smime_der("enveloped-3des.eml"), &keys, &[keys.info("bob")]),
        Err(ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::LegacyCipher })
    );
    assert_eq!(decrypt(&smime_der("enveloped-cbc.eml"), &keys, &[keys.info("alice")]), Err(ErrorCode::CryptoNoDecryptionKey));
    let mut gcm = smime_der("auth-enveloped-gcm.eml");
    let last = gcm.len() - 1; // the final byte belongs to the MAC
    gcm[last] ^= 1;
    assert_eq!(decrypt(&gcm, &keys, &[keys.info("bob")]), Err(ErrorCode::CryptoDecryptionFailed));
}

#[test]
fn own_signature_round_trips_and_announces_gcm() {
    let keys = SoftKeys::with(&["alice", "carol"]);
    let chain = Chain::trusted();
    for (name, from) in [("alice", "alice@example.com"), ("carol", "carol@example.com")] {
        let cert = fx(&format!("{name}.der"));
        let ca = fx("ca.der");
        let signer = Signer { provider: &keys, key: &KeyHandle(name.into()), certificate: &cert, chain: std::slice::from_ref(&ca) };
        let entity = fx("entity.txt");
        let signed = sign_entity(&entity, &signer, NOW).unwrap();
        let SecurePart::Signed { content, signature, .. } = secure_parts(&signed, &ParseLimits::default()).unwrap().remove(0) else {
            panic!("{name}: not multipart/signed")
        };
        assert_eq!(content, entity, "the signed bytes are the entity, unchanged");
        let from = addr(from);
        let v = verify_detached(&content, &signature, &ctx(&from, &chain, RevocationMode::Offline)).unwrap();
        assert_eq!(v.report.status, SignatureStatus::Verified, "{name}");
        assert!(v.capabilities.aes_gcm);
        assert_eq!(chain.asked.lock().unwrap().last().unwrap().2, 1, "the CA travels as an intermediate");
    }
    assert!(keys.calls.lock().unwrap().iter().all(|c| c.starts_with("sign ")));
}

#[test]
fn own_encryption_round_trips_for_every_recipient_and_both_ciphers() {
    let keys = SoftKeys::with(&["alice", "bob"]);
    let (alice, bob) = (fx("alice.der"), fx("bob.der"));
    let entity = fx("entity.txt");
    for cipher in [ContentCipher::Aes256Cbc, ContentCipher::Aes256Gcm] {
        let der = encrypt(&entity, &[&bob, &alice], cipher).unwrap();
        for who in ["bob", "alice"] {
            assert_eq!(decrypt(&der, &keys, &[keys.info(who)]).unwrap().as_slice(), entity.as_slice(), "{cipher:?} {who}");
        }
        let wrapped = encrypt_entity(&entity, &[&bob], cipher).unwrap();
        let SecurePart::SmimeOpaque { der } = secure_parts(&wrapped, &ParseLimits::default()).unwrap().remove(0) else {
            panic!("not application/pkcs7-mime")
        };
        assert_eq!(decrypt(&der, &keys, &[keys.info("bob")]).unwrap().as_slice(), entity.as_slice());
    }
}

#[test]
fn certificate_metadata_is_public_information_only() {
    let info = certificate_info(&fx("alice.der")).unwrap();
    assert_eq!(info.emails, vec!["alice@example.com".to_owned()]);
    assert!(info.metadata.subject.contains("CN=alice"));
    assert_eq!(info.metadata.fingerprint_sha256.len(), 64);
    assert!(info.metadata.not_before < NOW && NOW < info.metadata.not_after);
}

/// Writes this crate's output for a manual check with `openssl cms -verify / -decrypt`:
/// `VIETMAIL_SMIME_DUMP=<dir> cargo test -p vietmail-smime -- --ignored dump`.
#[test]
#[ignore = "manual interoperability check against OpenSSL"]
fn dump_for_openssl_interop() {
    let dir = std::env::var("VIETMAIL_SMIME_DUMP").unwrap();
    let keys = SoftKeys::with(&["alice"]);
    let (alice, bob) = (fx("alice.der"), fx("bob.der"));
    let signer = Signer { provider: &keys, key: &KeyHandle("alice".into()), certificate: &alice, chain: &[] };
    let entity = fx("entity.txt");
    let mut signed = b"From: alice@example.com\r\nMIME-Version: 1.0\r\n".to_vec();
    signed.extend(sign_entity(&entity, &signer, NOW).unwrap());
    std::fs::write(format!("{dir}/own-signed.eml"), signed).unwrap();
    std::fs::write(format!("{dir}/own-cbc.der"), encrypt(&entity, &[&bob], ContentCipher::Aes256Cbc).unwrap()).unwrap();
    std::fs::write(format!("{dir}/own-gcm.der"), encrypt(&entity, &[&bob], ContentCipher::Aes256Gcm).unwrap()).unwrap();
}
