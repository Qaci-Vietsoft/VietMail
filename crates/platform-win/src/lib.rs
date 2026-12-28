//! `vietmail-platform-win` (layer L5): Windows adapters implementing the `ports` traits.
//!
//! - [`credential_manager::CredentialManager`]: `SecretStore` on Windows Credential Manager.
//! - [`token_vault::TokenVault`]: refresh tokens within the vault's size limit (AES-256-GCM
//!   sealing under a vaulted master key when too large).
//! - [`motw::MotwFileWriter`]: `AttachmentFileWriter` with Mark-of-the-Web.
//! - [`cng::WindowsCertStore`]: S/MIME `KeyProvider` (CNG) and `CertChainVerifier` (CryptoAPI).
//! - [`gpg_agent::GpgAgent`]: OpenPGP `KeyProvider` over `gpg-agent` (Assuan, TCP + nonce).
//! - [`browser::SystemBrowser`]: `BrowserLauncher` (http/https only).
//! - [`notifier::ToastNotifier`]: `Notifier` as toasts.
//! - [`print::WindowsPrintService`]: safe HTML preview for printing.
//! - [`spell::WindowsSpellChecker`]: `SpellChecker` on the Windows spell checker (vi-VN).
//!
//! `unsafe` is denied crate-wide; only the FFI modules opt in with `#[allow(unsafe_code)]`, each
//! block justified by a `// SAFETY:` comment.
#![deny(unsafe_code)]

pub mod folders;
pub mod gpg_agent;
pub mod token_vault;

#[cfg(windows)]
pub mod browser;
#[cfg(windows)]
pub mod cng;
#[cfg(windows)]
pub mod credential_manager;
#[cfg(windows)]
pub mod motw;
#[cfg(windows)]
pub mod instance;
#[cfg(windows)]
pub mod notifier;
#[cfg(windows)]
pub mod print;
#[cfg(windows)]
pub mod speech;
#[cfg(windows)]
pub mod spell;
