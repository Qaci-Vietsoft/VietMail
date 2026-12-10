//! Private-key and certificate-chain ports (email-encryption spec).
//!
//! The Core never sees a private key: signing and key unwrapping are delegated to the OS key
//! store (Windows CNG) or `gpg-agent`; chain building uses the OS trust store (CryptoAPI).

use serde::{Deserialize, Serialize};
use vietmail_core_types::{ErrorCode, UtcTimestamp};

use crate::{SecretBytes, SecretString};

/// Opaque reference to a private key held by the provider.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KeyHandle(pub String);

/// A private key the provider can use, with its public certificate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyInfo {
    pub handle: KeyHandle,
    /// DER X.509 certificate (Windows CNG) or the public key as a canonical S-expression
    /// (`gpg-agent` `READKEY`).
    pub public: Vec<u8>,
}

/// Signature schemes the Core requests (MD5 / SHA-1 are deliberately absent).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignatureAlgorithm {
    RsaPkcs1Sha256,
    RsaPkcs1Sha384,
    RsaPkcs1Sha512,
    RsaPssSha256,
    EcdsaP256Sha256,
    EcdsaP384Sha384,
    Ed25519,
}

/// Content-key unwrapping schemes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyEncryptionAlgorithm {
    RsaPkcs1v15,
    RsaOaepSha1,
    RsaOaepSha256,
    EcdhP256,
    EcdhP384,
    X25519,
}

/// Private-key operations (Windows CNG `NCryptSignHash` / `NCryptDecrypt`, `gpg-agent`
/// `PKSIGN` / `PKDECRYPT`). May block for a PIN prompt; the engine calls it off the async runtime.
pub trait KeyProvider: Send + Sync {
    fn list_keys(&self) -> Result<Vec<KeyInfo>, ErrorCode>;
    /// Signs a precomputed digest. The signature comes back raw: the RSA signature integer
    /// (big-endian, modulus length), ECDSA `r ‖ s` (IEEE P1363, each half the curve size) or the
    /// 64-byte Ed25519 signature. Callers re-encode it for their format (CMS, OpenPGP MPIs).
    fn sign_digest(&self, key: &KeyHandle, algorithm: SignatureAlgorithm, digest: &[u8]) -> Result<Vec<u8>, ErrorCode>;
    /// Runs the private-key half of key transport; the result is wiped on drop.
    ///
    /// - RSA: `wrapped` is the encrypted key; the result is the plaintext with the padding
    ///   removed (the CMS content-encryption key, or the OpenPGP `algo ‖ key ‖ checksum`).
    /// - ECDH / X25519: `wrapped` is the sender's ephemeral public point; the result is the
    ///   shared secret, and the caller runs the KDF and key unwrap of its format.
    fn decrypt_key(
        &self,
        key: &KeyHandle,
        algorithm: KeyEncryptionAlgorithm,
        wrapped: &[u8],
    ) -> Result<SecretBytes, ErrorCode>;
}

/// Whether revocation may be checked online.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevocationMode {
    Online,
    Offline,
}

/// Why a chain is not trusted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChainFailure {
    Expired,
    Revoked,
    UntrustedRoot,
    MissingEmailProtectionEku,
    Malformed,
}

/// The OS verdict on a certificate chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChainVerdict {
    pub trusted: bool,
    /// Never `true` unless CRL/OCSP was really consulted.
    pub revocation_checked: bool,
    pub failure: Option<ChainFailure>,
}

/// Public metadata kept after importing a certificate (never the private key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CertMetadata {
    pub subject: String,
    pub fingerprint_sha256: String,
    pub not_before: UtcTimestamp,
    pub not_after: UtcTimestamp,
}

/// OS certificate services (CryptoAPI `CertGetCertificateChain`, `PFXImportCertStore`).
pub trait CertChainVerifier: Send + Sync {
    /// Builds and checks the chain for Email Protection EKU (1.3.6.1.5.5.7.3.4) at time `at`.
    fn verify_email_protection(
        &self,
        leaf_der: &[u8],
        intermediates_der: &[Vec<u8>],
        at: UtcTimestamp,
        revocation: RevocationMode,
    ) -> Result<ChainVerdict, ErrorCode>;

    /// Checks an end-entity document-signing certificate and chain at time `at`.
    /// Implementations without document-signing support report that no verdict is available.
    fn verify_document_signing(
        &self,
        _leaf_der: &[u8],
        _intermediates_der: &[Vec<u8>],
        _at: UtcTimestamp,
        _revocation: RevocationMode,
    ) -> Result<Option<ChainVerdict>, ErrorCode> {
        Ok(None)
    }

    /// Imports a `.p12` / `.pfx` into the OS store. The password is wiped by the caller's
    /// [`SecretString`] on drop, success or failure.
    fn import_pkcs12(&self, pfx: &[u8], password: &SecretString) -> Result<CertMetadata, ErrorCode>;
}
