//! What a `SELECT` says about a mailbox, and how to synchronise it from a stored cursor
//! (email-messaging spec: UIDVALIDITY change ⇒ drop the mailbox's UID mapping and resync).

use vietmail_core_types::{ErrorCode, Protocol};
use vietmail_ports::SyncCursor;

use super::response::{Code, Untagged};

/// Server capabilities (`CAPABILITY` atoms, upper-cased).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Capabilities(Vec<String>);

impl Capabilities {
    #[must_use]
    pub fn new(atoms: Vec<String>) -> Self {
        Self(atoms.into_iter().map(|a| a.to_ascii_uppercase()).collect())
    }

    #[must_use]
    pub fn has(&self, name: &str) -> bool {
        self.0.iter().any(|a| a.eq_ignore_ascii_case(name))
    }

    /// `AUTH=` mechanisms.
    #[must_use]
    pub fn auth_mechanism(&self, mechanism: &str) -> bool {
        self.0.iter().any(|a| a.strip_prefix("AUTH=").is_some_and(|m| m.eq_ignore_ascii_case(mechanism)))
    }

    #[must_use]
    pub fn condstore(&self) -> bool {
        self.has("CONDSTORE") || self.has("QRESYNC")
    }

    #[must_use]
    pub fn gmail(&self) -> bool {
        self.has("X-GM-EXT-1")
    }

    #[must_use]
    pub fn literal_plus(&self) -> bool {
        self.has("LITERAL+")
    }
}

/// The state of a selected mailbox.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectInfo {
    pub uidvalidity: Option<u32>,
    pub uid_next: Option<u32>,
    pub highest_modseq: Option<u64>,
    pub exists: u32,
    pub read_only: bool,
}

impl SelectInfo {
    /// Collects the `SELECT` responses (untagged, then the tagged completion's code).
    #[must_use]
    pub fn from_responses(untagged: &[Untagged], tagged_code: Option<&Code>) -> Self {
        let mut info = Self::default();
        let mut apply = |code: &Code| match code {
            Code::UidValidity(v) => info.uidvalidity = Some(*v),
            Code::UidNext(n) => info.uid_next = Some(*n),
            Code::HighestModseq(m) => info.highest_modseq = Some(*m),
            Code::NoModseq => info.highest_modseq = None,
            Code::ReadOnly => info.read_only = true,
            _ => {}
        };
        for u in untagged {
            match u {
                Untagged::Status { code: Some(code), .. } => apply(code),
                Untagged::Exists(n) => info.exists = *n,
                _ => {}
            }
        }
        if let Some(code) = tagged_code {
            apply(code);
        }
        info
    }

    /// The cursor to store once the plan has been carried out.
    ///
    /// # Errors
    /// `protocol_violation` when the server omitted `UIDVALIDITY`.
    pub fn cursor(&self) -> Result<SyncCursor, ErrorCode> {
        Ok(SyncCursor::Imap {
            uidvalidity: self.uidvalidity.ok_or(ErrorCode::ProtocolViolation { protocol: Protocol::Imap })?,
            uid_next: self.uid_next.unwrap_or(1),
            highest_modseq: self.highest_modseq,
        })
    }
}

/// How to bring a mailbox up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MailboxSyncPlan {
    /// No usable cursor: list the mailbox (within the sync window) from scratch.
    Full,
    /// `UIDVALIDITY` changed: every stored UID of this mailbox is void. Drop the mapping
    /// (`ClearImapMapping`) and run a [`MailboxSyncPlan::Full`] sync; never duplicate messages.
    ResyncRequired,
    /// Same epoch: fetch UIDs from `new_from` on, and flag changes since `changed_since`
    /// (CONDSTORE) — or all flags when the server has no mod-sequences.
    Incremental { new_from: u32, changed_since: Option<u64> },
    /// Nothing changed (same `UIDNEXT` and `HIGHESTMODSEQ`).
    UpToDate,
}

/// Decides the plan for a mailbox.
///
/// # Errors
/// `protocol_violation` when the server omitted `UIDVALIDITY`.
pub fn plan_mailbox_sync(cursor: Option<&SyncCursor>, info: &SelectInfo) -> Result<MailboxSyncPlan, ErrorCode> {
    let uidvalidity = info.uidvalidity.ok_or(ErrorCode::ProtocolViolation { protocol: Protocol::Imap })?;
    let Some(SyncCursor::Imap { uidvalidity: known, uid_next, highest_modseq }) = cursor else {
        return Ok(MailboxSyncPlan::Full);
    };
    if *known != uidvalidity {
        return Ok(MailboxSyncPlan::ResyncRequired);
    }
    let same_next = info.uid_next.is_some_and(|n| n == *uid_next);
    let same_modseq = matches!((info.highest_modseq, highest_modseq), (Some(a), Some(b)) if a == *b);
    if same_next && same_modseq {
        return Ok(MailboxSyncPlan::UpToDate);
    }
    Ok(MailboxSyncPlan::Incremental {
        new_from: *uid_next,
        changed_since: highest_modseq.filter(|_| info.highest_modseq.is_some()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::imap::response::Status;

    fn select(uidvalidity: u32, uid_next: u32, modseq: Option<u64>) -> SelectInfo {
        let mut untagged = vec![
            Untagged::Exists(3),
            Untagged::Status { status: Status::Ok, code: Some(Code::UidValidity(uidvalidity)), text: String::new() },
            Untagged::Status { status: Status::Ok, code: Some(Code::UidNext(uid_next)), text: String::new() },
        ];
        if let Some(m) = modseq {
            untagged.push(Untagged::Status { status: Status::Ok, code: Some(Code::HighestModseq(m)), text: String::new() });
        }
        SelectInfo::from_responses(&untagged, Some(&Code::ReadWrite))
    }

    /// email-messaging › Đồng bộ lại an toàn khi IMAP đổi UIDVALIDITY (protocol part).
    #[test]
    fn uidvalidity_change_demands_a_resync() {
        let stored = SyncCursor::Imap { uidvalidity: 100, uid_next: 50, highest_modseq: Some(900) };
        let info = select(101, 3, Some(5));
        assert_eq!(plan_mailbox_sync(Some(&stored), &info), Ok(MailboxSyncPlan::ResyncRequired));
        // After the resync the new epoch is what gets stored.
        assert_eq!(info.cursor(), Ok(SyncCursor::Imap { uidvalidity: 101, uid_next: 3, highest_modseq: Some(5) }));
    }

    #[test]
    fn same_epoch_is_incremental_or_up_to_date() {
        let stored = SyncCursor::Imap { uidvalidity: 100, uid_next: 50, highest_modseq: Some(900) };
        assert_eq!(plan_mailbox_sync(Some(&stored), &select(100, 50, Some(900))), Ok(MailboxSyncPlan::UpToDate));
        assert_eq!(
            plan_mailbox_sync(Some(&stored), &select(100, 52, Some(905))),
            Ok(MailboxSyncPlan::Incremental { new_from: 50, changed_since: Some(900) })
        );
        assert_eq!(
            plan_mailbox_sync(Some(&stored), &select(100, 52, None)),
            Ok(MailboxSyncPlan::Incremental { new_from: 50, changed_since: None })
        );
        assert_eq!(plan_mailbox_sync(None, &select(1, 1, None)), Ok(MailboxSyncPlan::Full));
        assert!(plan_mailbox_sync(None, &SelectInfo::default()).is_err());
    }

    #[test]
    fn capability_queries() {
        let caps = Capabilities::new(vec!["IMAP4rev1".into(), "AUTH=XOAUTH2".into(), "qresync".into(), "X-GM-EXT-1".into()]);
        assert!(caps.auth_mechanism("xoauth2") && !caps.auth_mechanism("PLAIN"));
        assert!(caps.condstore() && caps.gmail() && !caps.literal_plus());
    }
}
