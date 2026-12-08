//! UTC instants as milliseconds since the Unix epoch.

use serde::{Deserialize, Serialize};

/// A UTC instant, in milliseconds since 1970-01-01T00:00:00Z.
///
/// Kept as a bare integer so it serialises compactly and identically on every frontend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct UtcTimestamp(i64);

impl UtcTimestamp {
    /// The instant `millis` milliseconds after the epoch (negative is before it).
    #[must_use]
    pub const fn from_millis(millis: i64) -> Self {
        Self(millis)
    }

    /// The instant `secs` seconds after the epoch, saturating at the representable range.
    #[must_use]
    pub const fn from_unix_seconds(secs: i64) -> Self {
        Self(secs.saturating_mul(1000))
    }

    /// Milliseconds since the epoch.
    #[must_use]
    pub const fn as_millis(self) -> i64 {
        self.0
    }

    /// Whole seconds since the epoch (rounded toward negative infinity).
    #[must_use]
    pub const fn as_unix_seconds(self) -> i64 {
        self.0.div_euclid(1000)
    }

    /// This instant moved by `millis` (saturating, never overflowing).
    #[must_use]
    pub const fn saturating_add_millis(self, millis: i64) -> Self {
        Self(self.0.saturating_add(millis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_saturates_instead_of_overflowing() {
        let t = UtcTimestamp::from_millis(i64::MAX - 1);
        assert_eq!(t.saturating_add_millis(10).as_millis(), i64::MAX);
        assert_eq!(UtcTimestamp::from_unix_seconds(i64::MAX).as_millis(), i64::MAX);
    }

    #[test]
    fn seconds_round_down() {
        assert_eq!(UtcTimestamp::from_millis(1_999).as_unix_seconds(), 1);
        assert_eq!(UtcTimestamp::from_millis(-1).as_unix_seconds(), -1);
    }
}
