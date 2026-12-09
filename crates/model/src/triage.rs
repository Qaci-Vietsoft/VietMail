//! Inbox triage, pure decisions only: which messages a **Sweep** moves, what a **Quick Step**
//! may contain, and the local **Focused / Other** split.

use serde::{Deserialize, Serialize};
use vietmail_core_types::{ErrorCode, InputField, MailboxId, MessageId, UtcTimestamp};

const DAY_MS: i64 = 86_400_000;

/// How a Sweep clears one sender's mail out of a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum SweepMode {
    /// Every message now in the folder.
    MoveAll,
    /// Every message now, and a rule for those still to come.
    MoveAllAndFuture,
    /// All but the most recently received one.
    KeepLatest,
    /// Those received more than `days` days ago.
    KeepRecent { days: u32 },
}

/// The messages a Sweep moves, given each one's received time. A tie for the latest keeps the
/// one with the greatest id, so the choice never depends on input order.
#[must_use]
pub fn sweep_targets(messages: &[(MessageId, UtcTimestamp)], mode: SweepMode, now: UtcTimestamp) -> Vec<MessageId> {
    match mode {
        SweepMode::MoveAll | SweepMode::MoveAllAndFuture => messages.iter().map(|(id, _)| *id).collect(),
        SweepMode::KeepLatest => {
            let latest = messages.iter().max_by_key(|(id, at)| (*at, *id)).map(|(id, _)| *id);
            messages.iter().map(|(id, _)| *id).filter(|id| Some(*id) != latest).collect()
        }
        SweepMode::KeepRecent { days } => {
            let cutoff = now.saturating_add_millis(-i64::from(days).saturating_mul(DAY_MS));
            messages.iter().filter(|(_, at)| *at < cutoff).map(|(id, _)| *id).collect()
        }
    }
}

/// One step of a Quick Step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum QuickAction {
    AddLabel { label: String },
    MarkRead,
    MarkUnread,
    Flag,
    Pin,
    MoveTo { mailbox: MailboxId },
    Archive,
    Delete,
}

impl QuickAction {
    /// Takes the message out of the folder it is shown in: only allowed as the last step.
    #[must_use]
    pub const fn leaves_folder(&self) -> bool {
        matches!(self, Self::MoveTo { .. } | Self::Archive | Self::Delete)
    }
}

/// A named chain of actions run on a message with one click.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickStep {
    pub name: String,
    pub actions: Vec<QuickAction>,
}

/// Most Quick Steps per account, and most steps in one.
pub const MAX_QUICK_STEPS: usize = 50;
pub const MAX_QUICK_ACTIONS: usize = 10;

/// Checks a whole set of Quick Steps before it is saved.
///
/// # Errors
/// `invalid_input { quick_step }`: an empty or overlong or duplicate name (case ignored), no
/// action or too many, or an action that leaves the folder before the last step.
pub fn validate_quick_steps(steps: &[QuickStep]) -> Result<(), ErrorCode> {
    let bad = ErrorCode::InvalidInput { field: InputField::QuickStep };
    if steps.len() > MAX_QUICK_STEPS {
        return Err(bad);
    }
    let mut names: Vec<String> = Vec::with_capacity(steps.len());
    for s in steps {
        let name = s.name.trim().to_lowercase();
        let n = s.actions.len();
        let early_exit = s.actions.iter().take(n.saturating_sub(1)).any(QuickAction::leaves_folder);
        let bad_label = s.actions.iter().any(|a| matches!(a, QuickAction::AddLabel { label } if label.trim().is_empty()));
        if name.is_empty() || name.chars().count() > 64 || names.contains(&name) || n == 0 || n > MAX_QUICK_ACTIONS || early_exit || bad_label
        {
            return Err(bad);
        }
        names.push(name);
    }
    Ok(())
}

/// The two tabs of the inbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Focus {
    Focused,
    Other,
}

/// What decides a message's tab, computed on this device only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FocusSignals {
    /// Mass mail: `List-Id`, `List-Unsubscribe`, `Precedence: bulk|list|junk`, or
    /// `Auto-Submitted` other than `no`.
    pub bulk: bool,
    /// The user has written to this sender.
    pub correspondent: bool,
    /// "Always move this sender to …".
    pub overridden: Option<Focus>,
}

/// The sender override first; then people the user writes to; then mass mail goes to Other;
/// any other message from a person is Focused.
#[must_use]
pub fn classify(signals: FocusSignals) -> Focus {
    match signals.overridden {
        Some(f) => f,
        None if signals.correspondent || !signals.bulk => Focus::Focused,
        None => Focus::Other,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn sweep_keeps_the_latest_or_the_recent_ones() {
        let now = UtcTimestamp::from_millis(100 * DAY_MS);
        let ids: Vec<MessageId> = (0..5).map(|_| MessageId::new()).collect();
        let mail: Vec<(MessageId, UtcTimestamp)> =
            ids.iter().enumerate().map(|(i, id)| (*id, UtcTimestamp::from_millis((95 + i as i64) * DAY_MS))).collect();
        assert_eq!(sweep_targets(&mail, SweepMode::MoveAll, now).len(), 5);
        let swept = sweep_targets(&mail, SweepMode::KeepLatest, now);
        assert_eq!(swept.len(), 4);
        assert!(!swept.contains(&ids[4]));
        // Received on days 95..=99: three days back is day 97.
        assert_eq!(sweep_targets(&mail, SweepMode::KeepRecent { days: 3 }, now), ids[..2]);
        assert!(sweep_targets(&[], SweepMode::KeepLatest, now).is_empty());
    }

    #[test]
    fn quick_steps_end_with_at_most_one_move() {
        let step = |actions: Vec<QuickAction>| QuickStep { name: "Hoàn tất báo cáo".into(), actions };
        let done = step(vec![QuickAction::AddLabel { label: "Đã xử lý".into() }, QuickAction::MarkRead, QuickAction::Archive]);
        assert_eq!(validate_quick_steps(std::slice::from_ref(&done)), Ok(()));
        let bad = Err(ErrorCode::InvalidInput { field: InputField::QuickStep });
        assert_eq!(validate_quick_steps(&[step(vec![QuickAction::Archive, QuickAction::MarkRead])]), bad);
        assert_eq!(validate_quick_steps(&[step(vec![])]), bad);
        assert_eq!(validate_quick_steps(&[done.clone(), QuickStep { name: " HOÀN TẤT BÁO CÁO ".into(), ..done }]), bad);
    }

    #[test]
    fn people_are_focused_mass_mail_is_other_unless_overridden() {
        let s = |bulk, correspondent, overridden| classify(FocusSignals { bulk, correspondent, overridden });
        assert_eq!(s(false, false, None), Focus::Focused);
        assert_eq!(s(true, false, None), Focus::Other);
        assert_eq!(s(true, true, None), Focus::Focused);
        assert_eq!(s(true, false, Some(Focus::Focused)), Focus::Focused);
        assert_eq!(s(false, true, Some(Focus::Other)), Focus::Other);
    }
}
