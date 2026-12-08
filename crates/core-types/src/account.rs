//! The registry entry of one configured account.

use serde::{Deserialize, Serialize};

use crate::{AccountCapabilities, AccountId, EmailAddress};

/// Default full-content sync window, in days (design §2).
const DEFAULT_SYNC_WINDOW_DAYS: u32 = 90;

/// Which kind of server an account talks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// Stalwart over JMAP.
    Stalwart,
    /// Gmail over XOAUTH2 IMAP/SMTP.
    Gmail,
    /// Outlook / Microsoft 365 over XOAUTH2 IMAP/SMTP.
    Outlook,
    /// Any other IMAP/SMTP server.
    GenericImap,
}

/// One account as the registry remembers it. Holds no secret: credentials live in the OS
/// secret store, keyed by [`AccountId`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountRecord {
    /// Stable id; also names the account's data partition.
    pub id: AccountId,
    /// The account's own address.
    pub address: EmailAddress,
    /// The server kind.
    pub provider: ProviderKind,
    /// Last discovered capabilities.
    pub capabilities: AccountCapabilities,
    /// Days of mail synchronised in full; older mail keeps metadata only.
    #[serde(default = "default_sync_window_days")]
    pub sync_window_days: u32,
    /// Set when this account is a shared mailbox mounted under another account.
    #[serde(default)]
    pub shared: Option<SharedOrigin>,
}

/// Where a mounted shared mailbox comes from (JMAP Sharing).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedOrigin {
    /// The user's own account the shared mailbox is shown under.
    pub parent: AccountId,
    /// The server's id of the shared account.
    pub remote_id: String,
    /// The server grants read access only.
    pub read_only: bool,
}

impl AccountRecord {
    /// A new account with default capabilities and the default 90-day sync window.
    #[must_use]
    pub fn new(address: EmailAddress, provider: ProviderKind) -> Self {
        Self {
            id: AccountId::new(),
            address,
            provider,
            capabilities: AccountCapabilities::default(),
            sync_window_days: DEFAULT_SYNC_WINDOW_DAYS,
            shared: None,
        }
    }
}

const fn default_sync_window_days() -> u32 {
    DEFAULT_SYNC_WINDOW_DAYS
}
