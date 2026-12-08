//! Mailbox roles (RFC 6154 SPECIAL-USE / RFC 8621 `role`).

use serde::{Deserialize, Serialize};

/// The special role a mailbox plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxRole {
    Inbox,
    Sent,
    Drafts,
    Trash,
    Junk,
    Archive,
    Templates,
}

impl MailboxRole {
    /// System folders that a user command must never delete (folders-labels-rules spec).
    #[must_use]
    pub const fn is_system(self) -> bool {
        matches!(self, Self::Inbox | Self::Sent | Self::Drafts | Self::Trash | Self::Junk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_five_system_roles_are_protected() {
        let protected: Vec<_> = [
            MailboxRole::Inbox,
            MailboxRole::Sent,
            MailboxRole::Drafts,
            MailboxRole::Trash,
            MailboxRole::Junk,
            MailboxRole::Archive,
            MailboxRole::Templates,
        ]
        .into_iter()
        .filter(|r| r.is_system())
        .collect();
        assert_eq!(protected.len(), 5);
        assert!(!MailboxRole::Archive.is_system());
    }
}
