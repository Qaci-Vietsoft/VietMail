//! The account sync cursor. A JMAP state alone resumes incremental sync; the initial full sync
//! pages through `Email/query` and must also remember its position, which it does by the last
//! id fetched (`anchor`), stable while mail arrives.

/// Where account sync stands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountCursor {
    /// Initial sync in progress: `state` was captured on the first page, `anchor` is the last
    /// email id delivered so far.
    Full { state: String, anchor: String },
    /// Incremental: `Email/changes` since this state.
    Changes { state: String },
}

/// Marks a full-sync cursor. JMAP ids never contain `|`, so the anchor ends at the first one.
const FULL_PREFIX: &str = "vm-full|";

impl AccountCursor {
    /// The string kept in `SyncCursor::Jmap { state }`.
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Self::Full { state, anchor } => format!("{FULL_PREFIX}{anchor}|{state}"),
            Self::Changes { state } => state.clone(),
        }
    }

    #[must_use]
    pub fn decode(s: &str) -> Self {
        if let Some(rest) = s.strip_prefix(FULL_PREFIX)
            && let Some((anchor, state)) = rest.split_once('|')
            && crate::is_valid_id(anchor)
        {
            return Self::Full { state: state.to_owned(), anchor: anchor.to_owned() };
        }
        Self::Changes { state: s.to_owned() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursors_round_trip_and_plain_states_stay_plain() {
        for c in [
            AccountCursor::Full { state: "s|9:x".into(), anchor: "Mabc-_1".into() },
            AccountCursor::Changes { state: "abc123".into() },
        ] {
            assert_eq!(AccountCursor::decode(&c.encode()), c);
        }
        assert_eq!(AccountCursor::decode("vm-full|bad id|s"), AccountCursor::Changes { state: "vm-full|bad id|s".into() });
    }
}
