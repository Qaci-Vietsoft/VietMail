//! The adapter on a keychain file of its own: the login keychain and the user's trust settings
//! are not touched, and macOS may not ask anything while a test runs.
#![allow(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::{Mutex, MutexGuard, PoisonError};

use core_foundation::base::TCFType;
use security_framework::key::SecKey;
use security_framework::os::macos::keychain::{CreateOptions, KeychainUserInteractionLock};
use security_framework_sys::base::SecKeychainRef;
use vietmail_core_types::{EmailAddress, InputField, SignatureCoverage, SignatureStatus};
use vietmail_smime::{ContentCipher, Signer, VerifyContext, decrypt, encrypt, sign_detached, verify_detached};

use super::*;

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecKeychainDelete(keychain: SecKeychainRef) -> i32;
}

/// 2026-12-08, inside the fixtures' validity (the `old` certificate expired in 2021).
const NOW: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_796_688_000);
const PASSWORD: &str = "mật-khẩu-thử";

fn fx(name: &str) -> Vec<u8> {
    std::fs::read(format!("{}/../../testdata/crypto/smime/{name}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

/// Forbidding prompts is a setting of the whole process, so the tests take turns.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A keychain file unique to the test, deleted on drop.
struct TestStore {
    store: KeychainCertStore,
    keychain: SecKeychain,
    _no_prompts: KeychainUserInteractionLock,
    _dir: tempfile::TempDir,
    _turn: MutexGuard<'static, ()>,
}

impl TestStore {
    fn new() -> Self {
        let turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
        let no_prompts = SecKeychain::disable_user_interaction().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let keychain = CreateOptions::new().password("test").create(dir.path().join("test.keychain")).unwrap();
        let store = KeychainCertStore::isolated(keychain.clone(), vec![fx("ca.der")]);
        Self { store, keychain, _no_prompts: no_prompts, _dir: dir, _turn: turn }
    }

    fn import(&self, name: &str) -> CertMetadata {
        self.store.import_pkcs12(&fx(name), &SecretString::new(PASSWORD.to_owned())).unwrap()
    }

    fn handle(&self, der: &str) -> KeyHandle {
        self.store.list_keys().unwrap().into_iter().find(|k| k.public == fx(der)).unwrap().handle
    }

    fn key(&self, der: &str) -> SecKey {
        self.store.private_key(&self.handle(der)).unwrap()
    }
}

impl Drop for TestStore {
    fn drop(&mut self) {
        // SAFETY: a keychain this test created; the call also takes it off the search list.
        unsafe { SecKeychainDelete(self.keychain.as_concrete_TypeRef()) };
    }
}

// ---- email-encryption › Nhập tệp chứng thư PKCS#12 và xóa mật khẩu khỏi RAM

#[test]
fn pkcs12_import_keeps_only_public_metadata_and_wipes_the_password_either_way() {
    let t = TestStore::new();
    let mut buf = Vec::new();
    let meta = t.store.import_with_buffer(&fx("alice.p12"), PASSWORD, &mut buf).unwrap();
    assert!(!buf.is_empty() && buf.iter().all(|&c| c == 0), "password buffer wiped after success");
    let expected = vietmail_smime::certificate_info(&fx("alice.der")).unwrap().metadata;
    assert_eq!(meta, expected);

    let mut buf = Vec::new();
    let err = t.store.import_with_buffer(&fx("alice.p12"), "sai mật khẩu", &mut buf).unwrap_err();
    assert_eq!(err, ErrorCode::InvalidInput { field: InputField::Password });
    assert!(!buf.is_empty() && buf.iter().all(|&c| c == 0), "password buffer wiped after failure");

    let keys = t.store.list_keys().unwrap();
    assert_eq!(keys.len(), 1);
    assert_eq!(keys[0].public, fx("alice.der"));
    assert!(keys[0].handle.0.len() == 40 && keys[0].handle.0.chars().all(|c| matches!(c, '0'..='9' | 'A'..='F')));
}

#[test]
fn an_imported_key_cannot_be_exported_and_a_second_import_changes_nothing() {
    let t = TestStore::new();
    for (p12, der) in [("alice.p12", "alice.der"), ("carol.p12", "carol.der")] {
        let first = t.import(p12);
        assert!(t.key(der).external_representation().is_none(), "{p12}");
        assert_eq!(t.import(p12), first, "{p12}");
    }
    assert_eq!(t.store.list_keys().unwrap().len(), 2);
}

/// The identity of `alice.p12` in the encryption older programs write (RC2, 3DES, SHA-1), which
/// macOS opens with another decoder.
#[test]
fn a_file_in_the_old_encryption_is_imported_the_same_way() {
    let t = TestStore::new();
    let file = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/alice-legacy.p12")).unwrap();
    let import = |password: &str| t.store.import_pkcs12(&file, &SecretString::new(password.to_owned()));
    assert_eq!(import("sai mật khẩu"), Err(ErrorCode::InvalidInput { field: InputField::Password }));
    let first = import(PASSWORD).unwrap();
    assert_eq!(first, vietmail_smime::certificate_info(&fx("alice.der")).unwrap().metadata);
    assert!(t.key("alice.der").external_representation().is_none());
    assert_eq!(import(PASSWORD).unwrap(), first);
    assert_eq!(t.store.list_keys().unwrap().len(), 1);
}

#[test]
fn a_file_that_is_not_pkcs12_is_malformed() {
    let t = TestStore::new();
    let err = t.store.import_pkcs12(b"not a certificate file", &SecretString::new(PASSWORD.to_owned())).unwrap_err();
    assert_eq!(err, ErrorCode::CryptoMalformed);
    assert!(t.store.list_keys().unwrap().is_empty());
}

// ---- email-encryption › Ký, mã hóa khi gửi và giải mã khi nhận thư S/MIME qua kho khóa hệ điều hành

#[test]
fn signing_and_decryption_are_delegated_to_the_keychain_for_rsa_and_ecdsa_keys() {
    let t = TestStore::new();
    let entity = fx("entity.txt");
    for (p12, der, from) in [("alice.p12", "alice.der", "alice@example.com"), ("carol.p12", "carol.der", "carol@example.com")] {
        t.import(p12);
        let handle = t.handle(der);
        let cert = fx(der);
        let signer = Signer { provider: &t.store, key: &handle, certificate: &cert, chain: &[] };
        let sig = sign_detached(&entity, &signer, NOW).unwrap();
        let from = [EmailAddress { name: None, addr: from.to_owned() }];
        let ctx = VerifyContext {
            from: &from,
            now: NOW,
            revocation: RevocationMode::Offline,
            chain: &t.store,
            coverage: SignatureCoverage::Whole,
        };
        let v = verify_detached(&entity, &sig, &ctx).unwrap();
        assert_eq!(v.report.status, SignatureStatus::Verified, "{p12}");
        assert!(!v.report.revocation_checked, "test CA publishes no CRL: never claimed checked");
    }
    for cipher in [ContentCipher::Aes256Cbc, ContentCipher::Aes256Gcm] {
        let der = encrypt(&entity, &[fx("alice.der").as_slice()], cipher).unwrap();
        assert_eq!(decrypt(&der, &t.store, &t.store.list_keys().unwrap()).unwrap().as_slice(), entity.as_slice());
    }
}

#[test]
fn every_rsa_scheme_works_and_wrong_data_gives_one_error() {
    let t = TestStore::new();
    t.import("alice.p12");
    let handle = t.handle("alice.der");
    let public = t.key("alice.der").public_key().unwrap();
    for (algorithm, check, digest) in [
        (SignatureAlgorithm::RsaPkcs1Sha256, Algorithm::RSASignatureDigestPKCS1v15SHA256, 32),
        (SignatureAlgorithm::RsaPkcs1Sha384, Algorithm::RSASignatureDigestPKCS1v15SHA384, 48),
        (SignatureAlgorithm::RsaPkcs1Sha512, Algorithm::RSASignatureDigestPKCS1v15SHA512, 64),
        (SignatureAlgorithm::RsaPssSha256, Algorithm::RSASignatureDigestPSSSHA256, 32),
    ] {
        let digest = vec![7u8; digest];
        let signature = t.store.sign_digest(&handle, algorithm, &digest).unwrap();
        assert!(public.verify_signature(check, &digest, &signature).unwrap(), "{algorithm:?}");
        assert_eq!(t.store.sign_digest(&handle, algorithm, &[7; 5]), Err(key_store()), "{algorithm:?}");
    }
    for (algorithm, wrap) in [
        (KeyEncryptionAlgorithm::RsaPkcs1v15, Algorithm::RSAEncryptionPKCS1),
        (KeyEncryptionAlgorithm::RsaOaepSha1, Algorithm::RSAEncryptionOAEPSHA1),
        (KeyEncryptionAlgorithm::RsaOaepSha256, Algorithm::RSAEncryptionOAEPSHA256),
    ] {
        let wrapped = public.encrypt_data(wrap, b"content key").unwrap();
        assert_eq!(t.store.decrypt_key(&handle, algorithm, &wrapped).unwrap().as_slice(), b"content key");
        for bad in [vec![0x42; wrapped.len()], vec![1; 3]] {
            assert_eq!(t.store.decrypt_key(&handle, algorithm, &bad), Err(ErrorCode::CryptoDecryptionFailed), "{algorithm:?}");
        }
    }
}

#[test]
fn ecdh_gives_both_sides_the_same_secret() {
    use p256::elliptic_curve::sec1::ToEncodedPoint;

    let t = TestStore::new();
    t.import("carol.p12");
    let handle = t.handle("carol.der");
    let ephemeral = p256::SecretKey::from_slice(&[0x11; 32]).unwrap();
    let point = ephemeral.public_key().to_encoded_point(false);
    let secret = t.store.decrypt_key(&handle, KeyEncryptionAlgorithm::EcdhP256, point.as_bytes()).unwrap();
    let carol = t.key("carol.der").public_key().unwrap().external_representation().unwrap();
    let carol = p256::PublicKey::from_sec1_bytes(carol.bytes()).unwrap();
    let expected = p256::ecdh::diffie_hellman(ephemeral.to_nonzero_scalar(), carol.as_affine());
    assert_eq!(secret.as_slice(), expected.raw_secret_bytes().as_slice());

    let mut off_curve = point.as_bytes().to_vec();
    off_curve[64] ^= 1;
    for (algorithm, bad) in [
        (KeyEncryptionAlgorithm::EcdhP256, off_curve.as_slice()),
        (KeyEncryptionAlgorithm::EcdhP256, &[]),
        (KeyEncryptionAlgorithm::EcdhP384, point.as_bytes()),
    ] {
        assert_eq!(t.store.decrypt_key(&handle, algorithm, bad), Err(ErrorCode::CryptoDecryptionFailed));
    }
}

// ---- email-encryption › Xác minh chữ ký S/MIME hợp lệ và từ chối chứng thư hết hạn hoặc lệch From

#[test]
fn os_chain_building_checks_anchor_validity_and_email_protection_eku() {
    let t = TestStore::new();
    let at = |der: &str, when| t.store.verify_email_protection(&fx(der), &[], when, RevocationMode::Offline).unwrap();
    let ok = at("alice.der", NOW);
    assert!(ok.trusted && ok.failure.is_none() && !ok.revocation_checked, "{ok:?}");
    assert_eq!(at("old.der", NOW).failure, Some(ChainFailure::Expired));
    assert_eq!(at("noeku.der", NOW).failure, Some(ChainFailure::MissingEmailProtectionEku));
    assert_eq!(at("alice.der", UtcTimestamp::from_unix_seconds(946_684_800)).failure, Some(ChainFailure::Expired));
    let document = t.store.verify_document_signing(&fx("noeku.der"), &[], NOW, RevocationMode::Offline).unwrap().unwrap();
    assert!(document.trusted && !document.revocation_checked, "a document needs no email usage: {document:?}");
    let system = KeychainCertStore::default();
    let v = system.verify_email_protection(&fx("alice.der"), &[], NOW, RevocationMode::Offline).unwrap();
    assert_eq!(v.failure, Some(ChainFailure::UntrustedRoot), "the test CA is not trusted by this machine");
    assert_eq!(
        t.store.verify_email_protection(b"not a certificate", &[], NOW, RevocationMode::Offline).unwrap().failure,
        Some(ChainFailure::Malformed)
    );
}

#[test]
fn an_issuer_that_may_not_issue_for_email_is_refused() {
    use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose};

    let ca = |name: &str, usages: Vec<ExtendedKeyUsagePurpose>| {
        let mut params = CertificateParams::new(Vec::new()).unwrap();
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = usages;
        params.not_before = rcgen::date_time_ymd(2026, 1, 1);
        params.not_after = rcgen::date_time_ymd(2028, 1, 1);
        (params, KeyPair::generate().unwrap())
    };
    let (root, root_key) = ca("Test root", Vec::new());
    let root_der = root.self_signed(&root_key).unwrap().der().to_vec();
    let root = Issuer::new(root, root_key);
    let t = TestStore::new();
    let store = KeychainCertStore::isolated(t.keychain.clone(), vec![root_der]);
    for (usages, failure) in [
        (vec![ExtendedKeyUsagePurpose::EmailProtection], None),
        (vec![ExtendedKeyUsagePurpose::ServerAuth], Some(ChainFailure::MissingEmailProtectionEku)),
    ] {
        let (issuing, issuing_key) = ca("Test issuing", usages);
        let issuing_der = issuing.signed_by(&issuing_key, &root).unwrap().der().to_vec();
        let issuing = Issuer::new(issuing, issuing_key);
        let mut leaf = CertificateParams::new(Vec::new()).unwrap();
        leaf.distinguished_name.push(DnType::CommonName, "Test person");
        leaf.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        leaf.extended_key_usages = vec![ExtendedKeyUsagePurpose::EmailProtection];
        leaf.not_before = rcgen::date_time_ymd(2026, 6, 1);
        leaf.not_after = rcgen::date_time_ymd(2027, 6, 1);
        let leaf_der = leaf.signed_by(&KeyPair::generate().unwrap(), &issuing).unwrap().der().to_vec();
        let v = store.verify_email_protection(&leaf_der, &[issuing_der], NOW, RevocationMode::Offline).unwrap();
        assert_eq!((v.trusted, v.failure, v.revocation_checked), (failure.is_none(), failure, false));
        let v = store.verify_email_protection(&leaf_der, &[], NOW, RevocationMode::Offline).unwrap();
        assert_eq!(v.failure, Some(ChainFailure::UntrustedRoot), "without the issuing CA there is no chain");
    }
}

#[test]
fn unknown_handles_and_unsupported_schemes_are_explicit_errors() {
    let t = TestStore::new();
    for unknown in ["00".repeat(20), "zz".to_owned()] {
        assert_eq!(
            t.store.sign_digest(&KeyHandle(unknown), SignatureAlgorithm::RsaPkcs1Sha256, &[0; 32]),
            Err(ErrorCode::CryptoIdentityMissing)
        );
    }
    let unsupported = ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType };
    assert_eq!(t.store.decrypt_key(&KeyHandle("zz".into()), KeyEncryptionAlgorithm::X25519, &[]), Err(unsupported.clone()));
    assert_eq!(t.store.sign_digest(&KeyHandle("zz".into()), SignatureAlgorithm::Ed25519, &[0; 32]), Err(unsupported));
}

/// Cài đặt › Bảo mật lists the user's real keychains and tokens. Machine-dependent:
/// `cargo test -p vietmail-platform-win -- --ignored`.
#[test]
#[ignore = "reads the real keychains of this machine"]
fn the_keychains_of_this_machine_are_listed() {
    let keys = KeychainCertStore::default().list_keys().unwrap();
    for k in &keys {
        let info = vietmail_smime::certificate_info(&k.public).map(|i| i.metadata.subject);
        println!("{} {:?}", k.handle.0, info);
    }
    println!("{} certificate(s) with a private key", keys.len());
}
