//! `vietmail-platform-win` (layer L5): Windows adapters implementing the `ports` traits.
//!
//! - [`credential_manager::CredentialManager`]: `SecretStore` on Windows Credential Manager.
//! - [`token_vault::TokenVault`]: refresh tokens within the vault's size limit (AES-256-GCM
//!   sealing under a vaulted master key when too large).
//! - [`motw::MotwFileWriter`]: `AttachmentFileWriter` with Mark-of-the-Web (macOS: quarantine).
//! - [`cng::WindowsCertStore`]: S/MIME `KeyProvider` (CNG) and `CertChainVerifier` (CryptoAPI).
//! - [`gpg_agent::GpgAgent`]: OpenPGP `KeyProvider` over `gpg-agent` (Assuan: TCP + nonce on
//!   Windows, a Unix socket elsewhere).
//! - [`browser::SystemBrowser`]: `BrowserLauncher` (http/https only).
//! - [`notifier::ToastNotifier`]: `Notifier` as toasts.
//! - [`print::PagePrintService`]: safe HTML preview for printing.
//! - [`spell::WindowsSpellChecker`]: `SpellChecker` on the Windows spell checker (vi-VN).
//!
//! macOS shares the browser launcher, the attachment writer, the print service and the `gpg-agent`
//! client. The modules under `macos/` are its own: `keychain` (`SecretStore`), `cert_store`
//! (S/MIME on the Keychain), `notifier`, `speech`, `spell` and `instance`.
//!
//! Linux shares the same four. The modules under `linux/` are its own: `keyring` (`SecretStore`),
//! `notifier` and `instance`. It has no S/MIME, speech or spelling adapter.
//!
//! `unsafe` is denied crate-wide; only the FFI modules opt in with `#[allow(unsafe_code)]`, each
//! block justified by a `// SAFETY:` comment.
#![deny(unsafe_code)]

#[cfg(windows)]
pub mod folders;
pub mod gpg_agent;
pub mod token_vault;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
mod secret_names;

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod browser;
#[cfg(target_os = "linux")]
#[path = "linux/desktop.rs"]
mod desktop;
#[cfg(windows)]
pub mod cng;
#[cfg(windows)]
pub mod credential_manager;
#[cfg(target_os = "macos")]
#[path = "macos/cert_store.rs"]
pub mod cert_store;
#[cfg(target_os = "macos")]
pub mod keychain;
#[cfg(target_os = "linux")]
#[path = "linux/keyring.rs"]
pub mod keyring;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod motw;
#[cfg(windows)]
pub mod instance;
#[cfg(target_os = "macos")]
#[path = "macos/instance.rs"]
pub mod instance;
#[cfg(target_os = "linux")]
#[path = "linux/instance.rs"]
pub mod instance;
#[cfg(windows)]
pub mod notifier;
#[cfg(target_os = "macos")]
#[path = "macos/notifier.rs"]
pub mod notifier;
#[cfg(target_os = "linux")]
#[path = "linux/notifier.rs"]
pub mod notifier;
#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub mod print;
#[cfg(windows)]
pub mod speech;
#[cfg(target_os = "macos")]
#[path = "macos/speech.rs"]
pub mod speech;
#[cfg(windows)]
pub mod spell;
#[cfg(target_os = "macos")]
#[path = "macos/spell.rs"]
pub mod spell;
