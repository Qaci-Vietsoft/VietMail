//! Outbox state tracking and uncertain-send prompts for the desktop UI.
//!
//! - Gmail-style undo window, 5 s by default and 5–30 s in Cài đặt › Chung ([`undo_send_seconds`]).
//! - Offline / transient failures stay quiet and toast once delivered when the network returns;
//!   actionable failures (rejected address, expired sign-in) surface a plain Vietnamese error.
//! - Uncertain sends (`OutboxState::UncertainNeedsReview`, e.g. connection lost mid-send or
//!   crash during `Dispatching`) prompt the user explicitly and never auto-resend.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use eframe::egui;
use vietmail_core_types::{AccountId, DraftId, ErrorCode, OutboxItemId, OutboxState, UtcTimestamp};
use vietmail_engine::ReviewResolution;
use vietmail_ports::OutboxItem;

use crate::icons::Icon;
use crate::prefs::SendPrefs;
use crate::texts;
use crate::theme::{self, Tone};
use crate::widgets::{self, Kind};

/// The default undo-send delay in seconds (Gmail-style); Cài đặt › Chung chooses 5–30 s
/// ([`undo_send_seconds`]).
pub const UNDO_SEND_SECONDS: u32 = SendPrefs::UNDO_MIN;

/// The delays offered in Cài đặt › Chung.
pub const UNDO_SEND_CHOICES: [u32; 5] = [5, 10, 15, 20, 30];

/// The delay in force: read from `send-prefs.json` at start-up, changed by Cài đặt › Chung.
static UNDO_SEND_DELAY: AtomicU32 = AtomicU32::new(UNDO_SEND_SECONDS);

/// The undo-send delay chosen, in seconds: the window the engine holds a sent message and the
/// "Hoàn tác" toast's countdown.
#[must_use]
pub fn undo_send_seconds() -> u32 {
    UNDO_SEND_DELAY.load(Ordering::Relaxed)
}

/// Reads the saved delay of `data_dir` (start-up).
pub fn load_undo_send_delay(data_dir: &Path) -> u32 {
    let secs = SendPrefs::load(data_dir).undo_send_delay;
    UNDO_SEND_DELAY.store(secs, Ordering::Relaxed);
    secs
}

/// Saves `secs` as the delay of `data_dir` and puts it in force for the next send. A value out of
/// 5–30 s is refused.
///
/// # Errors
/// `InvalidInput` for a value out of range; the file-system error when it cannot be written.
pub fn set_undo_send_delay(data_dir: &Path, secs: u32) -> std::io::Result<()> {
    store_undo_delay(&UNDO_SEND_DELAY, data_dir, secs)
}

fn store_undo_delay(cell: &AtomicU32, data_dir: &Path, secs: u32) -> std::io::Result<()> {
    if !(SendPrefs::UNDO_MIN..=SendPrefs::UNDO_MAX).contains(&secs) {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "undo delay out of 5–30 s"));
    }
    SendPrefs { undo_send_delay: secs }.save(data_dir)?;
    cell.store(secs, Ordering::Relaxed);
    Ok(())
}

/// Toast shown immediately when the user clicks Gửi while the engine queues the message.
pub const TOAST_SENDING: &str = "Đang gửi…";
/// Toast shown once the message is queued in the 5-second undo window (paired with "Hoàn tác").
pub const TOAST_SENT: &str = "Đã gửi";
/// Fallback toast when an offline/delayed message finally leaves the outbox.
pub const TOAST_QUEUED_SENT: &str = "Đã gửi thư đang chờ.";
/// Toast shown when "Hoàn tác" is clicked too late (the message already started sending).
pub const TOAST_UNDO_TOO_LATE: &str = "Không kịp hoàn tác: thư đã bắt đầu gửi.";

/// User prompt for `OutboxState::UncertainNeedsReview`.
pub const UNCERTAIN_PROMPT: &str = "Thư có thể đã được gửi. Gửi lại hay bỏ?";
pub const BTN_RESEND: &str = "Gửi lại";
pub const BTN_DISCARD: &str = "Bỏ thư";
pub const BTN_OPEN_SENT: &str = "Mở Đã gửi";

/// Failures the engine retries automatically when the network or server recovers.
#[must_use]
pub const fn is_transient(e: &ErrorCode) -> bool {
    matches!(e, ErrorCode::NetworkUnavailable | ErrorCode::ServerTemporarilyUnavailable { .. })
}

/// One outbox item in `UncertainNeedsReview` waiting for the user's explicit decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UncertainItem {
    pub account: AccountId,
    pub item: OutboxItemId,
    pub subject: Option<String>,
    /// True while a `ResolveReview` command is in flight (prevents duplicate clicks).
    pub resolving: bool,
}

/// User choice on an uncertain-send prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UncertainAction {
    Resend { account: AccountId, item: OutboxItemId },
    Discard { account: AccountId, item: OutboxItemId },
    OpenSent { account: AccountId, item: OutboxItemId },
}

/// Engine or navigation effect produced by [`UncertainSendState::apply_action`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UncertainEffect {
    /// Open the account's Sent folder so the user can verify delivery (prompt stays visible).
    OpenSent { account: AccountId },
    /// Resolve the uncertain item in the engine (`SendAgain` or `Discard`).
    Resolve { account: AccountId, item: OutboxItemId, resolution: ReviewResolution },
}

/// Tracks every `UncertainNeedsReview` item across accounts so the UI prompts the user without
/// ever auto-resending.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UncertainSendState {
    items: Vec<UncertainItem>,
}

impl UncertainSendState {
    #[must_use]
    pub fn items(&self) -> &[UncertainItem] {
        &self.items
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn is_resolving(&self, account: AccountId, item: OutboxItemId) -> bool {
        self.items.iter().any(|u| u.account == account && u.item == item && u.resolving)
    }

    /// Records that `(account, item)` needs user review. Idempotent; fills in `subject` if newly
    /// available.
    pub fn note_needs_review(&mut self, account: AccountId, item: OutboxItemId, subject: Option<String>) {
        let subject = subject.filter(|s| !s.trim().is_empty());
        if let Some(existing) = self.items.iter_mut().find(|u| u.account == account && u.item == item) {
            if existing.subject.is_none() && subject.is_some() {
                existing.subject = subject;
            }
            return;
        }
        self.items.push(UncertainItem { account, item, subject, resolving: false });
    }

    /// Reconciles `account`'s uncertain items against an authoritative outbox snapshot.
    pub fn sync_outbox(&mut self, account: AccountId, outbox: &[OutboxItem], subjects: &HashMap<DraftId, String>) {
        let uncertain_ids: Vec<OutboxItemId> = outbox
            .iter()
            .filter(|i| matches!(i.state, OutboxState::UncertainNeedsReview { .. }))
            .map(|i| i.id)
            .collect();
        self.items.retain(|u| u.account != account || uncertain_ids.contains(&u.item));
        for item in outbox {
            if matches!(item.state, OutboxState::UncertainNeedsReview { .. }) {
                let subject = subjects.get(&item.draft).cloned();
                self.note_needs_review(account, item.id, subject);
            }
        }
    }

    /// Refreshes subjects once draft metadata for `account` arrives.
    pub fn update_subjects(&mut self, account: AccountId, outbox: &[OutboxItem], subjects: &HashMap<DraftId, String>) {
        for entry in self.items.iter_mut().filter(|u| u.account == account) {
            if let Some(item) = outbox.iter().find(|i| i.id == entry.item)
                && let Some(subject) = subjects.get(&item.draft).filter(|s| !s.trim().is_empty())
            {
                entry.subject = Some(subject.clone());
            }
        }
    }

    /// Follows `DomainEvent::OutboxStateChanged`.
    pub fn on_state_changed(
        &mut self,
        account: AccountId,
        item: OutboxItemId,
        state: Option<&OutboxState>,
        subject: Option<String>,
    ) {
        if matches!(state, Some(OutboxState::UncertainNeedsReview { .. })) {
            self.note_needs_review(account, item, subject);
        } else {
            self.items.retain(|u| !(u.account == account && u.item == item));
        }
    }

    /// Applies a user button click; returns the command/navigation effect to execute.
    ///
    /// - `OpenSent` never dismisses or locks the item so the user can check Sent and then decide.
    /// - `Resend` and `Discard` lock the item while in flight so double-clicks only fire once.
    pub fn apply_action(&mut self, action: UncertainAction) -> Option<UncertainEffect> {
        match action {
            UncertainAction::OpenSent { account, .. } => Some(UncertainEffect::OpenSent { account }),
            UncertainAction::Resend { account, item } => self.begin_resolve(account, item).then_some(
                UncertainEffect::Resolve { account, item, resolution: ReviewResolution::SendAgain },
            ),
            UncertainAction::Discard { account, item } => self.begin_resolve(account, item).then_some(
                UncertainEffect::Resolve { account, item, resolution: ReviewResolution::Discard },
            ),
        }
    }

    /// Marks an item as resolving (returns `false` if already resolving or unknown).
    fn begin_resolve(&mut self, account: AccountId, item: OutboxItemId) -> bool {
        let Some(entry) = self.items.iter_mut().find(|u| u.account == account && u.item == item) else {
            // Item may be clicked from the outbox window before its event arrived: allow once.
            self.items.push(UncertainItem { account, item, subject: None, resolving: true });
            return true;
        };
        if entry.resolving {
            return false;
        }
        entry.resolving = true;
        true
    }

    /// Clears the in-flight lock if `Command::ResolveReview` failed so the user can retry.
    pub fn resolve_failed(&mut self, account: AccountId, item: OutboxItemId) {
        if let Some(entry) = self.items.iter_mut().find(|u| u.account == account && u.item == item) {
            entry.resolving = false;
        }
    }

    /// Drops items belonging to a removed account.
    pub fn clear_account(&mut self, account: AccountId) {
        self.items.retain(|u| u.account != account);
    }

    /// Draws the non-blocking top banner for pending uncertain sends.
    pub fn banner(&self, ui: &mut egui::Ui) -> Option<UncertainAction> {
        let mut action = None;
        for entry in &self.items {
            widgets::banner(ui, Tone::Wait, Some(Icon::Alert), |ui| {
                let heading = match &entry.subject {
                    Some(subject) => format!("{UNCERTAIN_PROMPT} ({subject})"),
                    None => UNCERTAIN_PROMPT.to_owned(),
                };
                ui.label(theme::bold(heading, theme::SIZE_BODY));
                ui.horizontal_wrapped(|ui| {
                    ui.add_enabled_ui(!entry.resolving, |ui| {
                        if widgets::button(ui, Kind::Primary, Some(Icon::Send), BTN_RESEND, 30.0).clicked() {
                            action = Some(UncertainAction::Resend { account: entry.account, item: entry.item });
                        }
                        if widgets::button(ui, Kind::Danger, Some(Icon::Trash), BTN_DISCARD, 30.0).clicked() {
                            action = Some(UncertainAction::Discard { account: entry.account, item: entry.item });
                        }
                    });
                    if widgets::button(ui, Kind::Secondary, Some(Icon::Folder), BTN_OPEN_SENT, 30.0).clicked() {
                        action = Some(UncertainAction::OpenSent { account: entry.account, item: entry.item });
                    }
                    if entry.resolving {
                        ui.spinner();
                    }
                });
            });
        }
        action
    }
}

/// UI-level notice produced when an outbox item changes state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxNotice {
    /// Hide any undo toast still on screen for this item (transmission started or item left).
    ClearUndo { account: AccountId, item: OutboxItemId },
    /// A message that waited offline / through a temporary error (or manual retry) just went out.
    SentDelayed { text: String },
    /// A send failed with an actionable error that requires the user's attention.
    ActionableError { text: String, error: ErrorCode },
}

#[derive(Debug, Clone)]
struct TrackedOutbox {
    account: AccountId,
    subject: Option<String>,
    last_state: Option<OutboxState>,
    delayed: bool,
    user_removed: bool,
}

/// Tracks outbox transitions so the UI:
/// - stays quiet on offline / temporary send failures,
/// - toasts when a queued/delayed message goes out after the network returns,
/// - surfaces plain Vietnamese errors only when the user must act.
#[derive(Debug, Default)]
pub struct OutboxTracker {
    items: HashMap<OutboxItemId, TrackedOutbox>,
}

impl OutboxTracker {
    /// Records a newly queued send (from `Tag::Sent` / `Tag::Scheduled`).
    pub fn note_queued(
        &mut self,
        account: AccountId,
        item: OutboxItemId,
        state: OutboxState,
        subject: Option<String>,
    ) {
        let subject = subject.filter(|s| !s.trim().is_empty());
        let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
            account,
            subject: None,
            last_state: None,
            delayed: false,
            user_removed: false,
        });
        entry.account = account;
        if entry.subject.is_none() && subject.is_some() {
            entry.subject = subject;
        }
        if entry.last_state.is_none() {
            entry.last_state = Some(state);
        }
    }

    /// Marks an item as manually retried (`RetrySend` or `ResolveReview::SendAgain`) so we toast
    /// when it finally succeeds.
    pub fn note_manual_retry(&mut self, account: AccountId, item: OutboxItemId, subject: Option<String>) {
        let subject = subject.filter(|s| !s.trim().is_empty());
        let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
            account,
            subject: None,
            last_state: None,
            delayed: true,
            user_removed: false,
        });
        entry.account = account;
        entry.delayed = true;
        entry.user_removed = false;
        if entry.subject.is_none() && subject.is_some() {
            entry.subject = subject;
        }
    }

    /// Marks an item as explicitly withdrawn or resolved by the user (undo, cancel schedule,
    /// discard, or marked delivered) so `state: None` does not show an auto-sent toast.
    pub fn note_user_removed(&mut self, item: OutboxItemId) {
        if let Some(entry) = self.items.get_mut(&item) {
            entry.user_removed = true;
        } else {
            self.items.insert(
                item,
                TrackedOutbox {
                    account: AccountId::new(),
                    subject: None,
                    last_state: None,
                    delayed: false,
                    user_removed: true,
                },
            );
        }
    }

    /// Returns any known subject for `item`.
    #[must_use]
    pub fn subject(&self, item: OutboxItemId) -> Option<&str> {
        self.items.get(&item).and_then(|e| e.subject.as_deref())
    }

    /// Updates tracked items from a `Query::Outbox` snapshot (important after an app restart or
    /// while an account was offline).
    pub fn sync_outbox(
        &mut self,
        account: AccountId,
        outbox: &[OutboxItem],
        subjects: &HashMap<DraftId, String>,
        now: UtcTimestamp,
    ) {
        for item in outbox {
            let subject = subjects.get(&item.draft).filter(|s| !s.trim().is_empty()).cloned();
            let overdue_offline = matches!(item.state, OutboxState::Pending { send_at }
                if item.hold_until.is_none()
                    && !item.scheduled_locally
                    && now.as_millis() > send_at.as_millis().saturating_add(10_000));
            let transient_failed = matches!(&item.state, OutboxState::FailedRetryable { reason, .. } if is_transient(reason));
            let entry = self.items.entry(item.id).or_insert_with(|| TrackedOutbox {
                account,
                subject: None,
                last_state: Some(item.state.clone()),
                delayed: false,
                user_removed: false,
            });
            entry.account = account;
            if entry.subject.is_none() && subject.is_some() {
                entry.subject = subject;
            }
            if overdue_offline || transient_failed {
                entry.delayed = true;
            }
        }
    }

    /// Processes `DomainEvent::OutboxStateChanged` and returns any UI notices to show.
    pub fn on_state_changed(
        &mut self,
        account: AccountId,
        item: OutboxItemId,
        state: Option<&OutboxState>,
    ) -> Vec<OutboxNotice> {
        let mut notices = Vec::new();
        match state {
            Some(OutboxState::Pending { .. }) => {
                let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
                    account,
                    subject: None,
                    last_state: None,
                    delayed: false,
                    user_removed: false,
                });
                entry.account = account;
                // Moving from Dispatching or FailedRetryable back to Pending means a transient
                // failure backed off or was re-queued for auto-send when the network returns.
                if matches!(
                    entry.last_state,
                    Some(OutboxState::Dispatching { .. } | OutboxState::FailedRetryable { .. })
                ) {
                    entry.delayed = true;
                }
                entry.last_state = state.cloned();
            }
            Some(OutboxState::Dispatching { .. }) => {
                notices.push(OutboxNotice::ClearUndo { account, item });
                let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
                    account,
                    subject: None,
                    last_state: None,
                    delayed: false,
                    user_removed: false,
                });
                entry.account = account;
                entry.last_state = state.cloned();
            }
            Some(OutboxState::FailedRetryable { reason, .. }) => {
                notices.push(OutboxNotice::ClearUndo { account, item });
                let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
                    account,
                    subject: None,
                    last_state: None,
                    delayed: false,
                    user_removed: false,
                });
                entry.account = account;
                entry.last_state = state.cloned();
                if is_transient(reason) {
                    // Offline / temporary failure: queue silently for auto-send.
                    entry.delayed = true;
                } else {
                    notices.push(OutboxNotice::ActionableError {
                        text: texts::send_error(reason),
                        error: reason.clone(),
                    });
                }
            }
            Some(OutboxState::UncertainNeedsReview { .. } | OutboxState::Sent { .. }) => {
                notices.push(OutboxNotice::ClearUndo { account, item });
                let entry = self.items.entry(item).or_insert_with(|| TrackedOutbox {
                    account,
                    subject: None,
                    last_state: None,
                    delayed: false,
                    user_removed: false,
                });
                entry.account = account;
                entry.last_state = state.cloned();
            }
            None => {
                notices.push(OutboxNotice::ClearUndo { account, item });
                if let Some(entry) = self.items.remove(&item)
                    && entry.delayed
                    && !entry.user_removed
                {
                    let text = match entry.subject {
                        Some(subject) => format!("Đã gửi thư \u{201c}{subject}\u{201d}."),
                        None => TOAST_QUEUED_SENT.to_owned(),
                    };
                    notices.push(OutboxNotice::SentDelayed { text });
                }
            }
        }
        notices
    }

    /// Drops tracked items belonging to a removed account.
    pub fn clear_account(&mut self, account: AccountId) {
        self.items.retain(|_, entry| entry.account != account);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vietmail_core_types::Protocol;

    fn ts(ms: i64) -> UtcTimestamp {
        UtcTimestamp::from_millis(ms)
    }

    #[test]
    fn uncertain_send_prompt_handles_open_sent_resend_discard_and_never_auto_resends() {
        let mut prompt = UncertainSendState::default();
        let account = AccountId::new();
        let item = OutboxItemId::new();

        prompt.note_needs_review(account, item, Some("Báo cáo quý IV".into()));
        assert_eq!(prompt.items().len(), 1);
        assert_eq!(prompt.items()[0].subject.as_deref(), Some("Báo cáo quý IV"));
        assert!(!prompt.is_resolving(account, item));

        // Duplicate notification is idempotent.
        prompt.note_needs_review(account, item, None);
        assert_eq!(prompt.items().len(), 1);
        assert_eq!(prompt.items()[0].subject.as_deref(), Some("Báo cáo quý IV"));

        // "Mở Đã gửi" navigates to Sent without dismissing or locking the prompt.
        let open = prompt.apply_action(UncertainAction::OpenSent { account, item });
        assert_eq!(open, Some(UncertainEffect::OpenSent { account }));
        assert_eq!(prompt.items().len(), 1);
        assert!(!prompt.is_resolving(account, item));

        // "Gửi lại" emits SendAgain once and blocks duplicate clicks while in flight.
        let resend = prompt.apply_action(UncertainAction::Resend { account, item });
        assert_eq!(
            resend,
            Some(UncertainEffect::Resolve { account, item, resolution: ReviewResolution::SendAgain })
        );
        assert!(prompt.is_resolving(account, item));
        assert_eq!(prompt.apply_action(UncertainAction::Resend { account, item }), None);
        assert_eq!(prompt.apply_action(UncertainAction::Discard { account, item }), None);

        // If resolution fails, the prompt unlocks so the user can choose again (e.g. "Bỏ thư").
        prompt.resolve_failed(account, item);
        assert!(!prompt.is_resolving(account, item));
        let discard = prompt.apply_action(UncertainAction::Discard { account, item });
        assert_eq!(
            discard,
            Some(UncertainEffect::Resolve { account, item, resolution: ReviewResolution::Discard })
        );

        // Once the engine removes or moves the item out of UncertainNeedsReview, the prompt clears.
        prompt.on_state_changed(account, item, None, None);
        assert!(prompt.is_empty());
    }

    #[test]
    fn uncertain_send_prompt_reconciles_with_outbox_snapshot_and_account_removal() {
        let mut prompt = UncertainSendState::default();
        let a1 = AccountId::new();
        let a2 = AccountId::new();
        let i1 = OutboxItemId::new();
        let i2 = OutboxItemId::new();
        let d1 = DraftId::new();

        prompt.note_needs_review(a1, i1, None);
        prompt.note_needs_review(a2, i2, Some("Thư khác".into()));

        let outbox = vec![OutboxItem {
            id: i1,
            draft: d1,
            mime: vietmail_ports::BlobRef::Inline { bytes: Vec::new() },
            envelope_from: vietmail_core_types::EmailAddress::new("an@vietsoft.vn"),
            recipients: vec![vietmail_core_types::EmailAddress::new("binh@vietsoft.vn")],
            state: OutboxState::UncertainNeedsReview { started_at: ts(100) },
            scheduled_locally: false,
            created_at: ts(90),
            hold_until: None,
            identity_id: None,
        }];
        let subjects = HashMap::from([(d1, "Hợp đồng".to_owned())]);
        prompt.sync_outbox(a1, &outbox, &subjects);
        assert_eq!(prompt.items().len(), 2, "other account untouched");
        assert_eq!(prompt.items()[0].subject.as_deref(), Some("Hợp đồng"));

        // Removing a2 clears only a2; syncing empty outbox for a1 clears a1.
        prompt.clear_account(a2);
        assert_eq!(prompt.items().len(), 1);
        prompt.sync_outbox(a1, &[], &subjects);
        assert!(prompt.is_empty());
    }

    #[test]
    fn normal_send_clears_undo_on_dispatch_and_does_not_double_toast() {
        let mut tracker = OutboxTracker::default();
        let account = AccountId::new();
        let item = OutboxItemId::new();
        tracker.note_queued(account, item, OutboxState::Pending { send_at: ts(5_000) }, Some("Xin chào".into()));

        let dispatching = tracker.on_state_changed(account, item, Some(&OutboxState::Dispatching { started_at: ts(5_000) }));
        assert_eq!(dispatching, vec![OutboxNotice::ClearUndo { account, item }]);

        let delivered = tracker.on_state_changed(account, item, None);
        assert_eq!(delivered, vec![OutboxNotice::ClearUndo { account, item }]);
    }

    #[test]
    fn offline_and_transient_failures_stay_quiet_then_toast_when_sent() {
        let mut tracker = OutboxTracker::default();
        let account = AccountId::new();
        let item = OutboxItemId::new();
        tracker.note_queued(account, item, OutboxState::Pending { send_at: ts(5_000) }, Some("Báo cáo".into()));

        // Dispatch fails with NetworkUnavailable and engine backs off to Pending: no error toast.
        let _ = tracker.on_state_changed(account, item, Some(&OutboxState::Dispatching { started_at: ts(5_000) }));
        let backoff = tracker.on_state_changed(account, item, Some(&OutboxState::Pending { send_at: ts(65_000) }));
        assert!(backoff.is_empty(), "transient backoff stays quiet: {backoff:?}");

        // Even after exhausting retries into FailedRetryable(NetworkUnavailable), stay quiet.
        let failed = tracker.on_state_changed(
            account,
            item,
            Some(&OutboxState::FailedRetryable { reason: ErrorCode::NetworkUnavailable, attempts: 5 }),
        );
        assert_eq!(failed, vec![OutboxNotice::ClearUndo { account, item }], "no error toast for offline");

        // Network returns, item dispatches and delivers -> toast confirms it went out.
        let _ = tracker.on_state_changed(account, item, Some(&OutboxState::Pending { send_at: ts(100_000) }));
        let _ = tracker.on_state_changed(account, item, Some(&OutboxState::Dispatching { started_at: ts(100_000) }));
        let delivered = tracker.on_state_changed(account, item, None);
        assert_eq!(
            delivered,
            vec![
                OutboxNotice::ClearUndo { account, item },
                OutboxNotice::SentDelayed { text: "Đã gửi thư \u{201c}Báo cáo\u{201d}.".into() },
            ]
        );
    }

    #[test]
    fn actionable_send_failures_surface_plain_vietnamese_without_raw_codes() {
        let mut tracker = OutboxTracker::default();
        let account = AccountId::new();
        for err in [
            ErrorCode::ServerRejected { protocol: Protocol::Smtp },
            ErrorCode::AuthRequired { account },
            ErrorCode::SmtpAuthDisabledByTenant,
        ] {
            let item = OutboxItemId::new();
            let notices = tracker.on_state_changed(
                account,
                item,
                Some(&OutboxState::FailedRetryable { reason: err.clone(), attempts: 1 }),
            );
            let error_notice = notices.iter().find_map(|n| match n {
                OutboxNotice::ActionableError { text, error } => Some((text, error)),
                _ => None,
            });
            let (text, code) = error_notice.expect("actionable error toast");
            assert_eq!(code, &err);
            assert!(!text.contains('{') && !text.contains('_'), "no raw error code in toast: {text}");
        }
    }

    #[test]
    fn user_undo_or_discard_never_shows_delayed_sent_toast() {
        let mut tracker = OutboxTracker::default();
        let account = AccountId::new();
        let item = OutboxItemId::new();
        tracker.note_queued(account, item, OutboxState::Pending { send_at: ts(5_000) }, Some("Nháp".into()));
        let _ = tracker.on_state_changed(account, item, Some(&OutboxState::Dispatching { started_at: ts(5_000) }));
        let _ = tracker.on_state_changed(account, item, Some(&OutboxState::Pending { send_at: ts(65_000) }));

        tracker.note_user_removed(item);
        let removed = tracker.on_state_changed(account, item, None);
        assert_eq!(removed, vec![OutboxNotice::ClearUndo { account, item }]);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn an_undo_delay_of_5_or_30_seconds_is_kept_and_read_back_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let cell = AtomicU32::new(UNDO_SEND_SECONDS);
        for secs in [5, 30] {
            store_undo_delay(&cell, dir.path(), secs).unwrap();
            assert_eq!(cell.load(Ordering::Relaxed), secs, "in force for the next send");
            assert_eq!(SendPrefs::load(dir.path()).undo_send_delay, secs, "read back at the next start");
        }
        for bad in [0, 4, 31, 600] {
            assert!(store_undo_delay(&cell, dir.path(), bad).is_err(), "{bad}");
            assert_eq!(cell.load(Ordering::Relaxed), 30, "a refused value changes nothing");
        }
        assert_eq!(SendPrefs::load(dir.path()).undo_send_delay, 30);
        assert!(UNDO_SEND_CHOICES.iter().all(|s| (SendPrefs::UNDO_MIN..=SendPrefs::UNDO_MAX).contains(s)));
        assert_eq!((UNDO_SEND_CHOICES[0], UNDO_SEND_CHOICES[4]), (5, 30));
    }
}
