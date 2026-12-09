//! Two-way synchronisation (email-messaging › Two-Way Sync; folders-labels-rules › folders).
//!
//! One pass per account: refresh the mailbox tree, pull every scope's changes (re-applying
//! still-queued local operations on top), then push `pending-ops`. Pulling first is what lets
//! a draft edited on two devices be detected instead of silently overwritten.

use std::collections::{BTreeSet, HashMap, HashSet};

use vietmail_core_types::{
    AccountId, AccountRecord, ErrorCode, MailboxId, MailboxRole, MessageId, ProviderKind, ServerMailboxRef,
    ServerMessageRef, UtcTimestamp,
};
use vietmail_model::{ClientMessage, Rule, run_client_rules};
use vietmail_ports::{
    ChangeSet, ChangesOutcome, ChangesRequest, MailBackend, MailboxRecord, MessageRecord, PendingOp, PendingOpKind,
    RemoteMailbox, StoreMutation, SyncScope,
};

use crate::api::{Conflict, DomainEvent, SyncReport};
use crate::core::{Core, put_setting};
use crate::messages::{apply_local, attach_body, enqueue, op_message, rebase, record_from_remote};

/// Setting key: the client-rules high-water mark (newest `Inbox` arrival already considered).
pub(crate) const RULES_HIGH_WATER: &str = "rules/high_water";
/// Setting key: the account's rules.
pub(crate) const RULES: &str = "rules";
/// A scope asking for more than this many resyncs in one pass is left for the next pass.
const MAX_RESYNCS: u32 = 2;
const DAY_MS: i64 = 86_400_000;

/// Per-pass bookkeeping of one scope.
#[derive(Default)]
struct ScopePass {
    /// A full listing (first sync or resync): local messages it does not mention are gone.
    full: bool,
    seen: HashSet<MessageId>,
    report: SyncReport,
    arrived: Vec<MessageId>,
    conflicts: Vec<Conflict>,
}

impl Core {
    /// One full sync pass. Errors of this account never affect another account.
    pub(crate) async fn sync_account(&self, account: AccountId) -> Result<SyncReport, ErrorCode> {
        // Local work, done even when the server is out of reach.
        let _ = self.wake_snoozed(account);
        let result = async {
            let backend = self.backend(account)?;
            let lock = self.sync_lock(account)?;
            let _one_at_a_time = lock.lock().await;
            let report = self.sync_pass(account, backend.as_ref()).await?;
            // A failed audit never fails the sync; it is tried again next time.
            let _ = self.audit_server_forwarding(account, backend.as_ref()).await;
            Ok(report)
        }
        .await;
        match &result {
            Ok(report) => self.emit(DomainEvent::SyncCompleted { account, report: *report }),
            Err(error) => {
                self.on_server_error(account, error);
                self.emit(DomainEvent::SyncFailed { account, error: error.clone() });
            }
        }
        result
    }

    async fn sync_pass(&self, account: AccountId, backend: &dyn MailBackend) -> Result<SyncReport, ErrorCode> {
        let rec = self.record(account)?;
        if self.sync_mailboxes(account, backend).await? {
            self.emit(DomainEvent::MailboxesChanged { account });
        }
        let mut report = SyncReport::default();
        for scope in self.scopes(&rec)? {
            let pass = self.pull_scope(&rec, backend, scope).await?;
            report.new_messages += pass.report.new_messages;
            report.updated_messages += pass.report.updated_messages;
            report.removed_messages += pass.report.removed_messages;
            for message in pass.arrived {
                self.emit(DomainEvent::MessageArrived { account, message });
            }
            for conflict in pass.conflicts {
                self.emit(DomainEvent::ConflictDetected { account, conflict });
            }
        }
        let (pushed, _needs_resync) = self.flush_ops(account, backend).await?;
        report.ops_pushed = pushed;
        report.ops_pending = u32::try_from(self.blocking(|| self.store.pending_ops(account))?.len()).unwrap_or(u32::MAX);
        self.after_sync_housekeeping(account)?;
        Ok(report)
    }

    /// JMAP syncs the whole account at once; IMAP one mailbox at a time.
    fn scopes(&self, rec: &AccountRecord) -> Result<Vec<SyncScope>, ErrorCode> {
        if rec.provider == ProviderKind::Stalwart || rec.shared.is_some() {
            return Ok(vec![SyncScope::Account]);
        }
        Ok(self.mailboxes(rec.id)?.into_iter().filter(|m| m.server.is_some()).map(|m| SyncScope::Mailbox { id: m.id }).collect())
    }

    /// Mirrors the server's mailbox tree; returns whether anything changed.
    pub(crate) async fn sync_mailboxes(&self, account: AccountId, backend: &dyn MailBackend) -> Result<bool, ErrorCode> {
        let remote = backend.list_mailboxes().await?;
        let local = self.mailboxes(account)?;
        let mut by_ref: HashMap<ServerMailboxRef, MailboxId> =
            local.iter().filter_map(|m| m.server.clone().map(|s| (s, m.id))).collect();
        let mut txn = Vec::new();

        // Parents before children (the store refuses an unknown parent).
        let mut todo: Vec<&RemoteMailbox> = remote.iter().collect();
        while !todo.is_empty() {
            let before = todo.len();
            let mut rest = Vec::new();
            for rm in todo {
                let parent = match &rm.parent {
                    None => None,
                    Some(p) => match by_ref.get(p) {
                        Some(id) => Some(*id),
                        None if remote.iter().any(|o| &o.server == p) => {
                            rest.push(rm);
                            continue;
                        }
                        None => None,
                    },
                };
                let id = by_ref.get(&rm.server).copied().unwrap_or_default();
                by_ref.insert(rm.server.clone(), id);
                let rights = (rm.rights != vietmail_ports::MailboxRights::OWNER).then_some(rm.rights);
                // A role the server does not know (e.g. a Templates folder we created) is kept.
                let old = local.iter().find(|m| m.id == id);
                let role = rm.role.or_else(|| old.and_then(|m| m.role));
                let record = MailboxRecord { id, name: rm.name.clone(), parent, role, server: Some(rm.server.clone()), rights };
                if old != Some(&record) {
                    txn.push(StoreMutation::UpsertMailbox { mailbox: record });
                }
            }
            if rest.len() == before {
                // A parent cycle on the server: attach the rest at the top level.
                for rm in rest {
                    let id = by_ref.get(&rm.server).copied().unwrap_or_default();
                    by_ref.insert(rm.server.clone(), id);
                    let rights = (rm.rights != vietmail_ports::MailboxRights::OWNER).then_some(rm.rights);
                    let record =
                        MailboxRecord { id, name: rm.name.clone(), parent: None, role: rm.role, server: Some(rm.server.clone()), rights };
                    txn.push(StoreMutation::UpsertMailbox { mailbox: record });
                }
                break;
            }
            todo = rest;
        }

        // Mailboxes gone from the server, deepest first.
        let live: HashSet<&ServerMailboxRef> = remote.iter().map(|m| &m.server).collect();
        let mut gone: Vec<&MailboxRecord> =
            local.iter().filter(|m| m.server.as_ref().is_some_and(|s| !live.contains(s))).collect();
        let depth = |m: &MailboxRecord| {
            let mut d = 0usize;
            let mut cur = m.parent;
            while let Some(p) = cur {
                d += 1;
                cur = local.iter().find(|x| x.id == p).and_then(|x| x.parent);
                if d > local.len() {
                    break;
                }
            }
            d
        };
        gone.sort_by_key(|m| std::cmp::Reverse(depth(m)));
        txn.extend(gone.into_iter().map(|m| StoreMutation::RemoveMailbox { id: m.id }));

        let changed = !txn.is_empty();
        self.commit(account, txn)?;
        Ok(changed)
    }

    async fn pull_scope(&self, rec: &AccountRecord, backend: &dyn MailBackend, scope: SyncScope) -> Result<ScopePass, ErrorCode> {
        let account = rec.id;
        let window_start =
            self.now().saturating_add_millis(-i64::from(rec.sync_window_days).saturating_mul(DAY_MS));
        let mut pass = ScopePass {
            full: self.blocking(|| self.store.sync_cursor(account, &scope))?.is_none(),
            ..ScopePass::default()
        };
        let mut resyncs = 0;
        loop {
            let since = self.blocking(|| self.store.sync_cursor(account, &scope))?;
            let request = ChangesRequest { scope: scope.clone(), since, window_start: Some(window_start) };
            match backend.fetch_changes(&request).await? {
                ChangesOutcome::ResyncRequired => {
                    resyncs += 1;
                    if resyncs > MAX_RESYNCS {
                        let protocol = match scope {
                            SyncScope::Account => vietmail_core_types::Protocol::Jmap,
                            SyncScope::Mailbox { .. } => vietmail_core_types::Protocol::Imap,
                        };
                        return Err(ErrorCode::ProtocolViolation { protocol });
                    }
                    // Drop the scope's sync state; messages are re-matched, never duplicated.
                    let mut txn = vec![StoreMutation::ClearSyncCursor { scope: scope.clone() }];
                    if let SyncScope::Mailbox { id } = scope {
                        txn.push(StoreMutation::ClearImapMapping { mailbox: id });
                    }
                    self.commit(account, txn)?;
                    pass.full = true;
                    pass.seen.clear();
                }
                ChangesOutcome::Changes { changes } => {
                    self.apply_changes(rec, backend, &scope, &changes, window_start, &mut pass).await?;
                    if !changes.has_more {
                        if pass.full {
                            self.prune_unseen(account, &scope, window_start, &mut pass)?;
                        }
                        return Ok(pass);
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_lines)]
    async fn apply_changes(
        &self,
        rec: &AccountRecord,
        backend: &dyn MailBackend,
        scope: &SyncScope,
        changes: &ChangeSet,
        window_start: UtcTimestamp,
        pass: &mut ScopePass,
    ) -> Result<(), ErrorCode> {
        let account = rec.id;
        let mailboxes = self.mailboxes(account)?;
        let by_ref: HashMap<&ServerMailboxRef, MailboxId> =
            mailboxes.iter().filter_map(|m| m.server.as_ref().map(|s| (s, m.id))).collect();
        let inbox = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Inbox)).map(|m| m.id);
        let pending = self.blocking(|| self.store.pending_ops(account))?;
        let rules: Vec<Rule> = if rec.capabilities.sieve { Vec::new() } else { self.setting(account, RULES)?.unwrap_or_default() };
        let high_water: Option<UtcTimestamp> = self.setting(account, RULES_HIGH_WATER)?;
        let mut newest_inbox = high_water;
        let mut txn: Vec<StoreMutation> = Vec::new();
        // Records already written in this transaction (Gmail lists one message per label).
        let mut staged: HashMap<MessageId, MessageRecord> = HashMap::new();
        let mut staged_refs: HashMap<ServerMessageRef, MessageId> = HashMap::new();

        for remote in &changes.upserted {
            let scope_box = match scope {
                SyncScope::Mailbox { id } => Some(*id),
                SyncScope::Account => None,
            };
            let mut boxes: BTreeSet<MailboxId> = match (&remote.server, scope_box) {
                (ServerMessageRef::Imap { .. }, Some(id)) => BTreeSet::from([id]),
                _ => remote.mailboxes.iter().filter_map(|r| by_ref.get(r).copied()).collect(),
            };
            if boxes.is_empty()
                && let Some(id) = scope_box
            {
                boxes.insert(id);
            }
            let known = match staged_refs.get(&remote.server) {
                Some(id) => Some(*id),
                None => self.blocking(|| self.store.resolve_server_ref(account, &remote.server))?,
            };
            let existing_id = match known {
                Some(id) => Some(id),
                None => self.adoptable(account, remote, &boxes)?,
            };
            let existing = match existing_id {
                Some(id) => match staged.get(&id) {
                    Some(r) => Some(r.clone()),
                    None => self.blocking(|| self.store.message(account, id))?,
                },
                None => None,
            };
            let is_new = existing.is_none();
            let mut record = match existing {
                Some(mut r) => {
                    r.keywords = remote.keywords.iter().cloned().collect();
                    r.mailboxes = boxes;
                    r.server_thread_id.clone_from(&remote.server_thread_id);
                    r.received_at = remote.received_at;
                    r
                }
                None => {
                    let mut r = record_from_remote(remote, boxes);
                    if remote.received_at >= window_start {
                        // Within the sync window: the full message is kept offline.
                        match backend.fetch_raw(&remote.server).await {
                            Ok(raw) => attach_body(self, account, &mut r, &raw)?,
                            Err(e) if crate::core::is_auth(&e) => return Err(e),
                            // Left for on-demand download.
                            Err(_) => {}
                        }
                    }
                    r
                }
            };
            rebase(&mut record, &pending);
            pass.seen.insert(record.id);

            // Client-side rules on new Inbox mail past the high-water mark.
            let mut rule_ops = Vec::new();
            if is_new
                && let Some(inbox) = inbox
                && record.mailboxes.contains(&inbox)
            {
                if let Some(hw) = high_water
                    && !rules.is_empty()
                {
                    let msg = ClientMessage {
                        id: record.id,
                        received_at: record.received_at,
                        from: &record.from,
                        to: &record.to,
                        cc: &record.cc,
                        subject: &record.subject,
                    };
                    rule_ops = run_client_rules(&rules, &msg, inbox, hw, self.clock.as_ref()).ops;
                }
                newest_inbox = Some(newest_inbox.map_or(record.received_at, |h| h.max(record.received_at)));
            }
            for kind in &rule_ops {
                apply_local(&mut record, kind);
            }

            if is_new {
                pass.report.new_messages += 1;
                pass.arrived.push(record.id);
            } else {
                pass.report.updated_messages += 1;
            }
            txn.push(StoreMutation::UpsertMessage { message: record.clone() });
            if known.is_none() {
                txn.push(StoreMutation::MapServerId { message: record.id, server: remote.server.clone() });
                staged_refs.insert(remote.server.clone(), record.id);
            }
            txn.extend(rule_ops.into_iter().map(|k| enqueue(self, k)));
            staged.insert(record.id, record);
        }

        for gone in &changes.destroyed {
            if let Some(id) = self.blocking(|| self.store.resolve_server_ref(account, gone))? {
                self.remove_or_conflict(account, id, gone, &pending, &mut txn, pass)?;
            }
        }

        // IMAP without QRESYNC: whatever is mapped in this mailbox but no longer listed is gone.
        if let (Some(present), SyncScope::Mailbox { id: scope_id }) = (&changes.present, scope) {
            let present: HashSet<&ServerMessageRef> = present.iter().collect();
            // A local move/label change the server has not seen yet (it is still queued) is
            // not a disappearance. Draft edits go through the conflict check below instead.
            let changing: HashSet<MessageId> = pending
                .iter()
                .filter(|op| !matches!(op.kind, PendingOpKind::UpsertDraft { .. }))
                .map(|op| op_message(&op.kind))
                .collect();
            for msg in self.messages_in(account, *scope_id)? {
                if changing.contains(&msg.id) {
                    continue;
                }
                let refs = self.blocking(|| self.store.server_refs(account, msg.id))?;
                let in_scope: Vec<&ServerMessageRef> = refs
                    .iter()
                    .filter(|r| match r {
                        ServerMessageRef::Imap { mailbox, .. } => mailbox == scope_id,
                        ServerMessageRef::Gmail { .. } => true,
                        ServerMessageRef::Jmap { .. } => false,
                    })
                    .collect();
                if in_scope.is_empty() || in_scope.iter().any(|r| present.contains(r)) {
                    continue;
                }
                let gmail_elsewhere =
                    in_scope.iter().any(|r| matches!(r, ServerMessageRef::Gmail { .. })) && msg.mailboxes.len() > 1;
                if gmail_elsewhere {
                    // Gmail: the label was removed, the message lives on under its other labels.
                    let mut m = staged.remove(&msg.id).unwrap_or(msg);
                    m.mailboxes.remove(scope_id);
                    txn.push(StoreMutation::UpsertMessage { message: m });
                } else if let Some(r) = in_scope.first() {
                    self.remove_or_conflict(account, msg.id, r, &pending, &mut txn, pass)?;
                }
            }
        }

        txn.push(StoreMutation::SetSyncCursor { scope: scope.clone(), cursor: changes.cursor.clone() });
        // First sync: everything already there is "old" for the rules.
        let newest_inbox = newest_inbox.or_else(|| high_water.is_none().then(|| self.now()));
        if newest_inbox != high_water
            && let Some(hw) = newest_inbox
        {
            txn.push(put_setting(RULES_HIGH_WATER.into(), &hw, Vec::new())?);
        }
        self.commit(account, txn)?;
        Ok(())
    }

    /// A message the server no longer has: removed locally, unless it is a draft with an edit
    /// still queued here, which becomes a separate conflict copy (the server's newer version
    /// arrives on its own).
    fn remove_or_conflict(
        &self,
        account: AccountId,
        id: MessageId,
        gone: &ServerMessageRef,
        pending: &[PendingOp],
        txn: &mut Vec<StoreMutation>,
        pass: &mut ScopePass,
    ) -> Result<(), ErrorCode> {
        let mine: Vec<&PendingOp> = pending.iter().filter(|op| op_message(&op.kind) == id).collect();
        let edited_draft = mine.iter().any(|op| matches!(op.kind, PendingOpKind::UpsertDraft { .. }));
        if edited_draft && let Some(mut draft) = self.draft_for_message(account, id)? {
            txn.push(StoreMutation::UnmapServerId { server: gone.clone() });
            draft.conflict_copy = true;
            txn.push(self.draft_setting(&draft)?);
            pass.conflicts.push(Conflict::Draft { draft: draft.id });
            pass.seen.insert(id);
            return Ok(());
        }
        txn.push(StoreMutation::RemoveMessage { id });
        txn.extend(mine.into_iter().map(|op| StoreMutation::CompleteOp { id: op.id }));
        pass.report.removed_messages += 1;
        Ok(())
    }

    /// A local message the server lists under a new reference (IMAP `UIDVALIDITY` reset, a
    /// draft uploaded without UIDPLUS): matched by `Message-ID` among unmapped messages of the
    /// same mailboxes, so nothing is duplicated.
    fn adoptable(
        &self,
        account: AccountId,
        remote: &vietmail_ports::RemoteMessage,
        boxes: &BTreeSet<MailboxId>,
    ) -> Result<Option<MessageId>, ErrorCode> {
        let Some(headers) = &remote.headers else { return Ok(None) };
        let Ok(parsed) = vietmail_mime_codec::parse(headers, &vietmail_mime_codec::ParseLimits::default()) else {
            return Ok(None);
        };
        let Some(mid) = parsed.message_id else { return Ok(None) };
        for mb in boxes {
            for m in self.messages_in(account, *mb)? {
                if m.rfc_message_id.as_deref() == Some(mid.as_str()) {
                    let refs = self.blocking(|| self.store.server_refs(account, m.id))?;
                    let mapped_here = refs.iter().any(|r| match (r, &remote.server) {
                        (ServerMessageRef::Imap { mailbox, .. }, ServerMessageRef::Imap { mailbox: other, .. }) => mailbox == other,
                        (ServerMessageRef::Imap { .. }, _) => false,
                        _ => true,
                    });
                    if !mapped_here {
                        return Ok(Some(m.id));
                    }
                }
            }
        }
        Ok(None)
    }

    /// After a full listing: local messages of the scope (inside the window) that the server
    /// did not list are gone — except local-only ones still waiting to be uploaded.
    fn prune_unseen(
        &self,
        account: AccountId,
        scope: &SyncScope,
        window_start: UtcTimestamp,
        pass: &mut ScopePass,
    ) -> Result<(), ErrorCode> {
        let pending = self.blocking(|| self.store.pending_ops(account))?;
        let queued: HashSet<MessageId> = pending.iter().map(|op| op_message(&op.kind)).collect();
        let candidates = match scope {
            SyncScope::Account => self.all_messages(account)?,
            SyncScope::Mailbox { id } => self.messages_in(account, *id)?,
        };
        let mut txn = Vec::new();
        for msg in candidates {
            if pass.seen.contains(&msg.id) || queued.contains(&msg.id) || msg.received_at < window_start {
                continue;
            }
            match scope {
                SyncScope::Mailbox { id } if msg.mailboxes.len() > 1 => {
                    let mut m = msg;
                    m.mailboxes.remove(id);
                    txn.push(StoreMutation::UpsertMessage { message: m });
                }
                _ => {
                    txn.push(StoreMutation::RemoveMessage { id: msg.id });
                    pass.report.removed_messages += 1;
                }
            }
        }
        self.commit(account, txn)
    }
}
