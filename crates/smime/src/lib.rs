//! `vietmail-smime` (layer L2): S/MIME 4.0 (RFC 8551) over CMS (RFC 5652), sans-IO (task 5.1;
//! email-encryption › Unified Status & S/MIME).
//!
//! - [`verify_detached`] / [`verify_opaque`]: `SignedData` → the unified four-state
//!   [`SignatureReport`](vietmail_core_types::SignatureReport). MD5, SHA-1 and RSA < 2048 bits
//!   are refused (`crypto_weak_algorithm`); the chain and the Email Protection EKU are judged by
//!   the OS through `ports::CertChainVerifier`, and `revocation_checked` is whatever the OS
//!   reports (never assumed).
//! - [`sign_detached`] / [`sign_entity`]: `SignedData` signed by `ports::KeyProvider` (Windows
//!   CNG `NCryptSignHash`): the private key never leaves the OS store.
//! - [`encrypt`] / [`encrypt_entity`] / [`decrypt`]: `EnvelopedData` (AES-CBC) and
//!   `AuthEnvelopedData` (AES-GCM). Key unwrapping goes through `ports::KeyProvider`
//!   (`NCryptDecrypt`); plaintext is returned in a wiped-on-drop buffer.
//!
//! Input may be BER (streaming encoders): it is normalised to DER first.
#![forbid(unsafe_code)]

mod ber;
mod cert;
mod envelope;
mod mime;
mod oids;
mod sign;
mod verify;

pub use cert::{CertificateInfo, MIN_RSA_BITS, certificate_has_email_protection, certificate_info, document_signer_chain, root_anchor_der};
pub use envelope::{ContentCipher, decrypt, encrypt, is_encrypted};
pub use mime::{encrypt_entity, sign_entity};
pub use sign::{Signer, sign_detached};
pub use verify::{Capabilities, Verification, VerifyContext, verify_detached, verify_opaque};
