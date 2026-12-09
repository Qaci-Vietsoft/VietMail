//! Snooze: a message leaves `Inbox` until a wake time, then comes back unread at the top.
//!
//! The schedule is a local setting ([`SNOOZE`]); the message carries the `vm-snoozed` keyword
//! (queued like any keyword, so it works offline and other VietMail devices hide it too). Due
//! items are woken at the start of every sync and on every outbox tick, so a wake time that
//! passed while the application was closed is honoured on the next start.

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, ErrorCode, InputField, Keyword, MailboxRole, MessageId, UtcTimestamp};
use vietmail_ports::{MessageRecord, PendingOpKind};

use crate::api::{CommandResult, DomainEvent, QueryResult, SnoozedView};
use crate::core::{Core, put_setting};

/// Setting: the snoozed messages of an account.
pub(crate) const SNOOZE: &str = "snooze";
/// Setting: messages woken recently, sorted as if they had just arrived.
pub(crate) const WOKEN: &str = "snooze/woken";
/// How long a woken message keeps its place at the top.
const WOKEN_KEEP_MS: i64 = 3 * 24 * 3_600_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SnoozeItem {
    pub message: MessageId,
    pub wake_at: UtcTimestamp,
}

pub(crate) fn is_snoozed(m: &MessageRecord) -> bool {
    m.keywords.iter().any(|k| k.as_str() == Keyword::SNOOZED)
}

fn keyword(name: &str) -> Result<Keyword, ErrorCode> {
    Keyword::new(name).map_err(|_| ErrorCode::StorageCorrupted)
}

impl Core {
    fn snoozed(&self, account: AccountId) -> Result<Vec<SnoozeItem>, ErrorCode> {
        Ok(self.setting(account, SNOOZE)?.unwrap_or_default())
    }

    /// Wake times of messages woken recently (for sorting `Inbox`).
    pub(crate) fn woken(&self, account: AccountId) -> Result<Vec<(MessageId, UtcTimestamp)>, ErrorCode> {
        Ok(self.setting(account, WOKEN)?.unwrap_or_default())
    }

    pub(crate) fn cmd_snooze(&self, account: AccountId, message: MessageId, wake_at: UtcTimestamp) -> Result<CommandResult, ErrorCode> {
        if wake_at <= self.now() {
            return Err(ErrorCode::InvalidInput { field: InputField::Schedule });
        }
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let boxes: Vec<_> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &boxes, |r| r.may_set_keywords)?;
        let mut items = self.snoozed(account)?;
        items.retain(|i| i.message != message);
        items.push(SnoozeItem { message, wake_at });
        let kinds = vec![PendingOpKind::SetKeyword { message, keyword: keyword(Keyword::SNOOZED)? }];
        self.queue_with(account, msg, kinds, vec![put_setting(SNOOZE.into(), &items, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_unsnooze(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let msg = self.message(account, message)?;
        let mut items = self.snoozed(account)?;
        items.retain(|i| i.message != message);
        let kinds = vec![PendingOpKind::UnsetKeyword { message, keyword: keyword(Keyword::SNOOZED)? }];
        self.queue_with(account, msg, kinds, vec![put_setting(SNOOZE.into(), &items, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn query_snoozed(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        self.record(account)?;
        let mut items: Vec<SnoozedView> = self
            .snoozed(account)?
            .into_iter()
            .filter_map(|i| self.message(account, i.message).ok().map(|message| SnoozedView { message, wake_at: i.wake_at }))
            .collect();
        items.sort_by_key(|v| v.wake_at);
        Ok(QueryResult::Snoozed { items })
    }

    /// Brings back every message whose wake time has passed: `vm-snoozed` and `$seen` removed,
    /// recorded as just woken, [`DomainEvent::SnoozeWokeUp`] emitted. A message deleted in the
    /// meantime is simply dropped from the schedule.
    pub(crate) fn wake_snoozed(&self, account: AccountId) -> Result<(), ErrorCode> {
        let now = self.now();
        let items = self.snoozed(account)?;
        if !items.iter().any(|i| i.wake_at <= now) {
            return Ok(());
        }
        let (due, waiting): (Vec<_>, Vec<_>) = items.into_iter().partition(|i| i.wake_at <= now);
        let mut woken: Vec<(MessageId, UtcTimestamp)> = self.woken(account)?;
        woken.retain(|(m, at)| now.as_millis().saturating_sub(at.as_millis()) < WOKEN_KEEP_MS && !due.iter().any(|d| d.message == *m));
        let mut settings = vec![put_setting(SNOOZE.into(), &waiting, Vec::new())?];
        let mut woke = Vec::new();
        for item in &due {
            if let Ok(msg) = self.message(account, item.message) {
                woken.push((item.message, now));
                let kinds = vec![
                    PendingOpKind::UnsetKeyword { message: item.message, keyword: keyword(Keyword::SNOOZED)? },
                    PendingOpKind::UnsetKeyword { message: item.message, keyword: keyword(Keyword::SEEN)? },
                ];
                self.queue_with(account, msg, kinds, Vec::new())?;
                woke.push(item.message);
            }
        }
        settings.push(put_setting(WOKEN.into(), &woken, Vec::new())?);
        self.commit(account, settings)?;
        for message in woke {
            self.emit(DomainEvent::SnoozeWokeUp { account, message });
        }
        Ok(())
    }

    /// Whether `mailbox` is the account's `Inbox` (snoozed mail is hidden there).
    pub(crate) fn is_inbox(&self, account: AccountId, mailbox: vietmail_core_types::MailboxId) -> bool {
        self.mailbox_by_role(account, MailboxRole::Inbox).is_ok_and(|m| m.id == mailbox)
    }
}
