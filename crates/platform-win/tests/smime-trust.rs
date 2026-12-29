//! Files configured as S/MIME trust anchors augment the chain engine of the system.
#![cfg(any(windows, target_os = "macos"))]
#![allow(clippy::unwrap_used)]

use p256::ecdsa::{Signature, SigningKey, signature::hazmat::PrehashSigner};
use p256::pkcs8::EncodePrivateKey;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair,
    KeyUsagePurpose, SanType,
};
use vietmail_core_types::{
    EmailAddress, ErrorCode, SignatureCoverage, SignatureStatus, UnverifiableReason, UtcTimestamp,
};
#[cfg(target_os = "macos")]
use vietmail_platform_win::cert_store::KeychainCertStore as SystemCertStore;
#[cfg(windows)]
use vietmail_platform_win::cng::WindowsCertStore as SystemCertStore;
use vietmail_ports::{
    KeyEncryptionAlgorithm, KeyHandle, KeyInfo, KeyProvider, RevocationMode, SecretBytes, SignatureAlgorithm,
};
use vietmail_smime::{Signer, VerifyContext, sign_detached, verify_detached};

const NOW: UtcTimestamp = UtcTimestamp::from_unix_seconds(1_796_688_000);
const MAIL: &[u8] = b"Content-Type: text/plain\r\n\r\nSigned test email\r\n";
const ADDRESS: &str = "alice@vietmail.example";

struct SignOnly(SigningKey);

impl KeyProvider for SignOnly {
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        Ok(Vec::new())
    }

    fn sign_digest(&self, _: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        assert_eq!(algorithm, SignatureAlgorithm::EcdsaP256Sha256);
        let sig: Signature = self.0.sign_prehash(digest).unwrap();
        Ok(sig.to_bytes().to_vec())
    }

    fn decrypt_key(&self, _: &KeyHandle, _: KeyEncryptionAlgorithm, _: &[u8]) -> Result<SecretBytes, ErrorCode> {
        Err(ErrorCode::CryptoNoDecryptionKey)
    }
}

fn ca_params(common_name: &str, path_length: u8) -> CertificateParams {
    let mut params = CertificateParams::default();
    params.distinguished_name.push(DnType::CommonName, common_name);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(path_length));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    params
}

#[test]
fn a_configured_root_validates_a_three_certificate_chain_with_email_protection() {
    let root = CertifiedIssuer::self_signed(ca_params("VietMail Test Root", 1), KeyPair::generate().unwrap()).unwrap();
    let intermediate =
        CertifiedIssuer::signed_by(ca_params("VietMail Test Intermediate", 0), KeyPair::generate().unwrap(), &root)
            .unwrap();
    let signing = SignOnly(SigningKey::random(&mut p256::elliptic_curve::rand_core::OsRng));
    let pkcs8 = signing.0.to_pkcs8_der().unwrap();
    let key = KeyPair::try_from(pkcs8.as_bytes()).unwrap();
    let mut leaf = CertificateParams::default();
    leaf.distinguished_name.push(DnType::CommonName, "VietMail Test Sender");
    leaf.key_usages.push(KeyUsagePurpose::DigitalSignature);
    leaf.subject_alt_names.push(SanType::Rfc822Name(ADDRESS.try_into().unwrap()));
    leaf.extended_key_usages.push(ExtendedKeyUsagePurpose::EmailProtection);

    let dir = tempfile::tempdir().unwrap();
    let local_roots = dir.path().join("trust-anchors");
    let verifier = SystemCertStore::with_trust_anchors_dir(local_roots.clone());
    let from = [EmailAddress::new(ADDRESS)];
    let context = VerifyContext {
        from: &from,
        now: NOW,
        revocation: RevocationMode::Offline,
        chain: &verifier,
        coverage: SignatureCoverage::Whole,
    };
    let chain = [intermediate.der().to_vec()];
    let sign = |params: &CertificateParams| {
        let cert = params.signed_by(&key, &intermediate).unwrap();
        let signer =
            Signer { provider: &signing, key: &KeyHandle("test".into()), certificate: cert.der(), chain: &chain };
        sign_detached(MAIL, &signer, NOW).unwrap()
    };
    let verify = |signature: &[u8]| verify_detached(MAIL, signature, &context).unwrap().report.status;
    let signed = sign(&leaf);
    assert_eq!(verify(&signed), SignatureStatus::ValidUntrustedSigner);

    std::fs::create_dir(&local_roots).unwrap();
    let anchor = local_roots.join("root.PEM");
    std::fs::write(&anchor, root.pem()).unwrap();
    assert_eq!(verify(&signed), SignatureStatus::Verified);
    std::fs::remove_file(&anchor).unwrap();
    std::fs::write(local_roots.join("root.der"), root.der()).unwrap();
    assert_eq!(verify(&signed), SignatureStatus::Verified);

    let mut no_eku = leaf.clone();
    no_eku.extended_key_usages.clear();
    assert_eq!(verify(&sign(&no_eku)), SignatureStatus::Unverifiable { reason: UnverifiableReason::UntrustedChain });
    leaf.not_after = rcgen::date_time_ymd(2025, 1, 1);
    assert_eq!(verify(&sign(&leaf)), SignatureStatus::Unverifiable { reason: UnverifiableReason::CertificateExpired });

    // A non-root cannot become an anchor by being copied to the configuration directory.
    assert_eq!(vietmail_smime::root_anchor_der(intermediate.der()), Err(ErrorCode::CryptoMalformed));
}
