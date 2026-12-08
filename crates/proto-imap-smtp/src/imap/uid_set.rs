//! IMAP sequence sets (`1:3,7,9:*`) as sent in commands and received in `VANISHED` / `MODIFIED`.

use vietmail_core_types::{ErrorCode, Protocol};

/// Most ranges accepted from a server in one set.
const MAX_RANGES: usize = 100_000;

/// A set of UIDs as inclusive ranges. `u32::MAX` stands for `*`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UidSet(Vec<(u32, u32)>);

impl UidSet {
    /// The compact set holding exactly `uids`.
    #[must_use]
    pub fn from_uids(uids: &[u32]) -> Self {
        let mut sorted = uids.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        let mut ranges: Vec<(u32, u32)> = Vec::new();
        for uid in sorted {
            match ranges.last_mut() {
                Some((_, hi)) if hi.checked_add(1) == Some(uid) => *hi = uid,
                _ => ranges.push((uid, uid)),
            }
        }
        Self(ranges)
    }

    /// `from:*`.
    #[must_use]
    pub fn from_onwards(from: u32) -> Self {
        Self(vec![(from, u32::MAX)])
    }

    /// `lo:hi` (empty when `lo > hi`).
    #[must_use]
    pub fn range(lo: u32, hi: u32) -> Self {
        if lo > hi { Self::default() } else { Self(vec![(lo, hi)]) }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[must_use]
    pub fn contains(&self, uid: u32) -> bool {
        self.0.iter().any(|&(lo, hi)| (lo..=hi).contains(&uid))
    }

    /// Every UID of the set, refusing to expand more than `max` (an open `*` range is refused).
    #[must_use]
    pub fn expand(&self, max: usize) -> Option<Vec<u32>> {
        let mut out = Vec::new();
        for &(lo, hi) in &self.0 {
            if hi == u32::MAX {
                return None;
            }
            let count = usize::try_from(hi - lo).ok()?.checked_add(1)?;
            if out.len() + count > max {
                return None;
            }
            out.extend(lo..=hi);
        }
        Some(out)
    }

    /// Parses a server-sent set.
    ///
    /// # Errors
    /// `protocol_violation` when malformed or holding more than 100 000 ranges.
    pub fn parse(s: &str, protocol: Protocol) -> Result<Self, ErrorCode> {
        let err = ErrorCode::ProtocolViolation { protocol };
        let mut ranges = Vec::new();
        for part in s.split(',') {
            if ranges.len() >= MAX_RANGES {
                return Err(err);
            }
            let num = |t: &str| -> Result<u32, ErrorCode> {
                if t == "*" { Ok(u32::MAX) } else { t.parse::<u32>().ok().filter(|&n| n > 0).ok_or(err.clone()) }
            };
            let (lo, hi) = match part.split_once(':') {
                Some((a, b)) => (num(a)?, num(b)?),
                None => {
                    let n = num(part)?;
                    (n, n)
                }
            };
            ranges.push((lo.min(hi), lo.max(hi)));
        }
        Ok(Self(ranges))
    }
}

impl std::fmt::Display for UidSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, &(lo, hi)) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            let end = |n: u32| if n == u32::MAX { "*".to_owned() } else { n.to_string() };
            if lo == hi {
                f.write_str(&end(lo))?;
            } else {
                write!(f, "{}:{}", end(lo), end(hi))?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compacts_and_round_trips() {
        let s = UidSet::from_uids(&[9, 1, 2, 3, 7, 3]);
        assert_eq!(s.to_string(), "1:3,7,9");
        assert_eq!(UidSet::parse("1:3,7,9", Protocol::Imap).unwrap(), s);
        assert_eq!(UidSet::from_onwards(42).to_string(), "42:*");
        assert_eq!(UidSet::parse("5:2", Protocol::Imap).unwrap().expand(10), Some(vec![2, 3, 4, 5]));
        assert!(!s.contains(8) && s.contains(7));
    }

    #[test]
    fn hostile_sets_are_bounded() {
        assert!(UidSet::parse("1:*", Protocol::Imap).unwrap().expand(10).is_none());
        assert!(UidSet::parse("1:4000000000", Protocol::Imap).unwrap().expand(1000).is_none());
        for bad in ["", "0", "a", "1:", "1,,2", "-3"] {
            assert!(UidSet::parse(bad, Protocol::Imap).is_err(), "{bad}");
        }
    }
}
