//! S/MIME on the Keychain: `KeyProvider` over `SecKey` (the key of a certificate in the user's
//! keychains, including keys that cannot be exported and smart cards / USB tokens) and
//! `CertChainVerifier` over `SecTrust` and the PKCS#12 import of the Security framework.
//!
//! Key handles are the upper-case hex SHA-1 fingerprint of the certificate, the same as on
//! Windows. The private key never leaves the Keychain or the token.

#[path = "cert_store/der.rs"]
mod der;
#[path = "cert_store/import.rs"]
mod import;
#[path = "cert_store/keys.rs"]
mod keys;
#[path = "cert_store/trust.rs"]
mod trust;
#[path = "cert_store/verdict.rs"]
mod verdict;

use std::path::{Path, PathBuf};

use security_framework::certificate::SecCertificate;
use security_framework::identity::SecIdentity;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit, Reference, SearchResult};
use security_framework::key::Algorithm;
use security_framework::os::macos::keychain::SecKeychain;
use vietmail_core_types::{CryptoFeature, ErrorCode, PlatformService, UtcTimestamp};
use vietmail_ports::{
    CertChainVerifier, CertMetadata, ChainFailure, ChainVerdict, KeyEncryptionAlgorithm, KeyHandle, KeyInfo,
    KeyProvider, RevocationMode, SecretBytes, SecretString, SignatureAlgorithm,
};
use zeroize::Zeroizing;

use trust::Query;

/// `errSecItemNotFound`.
const ITEM_NOT_FOUND: i32 = -25300;

fn key_store() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::KeyStore }
}

fn cert_store() -> ErrorCode {
    ErrorCode::PlatformFailure { service: PlatformService::CertificateStore }
}

/// The macOS certificate services for S/MIME.
#[derive(Clone, Default)]
pub struct KeychainCertStore {
    /// The keychain holding the identities; `None` is every keychain of the user and the tokens
    /// that are plugged in, with imports going to the default (login) keychain.
    keychain: Option<SecKeychain>,
    roots: TrustRoots,
}

#[derive(Clone)]
enum TrustRoots {
    System { extra_dir: Option<PathBuf> },
    Isolated(Vec<Vec<u8>>),
}

impl Default for TrustRoots {
    fn default() -> Self {
        Self::System { extra_dir: None }
    }
}

/// An identity with the handle and the certificate VietMail knows it by.
struct Identity {
    identity: SecIdentity,
    info: KeyInfo,
}

impl KeychainCertStore {
    /// Trust roots for S/MIME only. The roots macOS trusts are checked first. On an unanchored
    /// chain, `.pem`, `.cer`, `.crt` and `.der` files in `dir` add local root CA trust without
    /// modifying the user's trust settings. Each file contains one certificate.
    #[must_use]
    pub fn with_trust_anchors_dir(dir: PathBuf) -> Self {
        Self { roots: TrustRoots::System { extra_dir: Some(dir) }, ..Self::default() }
    }

    /// Identities in one keychain, chains anchored only on `roots` (DER). For tests: neither the
    /// login keychain nor the user's trust settings are used.
    #[must_use]
    pub fn isolated(keychain: SecKeychain, roots: Vec<Vec<u8>>) -> Self {
        Self { keychain: Some(keychain), roots: TrustRoots::Isolated(roots) }
    }

    /// One search; `token` looks only at smart cards and USB tokens.
    fn search(&self, token: bool) -> Result<Vec<SecIdentity>, ErrorCode> {
        let mut options = ItemSearchOptions::new();
        options.class(ItemClass::identity()).load_refs(true).limit(Limit::All);
        if let Some(keychain) = &self.keychain {
            options.keychains(std::slice::from_ref(keychain));
        }
        if token {
            options.access_group_token();
        }
        match options.search() {
            Ok(found) => Ok(found
                .into_iter()
                .filter_map(|item| match item {
                    SearchResult::Ref(Reference::Identity(identity)) => Some(identity),
                    _ => None,
                })
                .collect()),
            Err(e) if e.code() == ITEM_NOT_FOUND => Ok(Vec::new()),
            Err(_) => Err(cert_store()),
        }
    }

    fn identities(&self) -> Result<Vec<Identity>, ErrorCode> {
        let mut found = self.search(false)?;
        if self.keychain.is_none() {
            // macOS refuses this search to some builds: the keychains are still listed then.
            found.extend(self.search(true).unwrap_or_default());
        }
        let mut identities: Vec<Identity> = Vec::new();
        for identity in found {
            // An entry without a readable certificate cannot be named, so it cannot be used.
            let Ok(certificate) = identity.certificate() else { continue };
            let handle = KeyHandle(keys::thumbprint(&certificate).ok_or_else(cert_store)?);
            if !identities.iter().any(|known| known.info.handle == handle) {
                identities.push(Identity { identity, info: KeyInfo { handle, public: certificate.to_der() } });
            }
        }
        Ok(identities)
    }

    fn private_key(&self, handle: &KeyHandle) -> Result<security_framework::key::SecKey, ErrorCode> {
        let found = self.identities()?.into_iter().find(|i| i.info.handle.0.eq_ignore_ascii_case(&handle.0));
        let identity = found.ok_or(ErrorCode::CryptoIdentityMissing)?.identity;
        identity.private_key().map_err(|e| {
            verdict::key_operation_error("NSOSStatusErrorDomain", i64::from(e.code()), ErrorCode::CryptoIdentityMissing)
        })
    }

    /// Imports the `.p12` with `buf` as the password buffer (wiped before returning).
    fn import_with_buffer(&self, pfx: &[u8], password: &str, buf: &mut Vec<u16>) -> Result<CertMetadata, ErrorCode> {
        let target = match &self.keychain {
            Some(keychain) => keychain.clone(),
            None => SecKeychain::default().map_err(|_| cert_store())?,
        };
        let certificates = import::import(pfx, password, buf, &target)?;
        let stored = Self { keychain: Some(target), roots: TrustRoots::default() }.identities()?;
        // Certificates without a private key came along only to complete the chain.
        let own = certificates.iter().find(|der| stored.iter().any(|i| i.info.public == **der));
        Ok(vietmail_smime::certificate_info(own.ok_or(ErrorCode::CryptoIdentityMissing)?)?.metadata)
    }

    fn verify_chain(
        &self,
        leaf: &SecCertificate,
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
        email_protection: bool,
    ) -> Result<ChainVerdict, ErrorCode> {
        // Unreadable ones are skipped: they just cannot join the chain.
        let extra: Vec<_> = intermediates_der.iter().filter_map(|der| SecCertificate::from_der(der).ok()).collect();
        let verify = |roots| Query { leaf, extra: &extra, roots, at, revocation, email_protection }.verdict();
        let extra_dir = match &self.roots {
            TrustRoots::Isolated(roots) => return verify(Some(roots)),
            TrustRoots::System { extra_dir } => extra_dir,
        };
        let system = verify(None)?;
        if let Some(dir) = extra_dir
            && system.failure == Some(ChainFailure::UntrustedRoot)
        {
            let roots = load_roots(dir)?;
            if !roots.is_empty() {
                return verify(Some(&roots));
            }
        }
        Ok(system)
    }
}

/// The root certificates in `dir`; none when it does not exist.
fn load_roots(dir: &Path) -> Result<Vec<Vec<u8>>, ErrorCode> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.into()),
    };
    let mut roots = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let supported = path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|ext| {
            ["pem", "cer", "crt", "der"].iter().any(|candidate| ext.eq_ignore_ascii_case(candidate))
        });
        if supported && entry.file_type()?.is_file() {
            let bytes = std::fs::read(path)?;
            roots.push(vietmail_smime::root_anchor_der(&bytes)?);
        }
    }
    Ok(roots)
}

impl KeyProvider for KeychainCertStore {
    /// Certificates that have a private key.
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode> {
        Ok(self.identities()?.into_iter().map(|i| i.info).collect())
    }

    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode> {
        let (algorithm, digest_len, ecdsa_half) = match algorithm {
            SignatureAlgorithm::RsaPkcs1Sha256 => (Algorithm::RSASignatureDigestPKCS1v15SHA256, 32, None),
            SignatureAlgorithm::RsaPkcs1Sha384 => (Algorithm::RSASignatureDigestPKCS1v15SHA384, 48, None),
            SignatureAlgorithm::RsaPkcs1Sha512 => (Algorithm::RSASignatureDigestPKCS1v15SHA512, 64, None),
            // The salt is as long as the digest: 32 bytes.
            SignatureAlgorithm::RsaPssSha256 => (Algorithm::RSASignatureDigestPSSSHA256, 32, None),
            SignatureAlgorithm::EcdsaP256Sha256 => (Algorithm::ECDSASignatureDigestX962SHA256, 32, Some(32)),
            SignatureAlgorithm::EcdsaP384Sha384 => (Algorithm::ECDSASignatureDigestX962SHA384, 48, Some(48)),
            SignatureAlgorithm::Ed25519 => return Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType }),
        };
        let key = self.private_key(key)?;
        // The file keychain signs a digest of any length; such a signature would mean nothing.
        if digest.len() != digest_len {
            return Err(key_store());
        }
        let signature = keys::sign(&key, algorithm, digest, key_store())?;
        match ecdsa_half {
            Some(half) => der::ecdsa_raw(&signature, half).ok_or_else(key_store),
            None => Ok(signature),
        }
    }

    fn decrypt_key(&self, key: &KeyHandle, algorithm: KeyEncryptionAlgorithm, wrapped: &[u8]) -> Result<SecretBytes, ErrorCode> {
        // One error for every way the data can be wrong, so that nothing is told about padding.
        let failed = ErrorCode::CryptoDecryptionFailed;
        let transport = |algorithm| keys::decrypt(&self.private_key(key)?, algorithm, wrapped, failed.clone());
        // Only an uncompressed point of the curve: `04 ‖ X ‖ Y`.
        let agreement = |half: usize| {
            let private = self.private_key(key)?;
            if wrapped.len() != half * 2 + 1 || wrapped.first() != Some(&4) {
                return Err(failed.clone());
            }
            let secret = keys::agree(&private, wrapped, failed.clone())?;
            if secret.len() == half { Ok(secret) } else { Err(failed.clone()) }
        };
        match algorithm {
            KeyEncryptionAlgorithm::RsaPkcs1v15 => transport(Algorithm::RSAEncryptionPKCS1),
            KeyEncryptionAlgorithm::RsaOaepSha1 => transport(Algorithm::RSAEncryptionOAEPSHA1),
            KeyEncryptionAlgorithm::RsaOaepSha256 => transport(Algorithm::RSAEncryptionOAEPSHA256),
            KeyEncryptionAlgorithm::EcdhP256 => agreement(32),
            KeyEncryptionAlgorithm::EcdhP384 => agreement(48),
            KeyEncryptionAlgorithm::X25519 => Err(ErrorCode::CryptoUnsupported { feature: CryptoFeature::KeyType }),
        }
    }
}

impl CertChainVerifier for KeychainCertStore {
    fn verify_email_protection(
        &self,
        leaf_der: &[u8],
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<ChainVerdict, ErrorCode> {
        let Ok(leaf) = SecCertificate::from_der(leaf_der) else { return Ok(verdict::untrusted(ChainFailure::Malformed)) };
        match vietmail_smime::certificate_has_email_protection(leaf_der) {
            Ok(true) => (),
            Ok(false) => return Ok(verdict::untrusted(ChainFailure::MissingEmailProtectionEku)),
            Err(_) => return Ok(verdict::untrusted(ChainFailure::Malformed)),
        }
        self.verify_chain(&leaf, intermediates_der, at, revocation, true)
    }

    fn verify_document_signing(
        &self,
        leaf_der: &[u8],
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<Option<ChainVerdict>, ErrorCode> {
        let Ok(leaf) = SecCertificate::from_der(leaf_der) else { return Ok(Some(verdict::untrusted(ChainFailure::Malformed))) };
        self.verify_chain(&leaf, intermediates_der, at, revocation, false).map(Some)
    }

    /// Imports into the login keychain with a key that cannot be exported again; the UTF-16 copy
    /// of the password is wiped as soon as macOS returns.
    fn import_pkcs12(&self, pfx: &[u8], password: &SecretString) -> Result<CertMetadata, ErrorCode> {
        let mut buf = Zeroizing::new(Vec::new());
        self.import_with_buffer(pfx, password, &mut buf)
    }
}

#[cfg(test)]
#[path = "cert_store/tests.rs"]
mod tests;
