//! The OS secret store port (multi-account › Secure Credential Storage).

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, ErrorCode};
use zeroize::Zeroizing;

/// Secret bytes, wiped from memory when dropped.
pub type SecretBytes = Zeroizing<Vec<u8>>;
/// Secret text (passwords), wiped from memory when dropped.
pub type SecretString = Zeroizing<String>;

/// What kind of secret is stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretKind {
    Password,
    RefreshToken,
    /// 32-byte key sealing a token bundle too large for the OS store (AES-256-GCM).
    MasterKey,
    /// OAuth account access token, expiry, refresh token and optional desktop client secret.
    OAuthSession,
    /// Key sealing an OAuth session that exceeds the OS vault's size limit.
    OAuthSessionKey,
    /// The user's own API key for the account's cloud AI provider (BYOK); never written to a
    /// configuration file.
    AiApiKey,
    /// Gemini refresh grant, isolated from provider API keys even across profile restores.
    GeminiGrant,
}

/// Names one secret of one account.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SecretKey {
    pub account: AccountId,
    pub kind: SecretKind,
}

/// The OS credential vault (Windows Credential Manager in `platform-win`).
///
/// Implementations never log, print or persist secrets anywhere else.
pub trait SecretStore: Send + Sync {
    /// Largest secret the vault accepts (≈ 2.5 KiB on Windows); larger bundles are sealed with a
    /// [`SecretKind::MasterKey`] instead.
    fn max_secret_len(&self) -> usize;
    fn put(&self, key: &SecretKey, secret: &[u8]) -> Result<(), ErrorCode>;
    fn get(&self, key: &SecretKey) -> Result<Option<SecretBytes>, ErrorCode>;
    /// Idempotent: deleting an absent secret succeeds.
    fn delete(&self, key: &SecretKey) -> Result<(), ErrorCode>;
    /// Removes every secret of the account (account removal).
    fn delete_all_for(&self, account: AccountId) -> Result<(), ErrorCode>;
}
