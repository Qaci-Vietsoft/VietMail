//! Stable internal identifiers (UUIDv7).
//!
//! Internal IDs never change when a server renumbers (IMAP `UIDVALIDITY`, moves, JMAP id churn);
//! server identifiers are mapped onto them (see [`crate::ServerMessageRef`]). UUIDv7 sorts by
//! creation time, which keeps logs and queues in a natural order.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// A string that is not a valid UUID was given where an identifier was expected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid identifier")]
pub struct IdParseError;

macro_rules! define_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(Uuid);

        impl $name {
            /// A fresh, time-ordered identifier.
            #[must_use]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// Wraps an existing UUID (for example one read back from storage).
            #[must_use]
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// The underlying UUID.
            #[must_use]
            pub const fn as_uuid(&self) -> &Uuid {
                &self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }

        impl FromStr for $name {
            type Err = IdParseError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Uuid::parse_str(s).map(Self).map_err(|_| IdParseError)
            }
        }
    };
}

define_id!(
    /// One configured mail account (and its isolated data partition).
    AccountId
);
define_id!(
    /// A folder or, on JMAP, a label-mailbox.
    MailboxId
);
define_id!(
    /// One message, stable across server renumbering.
    MessageId
);
define_id!(
    /// One conversation.
    ThreadId
);
define_id!(
    /// A draft being composed.
    DraftId
);
define_id!(
    /// One item in the outbox state machine.
    OutboxItemId
);
define_id!(
    /// One filtering rule.
    RuleId
);
define_id!(
    /// One queued offline operation.
    PendingOpId
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_uuid_v7_and_round_trip_through_text_and_json() {
        let id = MessageId::new();
        assert_eq!(id.as_uuid().get_version_num(), 7);
        let text = id.to_string();
        assert_eq!(text.parse::<MessageId>(), Ok(id));
        let json = serde_json::to_string(&id).unwrap();
        assert_eq!(json, format!("\"{text}\""));
        assert_eq!(serde_json::from_str::<MessageId>(&json).unwrap(), id);
    }

    #[test]
    fn ids_created_later_sort_later() {
        let a = OutboxItemId::new();
        let b = OutboxItemId::new();
        assert!(a < b);
    }

    #[test]
    fn garbage_is_rejected_without_panicking() {
        assert_eq!("not-a-uuid".parse::<AccountId>(), Err(IdParseError));
        assert_eq!("".parse::<AccountId>(), Err(IdParseError));
    }
}
