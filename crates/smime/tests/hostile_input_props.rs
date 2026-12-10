use proptest::prelude::*;
use vietmail_core_types::{ErrorCode, SignatureCoverage, SignatureStatus, UtcTimestamp};
use vietmail_mime_codec::{ParseLimits, SecurePart, secure_parts};
use vietmail_ports::{
    CertChainVerifier, CertMetadata, ChainVerdict, KeyEncryptionAlgorithm, KeyHandle, KeyInfo, KeyProvider,
    RevocationMode, SecretBytes, SecretString, SignatureAlgorithm,
};
use vietmail_smime::{VerifyContext, certificate_info, decrypt, is_encrypted, verify_detached, verify_opaque};

struct NoKeys;

impl KeyProvider for NoKeys {
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        Ok(Vec::new())
    }

    fn sign_digest(&self, _: &KeyHandle, _: SignatureAlgorithm, _: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        Err(ErrorCode::CryptoMalformed)
    }

    fn decrypt_key(&self, _: &KeyHandle, _: KeyEncryptionAlgorithm, _: &[u8]) -> Result<SecretBytes, ErrorCode> {
        Err(ErrorCode::CryptoNoDecryptionKey)
    }
}

impl CertChainVerifier for NoKeys {
    fn verify_email_protection(
        &self,
        _: &[u8],
        _: &[Vec<u8>],
        _: UtcTimestamp,
        _: RevocationMode,
    ) -> Result<ChainVerdict, ErrorCode> {
        Err(ErrorCode::CryptoMalformed)
    }

    fn import_pkcs12(&self, _: &[u8], _: &SecretString) -> Result<CertMetadata, ErrorCode> {
        Err(ErrorCode::CryptoMalformed)
    }
}

fn context() -> VerifyContext<'static> {
    VerifyContext {
        from: &[],
        now: UtcTimestamp::from_unix_seconds(0),
        revocation: RevocationMode::Offline,
        chain: &NoKeys,
        coverage: SignatureCoverage::Whole,
    }
}

proptest! {
    #[test]
    fn arbitrary_der_ber_and_cms_mime_never_release_plaintext(
        data in proptest::collection::vec(any::<u8>(), 0..2048),
        mime in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        let ctx = context();
        let ber = [b"\x30\x80".as_slice(), &data, b"\x00\x00"].concat();
        for input in [data.as_slice(), &ber] {
            let _ = certificate_info(input);
            let _ = is_encrypted(input);
            for verified in [verify_detached(&mime, input, &ctx), verify_opaque(input, &ctx)].into_iter().flatten() {
                prop_assert_ne!(verified.report.status, SignatureStatus::Verified);
            }
            prop_assert!(decrypt(input, &NoKeys, &[]).is_err());
        }

        let raw = [b"MIME-Version: 1.0\r\nContent-Type: application/pkcs7-mime\r\n\
                     Content-Transfer-Encoding: binary\r\n\r\n".as_slice(), &data].concat();
        for raw in [mime, raw] {
            if let Ok(parts) = secure_parts(&raw, &ParseLimits::default()) {
                for part in parts {
                    if let SecurePart::SmimeOpaque { der } = part {
                        prop_assert!(decrypt(&der, &NoKeys, &[]).is_err());
                        let _ = verify_opaque(&der, &ctx);
                    }
                }
            }
        }
    }

    #[test]
    fn ber_depth_limit_rejects_a_nested_container(depth in 66..96usize) {
        let mut der = b"\x30\x80".repeat(depth);
        der.extend(b"\x00\x00".repeat(depth));
        prop_assert!(verify_opaque(&der, &context()).is_err());
        prop_assert!(decrypt(&der, &NoKeys, &[]).is_err());
    }
}
