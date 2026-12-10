use base64::Engine as _;
use proptest::prelude::*;
use vietmail_core_types::{ErrorCode, LimitKind, SignatureCoverage, SignatureStatus, UtcTimestamp};
use vietmail_mime_codec::{ParseLimits, secure_parts};
use vietmail_openpgp::{
    KeyOrigin, OwnKey, PublicKeyring, VerifyContext, certificate_fingerprint, decrypt, verify_detached,
};
use vietmail_ports::{KeyEncryptionAlgorithm, KeyHandle, KeyInfo, KeyProvider, SecretBytes, SignatureAlgorithm};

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

fn context(keyring: &PublicKeyring) -> VerifyContext<'_> {
    VerifyContext { from: &[], keyring, now: UtcTimestamp::from_unix_seconds(0), coverage: SignatureCoverage::Whole }
}

fn own_key(handle: &KeyHandle) -> OwnKey<'_> {
    OwnKey {
        provider: &NoKeys,
        certificate: include_bytes!("../../../testdata/crypto/pgp/bob.pub.asc"),
        signing: handle,
        decryption: handle,
    }
}

fn armor(label: &str, bytes: &[u8]) -> String {
    let body = base64::engine::general_purpose::STANDARD.encode(bytes);
    format!("-----BEGIN PGP {label}-----\n\n{body}\n-----END PGP {label}-----\n")
}

proptest! {
    #[test]
    fn arbitrary_binary_and_armored_packets_never_release_plaintext(
        bytes in proptest::collection::vec(any::<u8>(), 0..2048),
        content in proptest::collection::vec(any::<u8>(), 0..256),
    ) {
        let mut imported = PublicKeyring::default();
        let key_block = armor("PUBLIC KEY BLOCK", &bytes);
        for input in [bytes.as_slice(), key_block.as_bytes()] {
            let _ = certificate_fingerprint(input);
            let _ = imported.add(input, KeyOrigin::Imported);
        }

        let empty = PublicKeyring::default();
        let ctx = context(&empty);
        let signature = armor("SIGNATURE", &bytes);
        for input in [bytes.as_slice(), signature.as_bytes()] {
            if let Ok(verified) = verify_detached(&content, input, &ctx) {
                prop_assert_ne!(verified.report.status, SignatureStatus::Verified);
            }
        }

        let handle = KeyHandle(String::new());
        let own = own_key(&handle);
        let message = armor("MESSAGE", &bytes);
        for input in [bytes.as_slice(), message.as_bytes()] {
            prop_assert!(decrypt(input, &own, &ctx).is_err());
        }
    }

    #[test]
    fn a_truncated_encrypted_message_never_releases_plaintext(
        cut in 0..include_bytes!("../../../testdata/crypto/pgp/entity.alice-to-bob.asc").len(),
    ) {
        let encrypted = include_bytes!("../../../testdata/crypto/pgp/entity.alice-to-bob.asc");
        let handle = KeyHandle(String::new());
        let ring = PublicKeyring::default();
        prop_assert!(decrypt(&encrypted[..cut], &own_key(&handle), &context(&ring)).is_err());
    }

    #[test]
    fn pgp_mime_is_rejected_before_parsing_when_over_the_message_limit(over in 1..1024usize) {
        let limits = ParseLimits { max_message_bytes: 1024, ..ParseLimits::default() };
        let mut input = b"MIME-Version: 1.0\r\nContent-Type: multipart/encrypted; \
                          protocol=\"application/pgp-encrypted\"; boundary=\"P\"\r\n\r\n".to_vec();
        input.resize(limits.max_message_bytes + over, b' ');
        let error = ErrorCode::LimitExceeded { limit: LimitKind::MessageSize };
        prop_assert_eq!(secure_parts(&input, &limits).unwrap_err(), error);
    }
}
