//! The outbox worker (compose-automation › Outbox State Machine; Server-Side Scheduled Send).
//!
//! `Pending` is written before anything is sent, `Dispatching` is made durable before the
//! first byte leaves, and only an explicit user decision ever moves an item out of
//! `UncertainNeedsReview`: at most once, and never lost.

use serde::{Deserialize, Serialize};
use vietmail_core_types::{
    AccountId, DraftId, EntityKind, ErrorCode, InputField, Keyword, OutboxItemId, OutboxRemoval, OutboxState,
    UtcTimestamp,
};
use vietmail_ports::{NotificationKind, OutboxItem, PendingOpKind, StoreMutation, SubmitPhase, SubmitRequest};

use crate::api::{CommandResult, Draft, DomainEvent, OriginAction, ReviewResolution, SendSchedule};
use crate::core::{Core, is_auth, is_transient, put_setting};
use crate::messages::enqueue;

const UNDO_MIN_SECS: u32 = 5;
const UNDO_MAX_SECS: u32 = 30;
const SCHEDULED_PREFIX: &str = "scheduled/";
const ATTEMPTS_PREFIX: &str = "send_attempts/";
/// First automatic retry delay; doubled each attempt.
const RETRY_BASE_MS: i64 = 30_000;
/// A send VietMail held that leaves this long after its time was caught up after VietMail was
/// closed: the user is told it went late.
const LATE_NOTICE_MS: i64 = 2 * 60_000;

/// A submission the server holds until its release time (cancellable until then).
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ServerSchedule {
    item: OutboxItemId,
    draft: DraftId,
    submission_id: Option<String>,
    release_at: UtcTimestamp,
}

fn scheduled_key(item: OutboxItemId) -> String {
    format!("{SCHEDULED_PREFIX}{item}")
}

fn attempts_key(item: OutboxItemId) -> String {
    format!("{ATTEMPTS_PREFIX}{item}")
}

impl Core {
    fn outbox_item(&self, account: AccountId, item: OutboxItemId) -> Result<OutboxItem, ErrorCode> {
        self.blocking(|| self.store.outbox(account))?
            .into_iter()
            .find(|i| i.id == item)
            .ok_or(ErrorCode::NotFound { entity: EntityKind::OutboxItem })
    }

    fn emit_state(&self, account: AccountId, item: OutboxItemId, state: Option<OutboxState>) {
        self.emit(DomainEvent::OutboxStateChanged { account, item, state });
    }

    pub(crate) fn cmd_send(
        &self,
        account: AccountId,
        draft_id: DraftId,
        schedule: SendSchedule,
        acknowledge_no_attachment: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let mut draft = self.draft(account, draft_id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "outbox".into() });
        }
        let c = &draft.content;
        let recipients: Vec<_> = c.to.iter().chain(&c.cc).chain(&c.bcc).cloned().collect();
        if recipients.is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Draft });
        }
        let attached = !c.attachments.is_empty() || !c.cloud_links.is_empty() || draft.forwarded_message.is_some();
        if !attached
            && !acknowledge_no_attachment
            && let Some(matched_phrase) = vietmail_model::attachment_mention(&c.subject, &c.text)
        {
            return Err(ErrorCode::PossibleMissingAttachment { matched_phrase });
        }
        if rec.shared.as_ref().is_some_and(|s| s.read_only) {
            let drafts = self.mailbox_by_role(account, vietmail_core_types::MailboxRole::Drafts)?;
            return Err(ErrorCode::PermissionDenied { mailbox: drafts.id });
        }
        let now = self.now();
        let (send_at, hold_until, scheduled_locally) = match schedule {
            SendSchedule::Now => (now, None, false),
            SendSchedule::UndoWindow { seconds } => {
                if !(UNDO_MIN_SECS..=UNDO_MAX_SECS).contains(&seconds) {
                    return Err(ErrorCode::InvalidInput { field: InputField::Schedule });
                }
                (now.saturating_add_millis(i64::from(seconds) * 1000), None, false)
            }
            SendSchedule::At { send_at } => {
                if send_at <= now {
                    return Err(ErrorCode::InvalidInput { field: InputField::Schedule });
                }
                let delay = u64::try_from(send_at.as_unix_seconds().saturating_sub(now.as_unix_seconds())).unwrap_or(u64::MAX);
                // The server holds it when it can (survives this client being off); else we do.
                match rec.capabilities.delayed_send {
                    Some(cap) if delay <= cap.max_seconds => (now, Some(send_at), false),
                    _ => (send_at, None, true),
                }
            }
        };
        let raw = self.secure_outgoing(&draft, self.build_outgoing(&draft)?)?;
        let mime = self.put_blob(account, &raw)?;
        let item = OutboxItem {
            id: OutboxItemId::new(),
            draft: draft.id,
            mime,
            envelope_from: draft.from.clone(),
            recipients,
            state: OutboxState::Pending { send_at },
            scheduled_locally,
            created_at: now,
            hold_until,
            identity_id: draft.identity_id.clone(),
        };
        draft.outbox = Some(item.id);
        self.commit(account, vec![StoreMutation::PutOutbox { item: item.clone() }, self.draft_setting(&draft)?])?;
        self.emit_state(account, item.id, Some(item.state.clone()));
        Ok(CommandResult::Outbox { item: Box::new(item) })
    }

    /// Back to Draft before anything was transmitted (undo send, local schedule cancelled).
    pub(crate) fn cmd_undo_send(&self, account: AccountId, item_id: OutboxItemId) -> Result<CommandResult, ErrorCode> {
        let item = self.outbox_item(account, item_id)?;
        item.state.check_removal(OutboxRemoval::Withdrawn)?;
        let mut txn = vec![
            StoreMutation::RemoveOutbox { id: item_id, reason: OutboxRemoval::Withdrawn },
            StoreMutation::RemoveSetting { key: attempts_key(item_id) },
        ];
        if let Ok(mut draft) = self.draft(account, item.draft) {
            draft.outbox = None;
            txn.push(self.draft_setting(&draft)?);
        }
        self.commit(account, txn)?;
        self.emit_state(account, item_id, None);
        Ok(CommandResult::Done)
    }

    /// Cancels a scheduled send: on the server when it holds it, else locally.
    pub(crate) async fn cmd_cancel_scheduled(&self, account: AccountId, item_id: OutboxItemId) -> Result<CommandResult, ErrorCode> {
        let Some(sched) = self.setting::<ServerSchedule>(account, &scheduled_key(item_id))? else {
            return self.cmd_undo_send(account, item_id);
        };
        if sched.release_at <= self.now() {
            return Err(ErrorCode::InvalidTransition { from: "sent".into(), to: "draft".into() });
        }
        let id = sched.submission_id.as_deref().ok_or(ErrorCode::CapabilityMissing {
            capability: vietmail_core_types::RequiredCapability::CancelSubmission,
        })?;
        let backend = self.backend(account)?;
        backend.cancel_submission(id).await.inspect_err(|e| self.on_server_error(account, e))?;
        let mut txn = vec![StoreMutation::RemoveSetting { key: scheduled_key(item_id) }];
        if let Ok(mut draft) = self.draft(account, sched.draft) {
            draft.outbox = None;
            txn.push(self.draft_setting(&draft)?);
        }
        self.commit(account, txn)?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_retry_send(&self, account: AccountId, item_id: OutboxItemId) -> Result<CommandResult, ErrorCode> {
        let item = self.outbox_item(account, item_id)?;
        let state = OutboxState::Pending { send_at: self.now() };
        item.state.check_transition(&state)?;
        if !matches!(item.state, OutboxState::FailedRetryable { .. }) {
            return Err(ErrorCode::InvalidTransition { from: item.state.name().into(), to: state.name().into() });
        }
        self.commit(account, vec![
            StoreMutation::SetOutboxState { id: item_id, state: state.clone() },
            StoreMutation::RemoveSetting { key: attempts_key(item_id) },
        ])?;
        self.emit_state(account, item_id, Some(state));
        self.kick(account);
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_resolve_review(
        &self,
        account: AccountId,
        item_id: OutboxItemId,
        resolution: ReviewResolution,
    ) -> Result<CommandResult, ErrorCode> {
        let item = self.outbox_item(account, item_id)?;
        if !matches!(item.state, OutboxState::UncertainNeedsReview { .. }) {
            return Err(ErrorCode::InvalidTransition { from: item.state.name().into(), to: "reviewed".into() });
        }
        match resolution {
            ReviewResolution::Delivered => {
                let mut txn = vec![StoreMutation::SetOutboxState { id: item_id, state: OutboxState::Sent { at: self.now() } }];
                txn.extend(self.delivered_txn(account, &item, None)?);
                self.commit(account, txn)?;
                self.emit_state(account, item_id, None);
            }
            ReviewResolution::SendAgain => {
                let state = OutboxState::Pending { send_at: self.now() };
                self.commit(account, vec![StoreMutation::SetOutboxState { id: item_id, state: state.clone() }])?;
                self.emit_state(account, item_id, Some(state));
                self.kick(account);
            }
            ReviewResolution::Discard => {
                let mut txn = vec![StoreMutation::RemoveOutbox { id: item_id, reason: OutboxRemoval::DiscardedAfterReview }];
                if let Ok(mut draft) = self.draft(account, item.draft) {
                    draft.outbox = None;
                    txn.push(self.draft_setting(&draft)?);
                }
                self.commit(account, txn)?;
                self.emit_state(account, item_id, None);
            }
        }
        Ok(CommandResult::Done)
    }

    /// After a restart: an item caught in `Dispatching` may or may not have reached the
    /// server, so it waits for the user (never resent, never dropped).
    pub(crate) fn recover_outbox(&self, account: AccountId) -> Result<(), ErrorCode> {
        for item in self.blocking(|| self.store.outbox(account))? {
            if let OutboxState::Dispatching { .. } = item.state {
                let state = item.state.clone().after_restart();
                self.commit(account, vec![StoreMutation::SetOutboxState { id: item.id, state: state.clone() }])?;
                self.emit_state(account, item.id, Some(state));
                self.emit(DomainEvent::OutboxNeedsReview { account, item: item.id });
                self.notify(account, NotificationKind::OutboxNeedsReview);
            }
        }
        Ok(())
    }

    /// The bookkeeping once the server has the message: flag the original, drop the draft
    /// (or keep it while the server still holds the message, so the send can be cancelled).
    fn delivered_txn(
        &self,
        account: AccountId,
        item: &OutboxItem,
        schedule: Option<ServerSchedule>,
    ) -> Result<Vec<StoreMutation>, ErrorCode> {
        let mut txn = vec![
            StoreMutation::RemoveOutbox { id: item.id, reason: OutboxRemoval::Delivered },
            StoreMutation::RemoveSetting { key: attempts_key(item.id) },
        ];
        let draft: Option<Draft> = self.draft(account, item.draft).ok();
        if let Some(origin) = draft.as_ref().and_then(|d| d.origin) {
            let flag = match origin.action {
                OriginAction::Answered => Keyword::ANSWERED,
                OriginAction::Forwarded => Keyword::FORWARDED,
            };
            if let (Ok(keyword), Ok(mut original)) = (Keyword::new(flag), self.message(origin.account, origin.message)) {
                let kind = PendingOpKind::SetKeyword { message: origin.message, keyword };
                crate::messages::apply_local(&mut original, &kind);
                let flag_txn = vec![StoreMutation::UpsertMessage { message: original }, enqueue(self, kind)];
                if origin.account == account {
                    txn.extend(flag_txn);
                } else {
                    self.commit(origin.account, flag_txn)?;
                    self.kick(origin.account);
                }
            }
        }
        match (schedule, draft) {
            (Some(s), _) => txn.push(put_setting(scheduled_key(item.id), &s, Vec::new())?),
            (None, Some(d)) => txn.extend(self.remove_draft_txn(&d)?),
            (None, None) => {}
        }
        Ok(txn)
    }

    /// Sends every due item of the account. Returns how many were attempted.
    pub(crate) async fn process_outbox(&self, account: AccountId) -> Result<u32, ErrorCode> {
        self.release_server_schedules(account)?;
        let backend = self.backend(account)?;
        let now = self.now();
        let due: Vec<OutboxItem> =
            self.blocking(|| self.store.outbox(account))?.into_iter().filter(|i| i.state.is_due(now)).collect();
        let mut attempted = 0;
        for item in due {
            attempted += 1;
            let started_at = self.now();
            // Durable before the first byte is transmitted.
            let dispatching = OutboxState::Dispatching { started_at };
            self.commit(account, vec![StoreMutation::SetOutboxState { id: item.id, state: dispatching.clone() }])?;
            self.emit_state(account, item.id, Some(dispatching));
            let raw = self.read_blob(account, &item.mime)?;
            let late = self.late_schedule(account, &item, started_at);
            let request = SubmitRequest {
                raw,
                envelope_from: item.envelope_from.clone(),
                recipients: item.recipients.clone(),
                send_at: item.hold_until,
                identity_id: item.identity_id.clone(),
            };
            match backend.submit(&request).await {
                Ok(outcome) => {
                    let schedule = match (outcome.scheduled_on_server, item.hold_until) {
                        (true, Some(release_at)) => Some(ServerSchedule {
                            item: item.id,
                            draft: item.draft,
                            submission_id: outcome.submission_id,
                            release_at,
                        }),
                        _ => None,
                    };
                    let mut txn = vec![StoreMutation::SetOutboxState { id: item.id, state: OutboxState::Sent { at: self.now() } }];
                    txn.extend(self.delivered_txn(account, &item, schedule)?);
                    self.commit(account, txn)?;
                    self.emit_state(account, item.id, None);
                    if let Some((subject, scheduled_for)) = late {
                        self.notify(account, NotificationKind::ScheduledSentLate { subject, scheduled_for });
                    }
                }
                Err(e) if e.phase == SubmitPhase::AfterTransmissionStarted => {
                    let state = OutboxState::UncertainNeedsReview { started_at };
                    self.commit(account, vec![StoreMutation::SetOutboxState { id: item.id, state: state.clone() }])?;
                    self.emit_state(account, item.id, Some(state));
                    self.emit(DomainEvent::OutboxNeedsReview { account, item: item.id });
                    self.notify(account, NotificationKind::OutboxNeedsReview);
                }
                Err(e) => {
                    let attempts = self.setting::<u32>(account, &attempts_key(item.id))?.unwrap_or(0).saturating_add(1);
                    let failed = OutboxState::FailedRetryable { reason: e.code.clone(), attempts };
                    let mut txn = vec![
                        StoreMutation::SetOutboxState { id: item.id, state: failed.clone() },
                        put_setting(attempts_key(item.id), &attempts, Vec::new())?,
                    ];
                    // Only transient failures retry on their own, a bounded number of times;
                    // e.g. `smtp_auth_disabled_by_tenant` stays put for the user.
                    let mut state = failed;
                    if is_transient(&e.code) && attempts < self.config.max_send_retries {
                        let backoff = RETRY_BASE_MS.saturating_mul(1i64 << attempts.min(10));
                        state = OutboxState::Pending { send_at: self.now().saturating_add_millis(backoff) };
                        txn.push(StoreMutation::SetOutboxState { id: item.id, state: state.clone() });
                    }
                    self.commit(account, txn)?;
                    self.emit_state(account, item.id, Some(state));
                    if is_auth(&e.code) {
                        self.auth_failed(account);
                        return Ok(attempted);
                    }
                }
            }
        }
        Ok(attempted)
    }

    /// A scheduled send VietMail held (`scheduled_locally`) whose time passed while VietMail was
    /// closed: its subject and time, for the notice once it is sent.
    fn late_schedule(
        &self,
        account: AccountId,
        item: &OutboxItem,
        started_at: UtcTimestamp,
    ) -> Option<(Option<String>, UtcTimestamp)> {
        let OutboxState::Pending { send_at } = item.state else { return None };
        if !item.scheduled_locally || started_at.as_millis().saturating_sub(send_at.as_millis()) < LATE_NOTICE_MS {
            return None;
        }
        let subject = self.draft(account, item.draft).ok().map(|d| d.content.subject);
        Some((subject, send_at))
    }

    /// Server-held sends past their release time are final: their drafts go.
    fn release_server_schedules(&self, account: AccountId) -> Result<(), ErrorCode> {
        let now = self.now();
        for s in self.settings::<ServerSchedule>(account, SCHEDULED_PREFIX)? {
            if s.release_at <= now {
                let mut txn = vec![StoreMutation::RemoveSetting { key: scheduled_key(s.item) }];
                if let Ok(d) = self.draft(account, s.draft) {
                    txn.extend(self.remove_draft_txn(&d)?);
                }
                self.commit(account, txn)?;
            }
        }
        Ok(())
    }

    /// Housekeeping run after every sync pass.
    pub(crate) fn after_sync_housekeeping(&self, account: AccountId) -> Result<(), ErrorCode> {
        self.release_server_schedules(account)?;
        self.retry_transient_outbox(account)
    }

    /// A successful sync proves the network is back: bring forward any outbox item waiting on a
    /// transient failure (backed off in `Pending` after a failed attempt, or parked in
    /// `FailedRetryable` with a transient error) so the outbox worker sends it on its next tick.
    /// Permanent errors, `UncertainNeedsReview`, active undo windows and future scheduled sends
    /// are never touched.
    fn retry_transient_outbox(&self, account: AccountId) -> Result<(), ErrorCode> {
        let now = self.now();
        for item in self.blocking(|| self.store.outbox(account))? {
            let requeue = match &item.state {
                OutboxState::FailedRetryable { reason, .. } => is_transient(reason),
                OutboxState::Pending { send_at } if *send_at > now => {
                    self.setting::<u32>(account, &attempts_key(item.id))?.unwrap_or(0) > 0
                }
                _ => false,
            };
            if requeue {
                let state = OutboxState::Pending { send_at: now };
                self.commit(
                    account,
                    vec![
                        StoreMutation::SetOutboxState { id: item.id, state: state.clone() },
                        StoreMutation::RemoveSetting { key: attempts_key(item.id) },
                    ],
                )?;
                self.emit_state(account, item.id, Some(state));
            }
        }
        Ok(())
    }
}
