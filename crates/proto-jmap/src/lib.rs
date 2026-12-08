//! `vietmail-proto-jmap` (layer L2): sans-IO JMAP Core/Mail/Submission (RFC 8620/8621), JMAP
//! Sieve (RFC 9661), Sharing (session accounts) and push (EventSource, RFC 8887 WebSocket
//! messages) (task 3.1).
//!
//! The crate builds request bodies and interprets response bodies; `net` moves the bytes. All
//! ids coming from a server are validated ([`is_valid_id`]) before they are trusted, so a hostile
//! id can never alter a patch path (`mailboxIds/<id>`) or a URL.
#![forbid(unsafe_code)]

use vietmail_core_types::{ErrorCode, Protocol};

pub mod envelope;
pub mod guarded;
pub mod mail;
pub mod push;
pub mod session;
pub mod sieve;
pub mod sync;

pub use envelope::{MethodError, MethodResponse, Request, Response, request_problem, result_ref};
pub use guarded::{GuardStep, GuardedUpdate};
pub use session::{AccountInfo, CoreLimits, Session, SharedAccount};
pub use sync::AccountCursor;

pub(crate) const ERR: ErrorCode = ErrorCode::ProtocolViolation { protocol: Protocol::Jmap };

/// RFC 8620 §1.2 `Id`: 1–255 characters of the URL-safe base64 alphabet.
#[must_use]
pub fn is_valid_id(s: &str) -> bool {
    (1..=255).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_url_safe_base64_only() {
        assert!(is_valid_id("Mf8a-Z_0"));
        for bad in ["", "a/b", "a b", "a.b", "é", &"x".repeat(256)] {
            assert!(!is_valid_id(bad), "{bad}");
        }
    }
}
