//! The outbox state machine: at-most-once delivery without ever losing a message (design §8).
//!
//! ```text
//!            ┌──────── reschedule ───────┐
//!            ▼                           │
//!   ──► Pending{send_at} ────────────────┘
//!            │  (fsync before the first byte is sent)
//!            ▼
//!     Dispatching{started_at} ──► Sent
//!            │        │
//!            │        └────────► FailedRetryable ──(retry)──► Pending
//!            ▼  (crash / link lost after transmission began)
//!     UncertainNeedsReview ──(user: it arrived)──► Sent
//!                          └─(user: send again)──► Pending
//! ```
//!
//! Nothing ever leaves `UncertainNeedsReview` automatically, and nothing removes it but an
//! explicit [`OutboxRemoval::DiscardedAfterReview`].

use serde::{Deserialize, Serialize};

use crate::{ErrorCode, UtcTimestamp};

/// Where one outbox item stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum OutboxState {
    /// Waiting for `send_at` (undo-send window or local scheduled send).
    Pending { send_at: UtcTimestamp },
    /// Durably marked before transmission started.
    Dispatching { started_at: UtcTimestamp },
    /// The server accepted the message.
    Sent { at: UtcTimestamp },
    /// Failed before the server's commit point: safe to retry.
    FailedRetryable { reason: ErrorCode, attempts: u32 },
    /// Transmission started but the outcome is unknown: needs the user.
    UncertainNeedsReview { started_at: UtcTimestamp },
}

/// Why an item leaves the outbox. Each reason is legal from specific states only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxRemoval {
    /// Undo send / cancel schedule: back to Draft. Only before anything reached a server.
    Withdrawn,
    /// Cleanup after the server accepted it.
    Delivered,
    /// The user reviewed an uncertain item and chose to drop it.
    DiscardedAfterReview,
}

impl OutboxState {
    /// Stable snake_case name, used in [`ErrorCode::InvalidTransition`].
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Pending { .. } => "pending",
            Self::Dispatching { .. } => "dispatching",
            Self::Sent { .. } => "sent",
            Self::FailedRetryable { .. } => "failed_retryable",
            Self::UncertainNeedsReview { .. } => "uncertain_needs_review",
        }
    }

    /// Checks that moving from `self` to `next` is allowed.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidTransition`] when the state machine forbids the step.
    pub fn check_transition(&self, next: &Self) -> Result<(), ErrorCode> {
        use OutboxState::{Dispatching, FailedRetryable, Pending, Sent, UncertainNeedsReview};
        let allowed = matches!(
            (self, next),
            (Pending { .. }, Pending { .. } | Dispatching { .. })
                | (Dispatching { .. }, Sent { .. } | FailedRetryable { .. } | UncertainNeedsReview { .. })
                | (FailedRetryable { .. }, Pending { .. })
                | (UncertainNeedsReview { .. }, Sent { .. } | Pending { .. })
        );
        if allowed { Ok(()) } else { Err(self.invalid(next.name())) }
    }

    /// Checks that the item may leave the outbox for `reason`.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidTransition`] when removing from this state would lose or resend mail.
    pub fn check_removal(&self, reason: OutboxRemoval) -> Result<(), ErrorCode> {
        let allowed = matches!(
            (self, reason),
            (Self::Pending { .. } | Self::FailedRetryable { .. }, OutboxRemoval::Withdrawn)
                | (Self::Sent { .. }, OutboxRemoval::Delivered)
                | (Self::UncertainNeedsReview { .. }, OutboxRemoval::DiscardedAfterReview)
        );
        if allowed { Ok(()) } else { Err(self.invalid("removed")) }
    }

    /// The state to resume in after the application restarts.
    ///
    /// `Dispatching` means the process died after transmission may have begun: the outcome is
    /// unknown, so the item becomes `UncertainNeedsReview` (never resent, never dropped). Every
    /// other state is kept; a `Pending` item simply waits for its `send_at`.
    #[must_use]
    pub fn after_restart(self) -> Self {
        match self {
            Self::Dispatching { started_at } => Self::UncertainNeedsReview { started_at },
            other => other,
        }
    }

    /// Whether a `Pending` item is due at `now`.
    #[must_use]
    pub fn is_due(&self, now: UtcTimestamp) -> bool {
        matches!(self, Self::Pending { send_at } if *send_at <= now)
    }

    fn invalid(&self, to: &str) -> ErrorCode {
        ErrorCode::InvalidTransition { from: self.name().to_owned(), to: to.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> UtcTimestamp {
        UtcTimestamp::from_millis(ms)
    }

    fn all() -> Vec<OutboxState> {
        vec![
            OutboxState::Pending { send_at: t(1) },
            OutboxState::Dispatching { started_at: t(2) },
            OutboxState::Sent { at: t(3) },
            OutboxState::FailedRetryable { reason: ErrorCode::NetworkUnavailable, attempts: 1 },
            OutboxState::UncertainNeedsReview { started_at: t(2) },
        ]
    }

    #[test]
    fn transition_table_matches_the_design() {
        let allowed: Vec<(&str, &str)> = all()
            .iter()
            .flat_map(|a| all().into_iter().map(move |b| (a.clone(), b)))
            .filter(|(a, b)| a.check_transition(b).is_ok())
            .map(|(a, b)| (a.name(), b.name()))
            .collect();
        assert_eq!(
            allowed,
            vec![
                ("pending", "pending"),
                ("pending", "dispatching"),
                ("dispatching", "sent"),
                ("dispatching", "failed_retryable"),
                ("dispatching", "uncertain_needs_review"),
                ("failed_retryable", "pending"),
                ("uncertain_needs_review", "pending"),
                ("uncertain_needs_review", "sent"),
            ]
        );
    }

    #[test]
    fn sent_is_final() {
        let sent = OutboxState::Sent { at: t(3) };
        assert!(all().iter().all(|n| sent.check_transition(n).is_err()));
    }

    #[test]
    fn restart_turns_dispatching_into_review_and_keeps_pending() {
        let d = OutboxState::Dispatching { started_at: t(5) };
        assert_eq!(d.after_restart(), OutboxState::UncertainNeedsReview { started_at: t(5) });
        let p = OutboxState::Pending { send_at: t(9) };
        assert_eq!(p.clone().after_restart(), p);
        let u = OutboxState::UncertainNeedsReview { started_at: t(5) };
        assert_eq!(u.clone().after_restart(), u, "review state survives every restart");
    }

    #[test]
    fn withdraw_only_before_transmission_and_review_items_only_by_explicit_discard() {
        let p = OutboxState::Pending { send_at: t(1) };
        assert!(p.check_removal(OutboxRemoval::Withdrawn).is_ok());
        let d = OutboxState::Dispatching { started_at: t(1) };
        assert!(d.check_removal(OutboxRemoval::Withdrawn).is_err());
        let u = OutboxState::UncertainNeedsReview { started_at: t(1) };
        assert!(u.check_removal(OutboxRemoval::Withdrawn).is_err());
        assert!(u.check_removal(OutboxRemoval::Delivered).is_err());
        assert!(u.check_removal(OutboxRemoval::DiscardedAfterReview).is_ok());
    }

    #[test]
    fn due_only_when_pending_and_time_reached() {
        let p = OutboxState::Pending { send_at: t(100) };
        assert!(!p.is_due(t(99)));
        assert!(p.is_due(t(100)));
        assert!(!OutboxState::Dispatching { started_at: t(0) }.is_due(t(1000)));
    }
}
