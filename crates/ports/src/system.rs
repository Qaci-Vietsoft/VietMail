//! Small OS services: time, browser, notifications, attachment files.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, ErrorCode, PrintDocument, SafeFileName, UtcTimestamp};

/// Time source, injectable so outbox schedules and the 200 ms rule budget are testable.
pub trait Clock: Send + Sync {
    /// Wall-clock UTC.
    fn now_utc(&self) -> UtcTimestamp;
    /// Monotonic time since an arbitrary origin (for budgets and timeouts).
    fn monotonic(&self) -> Duration;
}

/// The real clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    #[must_use]
    pub fn new() -> Self {
        Self { origin: Instant::now() }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_utc(&self) -> UtcTimestamp {
        let millis = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
            Err(before) => i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |m| -m),
        };
        UtcTimestamp::from_millis(millis)
    }

    fn monotonic(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// Opens a URL in the system browser (OAuth sign-in, a link the user chose to follow).
pub trait BrowserLauncher: Send + Sync {
    fn open_url(&self, url: &str) -> Result<(), ErrorCode>;
}

/// What to tell the user. Structured: the adapter (or app layer) renders localised text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NotificationKind {
    NewMail { count: u32 },
    AuthRequired,
    OutboxNeedsReview,
}

/// A system notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub account: Option<AccountId>,
    pub kind: NotificationKind,
}

/// System notifications (toasts).
pub trait Notifier: Send + Sync {
    fn notify(&self, notification: &Notification) -> Result<(), ErrorCode>;
}

/// Hands a message to the OS print system (Windows print spooler; "Microsoft Print to PDF"
/// covers exporting to PDF).
///
/// Contract for implementations: print `html` as a static page (it is self-contained, carries
/// its own Content-Security-Policy and needs no script), or lay out `document` natively; load
/// no resource other than the `<img>` URLs the page names, and nothing at all when it names
/// none. Opening the system print dialog is the adapter's choice.
pub trait PrintService: Send + Sync {
    /// # Errors
    /// `platform_failure { printing }` when the spooler refuses the job or the user cancels it.
    fn print(&self, document: &PrintDocument, html: &str) -> Result<(), ErrorCode>;
}

/// Writes a saved attachment to disk.
///
/// Contract for implementations: never overwrite an existing file (pick a unique name), write
/// inside `dir` only, and on Windows always attach Mark-of-the-Web (`Zone.Identifier` ADS with
/// `ZoneId=3`). Returns the path actually written.
pub trait AttachmentFileWriter: Send + Sync {
    fn write_attachment(&self, dir: &Path, name: &SafeFileName, bytes: &[u8]) -> Result<PathBuf, ErrorCode>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_clock_is_after_2025_and_monotonic() {
        let c = SystemClock::new();
        assert!(c.now_utc() > UtcTimestamp::from_millis(1_735_689_600_000));
        let a = c.monotonic();
        let b = c.monotonic();
        assert!(b >= a);
    }
}
