//! `vietmail-openpgp` (layer L2): PGP/MIME (RFC 3156) over OpenPGP (RFC 9580) with rPGP
//! (`default-features = false`), sans-IO (task 5.2; email-encryption › Unified Status & OpenPGP).
//!
//! - [`sign_entity`] / [`encrypt_entity`]: `multipart/signed` and `multipart/encrypted`; the
//!   message is encrypted to every recipient and to the sender's own key. Private-key operations
//!   go through `ports::KeyProvider` (`gpg-agent` `PKSIGN` / `PKDECRYPT`): no secret key and no
//!   PIN ever enter the process.
//! - [`verify_detached`] / [`decrypt`]: the unified four-state verdict. A key collected
//!   automatically stays [`KeyTrust::Unverified`] until the user confirms its fingerprint, so its
//!   signatures are `ValidUntrustedSigner`, never `Verified`.
//! - Policy: packets without MDC are refused before decryption (`crypto_missing_mdc`); MD5 /
//!   SHA-1 signatures and RSA < 2048 bits are refused (`crypto_weak_algorithm`).
#![forbid(unsafe_code)]

mod delegated;
mod keyring;
mod message;
mod own_key;
mod policy;

pub use keyring::{KeyOrigin, KeyTrust, KeyringEntry, PublicKeyring};
pub use message::{
    Decrypted, OwnKey, Verification, VerifyContext, certificate_fingerprint, decrypt, encrypt_entity, sign_entity,
    verify_detached,
};
pub use own_key::own_key_handles;
pub use policy::MIN_RSA_BITS;
