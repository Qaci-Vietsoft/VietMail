//! SMTP submission (RFC 5321 / 6409) with STARTTLS, `AUTH XOAUTH2`/`PLAIN`, FUTURERELEASE
//! (RFC 4865) and the outbox's at-most-once phase tracking.

pub mod reply;
pub mod submission;

pub use reply::{EnhancedCode, Reply, ReplyReader};
pub use submission::{
    AuthFailure, EhloCaps, FutureRelease, Hold, Step, Submission, classify_auth_failure, dot_stuff, ehlo, plan_hold,
    reply_error,
};
