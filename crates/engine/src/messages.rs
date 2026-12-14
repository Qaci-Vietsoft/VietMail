//! Message records: building them from server data, local (optimistic) effects of queued
//! operations, the message commands, and pushing `pending-ops` to the server.

use std::collections::BTreeSet;

use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, InputField, Keyword, LabelModel, MailboxId, MailboxRole, MessageId,
    PendingOpId, ServerMessageRef,
};
use vietmail_mime_codec::{ParseLimits, ParsedMessage};
use vietmail_ports::{MailboxRecord, MessageRecord, OpOutcome, PendingOp, PendingOpKind, RemoteMessage, RemoteOp, StoreMutation};

use crate::api::{CommandResult, DomainEvent};
use crate::core::{Core, is_auth, is_transient, put_setting};

/// The message a pending operation is about.
pub(crate) const fn op_message(kind: &PendingOpKind) -> MessageId {
    match kind {
        PendingOpKind::SetKeyword { message, .. }
        | PendingOpKind::UnsetKeyword { message, .. }
        | PendingOpKind::PatchMailboxes { message, .. }
        | PendingOpKind::DeleteMessage { message }
        | PendingOpKind::UpsertDraft { message, .. } => *message,
    }
}

/// The local effect of an operation, applied before the server confirms it (and re-applied on
/// top of fresh server data while the operation is still queued).
pub(crate) fn apply_local(record: &mut MessageRecord, kind: &PendingOpKind) {
    match kind {
        PendingOpKind::SetKeyword { keyword, .. } => {
            record.keywords.insert(keyword.clone());
        }
        PendingOpKind::UnsetKeyword { keyword, .. } => {
            record.keywords.remove(keyword);
        }
        PendingOpKind::PatchMailboxes { add, remove, .. } => {
            for id in remove {
                record.mailboxes.remove(id);
            }
            record.mailboxes.extend(add.iter().copied());
        }
        // Hidden from every folder until the server confirms the deletion.
        PendingOpKind::DeleteMessage { .. } => record.mailboxes.clear(),
        PendingOpKind::UpsertDraft { .. } => {}
    }
}

/// Re-applies the still-queued operations of `record` on top of server data.
pub(crate) fn rebase(record: &mut MessageRecord, pending: &[PendingOp]) {
    let id = record.id;
    for op in pending.iter().filter(|op| op_message(&op.kind) == id) {
        apply_local(record, &op.kind);
    }
}

/// A new pending operation.
pub(crate) fn enqueue(core: &Core, kind: PendingOpKind) -> StoreMutation {
    StoreMutation::EnqueueOp { op: PendingOp { id: PendingOpId::new(), created_at: core.now(), kind } }
}

/// Encrypted messages: their body is never indexed nor rendered with remote content.
fn looks_encrypted(raw_headers: &[u8]) -> bool {
    let lower = String::from_utf8_lossy(raw_headers).to_ascii_lowercase();
    ["multipart/encrypted", "application/pkcs7-mime", "application/x-pkcs7-mime"].iter().any(|t| lower.contains(t))
}

/// The header block of a raw message.
fn header_block(raw: &[u8]) -> &[u8] {
    raw.windows(4).position(|w| w == b"\r\n\r\n").and_then(|at| raw.get(..at + 4)).unwrap_or(raw)
}

/// Fills a record's envelope fields from parsed headers.
fn fill_envelope(record: &mut MessageRecord, parsed: &ParsedMessage) {
    record.subject = parsed.subject.clone().unwrap_or_default();
    record.from.clone_from(&parsed.from);
    record.to.clone_from(&parsed.to);
    record.cc.clone_from(&parsed.cc);
    record.rfc_message_id.clone_from(&parsed.message_id);
    record.in_reply_to.clone_from(&parsed.in_reply_to);
    record.references.clone_from(&parsed.references);
    record.sent_at = parsed.date;
}

/// An empty record in `mailboxes`.
pub(crate) fn local_record(mailboxes: BTreeSet<MailboxId>, received_at: vietmail_core_types::UtcTimestamp) -> MessageRecord {
    MessageRecord {
        id: MessageId::new(),
        mailboxes,
        keywords: BTreeSet::new(),
        thread: None,
        server_thread_id: None,
        received_at,
        sent_at: None,
        subject: String::new(),
        from: Vec::new(),
        to: Vec::new(),
        cc: Vec::new(),
        rfc_message_id: None,
        in_reply_to: Vec::new(),
        references: Vec::new(),
        size: 0,
        has_attachment: false,
        encrypted: false,
        bulk: false,
        body: None,
    }
}

/// A new local record for a server message (metadata only; the body comes separately).
pub(crate) fn record_from_remote(remote: &RemoteMessage, mailboxes: BTreeSet<MailboxId>) -> MessageRecord {
    let mut record = local_record(mailboxes, remote.received_at);
    record.keywords = remote.keywords.iter().cloned().collect();
    record.server_thread_id.clone_from(&remote.server_thread_id);
    record.size = remote.size;
    if let Some(headers) = &remote.headers {
        record.encrypted = looks_encrypted(headers);
        record.bulk = vietmail_mime_codec::is_bulk(headers);
        if let Ok(parsed) = vietmail_mime_codec::parse(headers, &ParseLimits::default()) {
            fill_envelope(&mut record, &parsed);
        }
    }
    record
}

/// Adds the full message to a record: envelope, attachment flag, encryption flag, body blob.
pub(crate) fn attach_body(core: &Core, account: AccountId, record: &mut MessageRecord, raw: &[u8]) -> Result<(), ErrorCode> {
    record.encrypted = looks_encrypted(header_block(raw));
    record.bulk = vietmail_mime_codec::is_bulk(raw);
    if let Ok(parsed) = vietmail_mime_codec::parse(raw, &ParseLimits::default()) {
        fill_envelope(record, &parsed);
        record.has_attachment = parsed.attachments.iter().any(|a| !a.inline);
    }
    record.size = u64::try_from(raw.len()).unwrap_or(u64::MAX);
    record.body = Some(core.put_blob(account, raw)?);
    Ok(())
}

/// The server reference used to address a message (Gmail's label-independent id first).
pub(crate) fn primary_ref(refs: &[ServerMessageRef]) -> Option<ServerMessageRef> {
    refs.iter().find(|r| matches!(r, ServerMessageRef::Gmail { .. })).or_else(|| refs.first()).cloned()
}

fn server_mailbox(all: &[MailboxRecord], id: MailboxId) -> Option<vietmail_core_types::ServerMailboxRef> {
    all.iter().find(|m| m.id == id).and_then(|m| m.server.clone())
}

impl Core {
    /// Commits a local change and queues its server counterpart, atomically.
    pub(crate) fn queue(&self, account: AccountId, record: MessageRecord, kinds: Vec<PendingOpKind>) -> Result<(), ErrorCode> {
        self.queue_with(account, record, kinds, Vec::new())
    }

    /// [`Core::queue`] with more mutations (e.g. a setting) in the same transaction.
    pub(crate) fn queue_with(
        &self,
        account: AccountId,
        mut record: MessageRecord,
        kinds: Vec<PendingOpKind>,
        extra: Vec<StoreMutation>,
    ) -> Result<(), ErrorCode> {
        let mut txn = Vec::with_capacity(kinds.len() + 1 + extra.len());
        for kind in kinds {
            apply_local(&mut record, &kind);
            txn.push(enqueue(self, kind));
        }
        txn.insert(0, StoreMutation::UpsertMessage { message: record });
        txn.extend(extra);
        self.commit(account, txn)?;
        self.kick(account);
        Ok(())
    }

    pub(crate) fn cmd_set_keyword(
        &self,
        account: AccountId,
        message: MessageId,
        keyword: Keyword,
        set: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let boxes: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &boxes, |r| r.may_set_keywords)?;
        let kind = if set {
            PendingOpKind::SetKeyword { message, keyword }
        } else {
            PendingOpKind::UnsetKeyword { message, keyword }
        };
        self.queue(account, msg, vec![kind])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_move(
        &self,
        account: AccountId,
        message: MessageId,
        from: MailboxId,
        to: MailboxId,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        if !msg.mailboxes.contains(&from) {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        self.mailbox(account, to)?;
        self.require(&rec, &[from], |r| r.may_remove_items)?;
        self.require(&rec, &[to], |r| r.may_add_items)?;
        // Delta only: other mailboxes/labels set elsewhere are never overwritten.
        let kind = PendingOpKind::PatchMailboxes { message, add: vec![to], remove: vec![from] };
        self.queue(account, msg, vec![kind])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn cmd_delete(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let boxes: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &boxes, |r| r.may_remove_items)?;
        self.queue(account, msg, vec![PendingOpKind::DeleteMessage { message }])?;
        Ok(CommandResult::Done)
    }

    /// Labels follow the account's label model (folders-labels-rules spec): a mailbox on JMAP
    /// and Gmail, an ASCII `vm-label-<slug>` keyword plus a display-name table on plain IMAP.
    pub(crate) async fn cmd_label(
        &self,
        account: AccountId,
        message: MessageId,
        label: &str,
        add: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        match rec.capabilities.label_model {
            LabelModel::ImapKeywords => {
                let keyword = vietmail_model::label_keyword(label)?;
                let boxes: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
                self.require(&rec, &boxes, |r| r.may_set_keywords)?;
                let mut names: Vec<(String, String)> = self.setting(account, LABEL_NAMES)?.unwrap_or_default();
                if add && !names.iter().any(|(k, _)| k == keyword.as_str()) {
                    names.push((keyword.as_str().to_owned(), label.to_owned()));
                    self.commit(account, vec![put_setting(LABEL_NAMES.into(), &names, Vec::new())?])?;
                }
                let kind = if add {
                    PendingOpKind::SetKeyword { message, keyword }
                } else {
                    PendingOpKind::UnsetKeyword { message, keyword }
                };
                self.queue(account, msg, vec![kind])?;
            }
            LabelModel::JmapMultiMailbox | LabelModel::GmailLabels => {
                let existing = self.mailboxes(account)?.into_iter().find(|m| m.role.is_none() && m.name == label);
                let mailbox = match (existing, add) {
                    (Some(m), _) => m.id,
                    (None, true) => self.create_folder(account, label, None).await?,
                    (None, false) => return Ok(CommandResult::Done),
                };
                self.require(&rec, &[mailbox], |r| if add { r.may_add_items } else { r.may_remove_items })?;
                let kind = if add {
                    PendingOpKind::PatchMailboxes { message, add: vec![mailbox], remove: Vec::new() }
                } else {
                    PendingOpKind::PatchMailboxes { message, add: Vec::new(), remove: vec![mailbox] }
                };
                self.queue(account, msg, vec![kind])?;
            }
        }
        Ok(CommandResult::Done)
    }

    /// Downloads a message's body on demand (outside the sync window).
    pub(crate) async fn cmd_load_body(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let mut msg = self.message(account, message)?;
        if let Some(body) = &msg.body {
            return Ok(CommandResult::Body { raw: self.read_blob(account, body)? });
        }
        let refs = self.blocking(|| self.store.server_refs(account, message))?;
        let target = primary_ref(&refs).ok_or(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message })?;
        let backend = self.backend(account)?;
        let raw = backend.fetch_raw(&target).await.inspect_err(|e| self.on_server_error(account, e))?;
        attach_body(self, account, &mut msg, &raw)?;
        self.commit(account, vec![StoreMutation::UpsertMessage { message: msg }])?;
        Ok(CommandResult::Body { raw })
    }

    /// Pushes queued operations in order. Stops (keeping the rest queued) when the server is
    /// unreachable; returns how many were pushed and whether a resync should follow.
    pub(crate) async fn flush_ops(
        &self,
        account: AccountId,
        backend: &dyn vietmail_ports::MailBackend,
    ) -> Result<(u32, bool), ErrorCode> {
        let mut pushed = 0u32;
        let mut needs_resync = false;
        let ops = self.blocking(|| self.store.pending_ops(account))?;
        let mailboxes = self.mailboxes(account)?;
        let drafts = mailboxes.iter().find(|m| m.role == Some(MailboxRole::Drafts));
        for op in ops {
            let message = op_message(&op.kind);
            let record = self.blocking(|| self.store.message(account, message))?;
            let refs = self.blocking(|| self.store.server_refs(account, message))?;
            // Gmail's global id resolves in All Mail, where expunge leaves drafts intact.
            // Keep using the Drafts APPENDUID after a pull adds the global id.
            let target = match op.kind {
                PendingOpKind::UpsertDraft { .. } | PendingOpKind::DeleteMessage { .. } => refs
                    .iter()
                    .find(|r| matches!(r, ServerMessageRef::Imap { mailbox, .. } if drafts.is_some_and(|d| d.id == *mailbox)))
                    .cloned()
                    .or_else(|| primary_ref(&refs)),
                _ => primary_ref(&refs),
            };
            let remote = match (&op.kind, &target, &record) {
                (_, _, None) => None,
                (PendingOpKind::UpsertDraft { .. }, _, Some(rec)) => {
                    // Templates share the upload operation and keep their own destination.
                    let mailbox = drafts
                        .filter(|d| rec.mailboxes.contains(&d.id))
                        .and_then(|d| d.server.clone())
                        .or_else(|| rec.mailboxes.iter().find_map(|id| server_mailbox(&mailboxes, *id)));
                    match (mailbox, &rec.body) {
                        (Some(mailbox), Some(body)) => {
                            Some(RemoteOp::UpsertDraft { replaces: target.clone(), mailbox, raw: self.read_blob(account, body)? })
                        }
                        _ => None,
                    }
                }
                (_, None, _) => None,
                (PendingOpKind::SetKeyword { keyword, .. }, Some(t), _) => {
                    Some(RemoteOp::SetKeyword { target: t.clone(), keyword: keyword.clone() })
                }
                (PendingOpKind::UnsetKeyword { keyword, .. }, Some(t), _) => {
                    Some(RemoteOp::UnsetKeyword { target: t.clone(), keyword: keyword.clone() })
                }
                (PendingOpKind::PatchMailboxes { add, remove, .. }, Some(t), _) => Some(RemoteOp::PatchMailboxes {
                    target: t.clone(),
                    add: add.iter().filter_map(|id| server_mailbox(&mailboxes, *id)).collect(),
                    remove: remove.iter().filter_map(|id| server_mailbox(&mailboxes, *id)).collect(),
                }),
                (PendingOpKind::DeleteMessage { .. }, Some(t), _) => Some(RemoteOp::Delete { target: t.clone() }),
            };
            let complete = StoreMutation::CompleteOp { id: op.id };
            let Some(remote) = remote else {
                // Nothing on the server to change (local-only message, or already gone).
                let mut txn = vec![complete];
                if matches!(op.kind, PendingOpKind::DeleteMessage { .. }) && record.is_some() {
                    txn.push(StoreMutation::RemoveMessage { id: message });
                }
                self.commit(account, txn)?;
                continue;
            };
            match backend.apply_op(&remote).await {
                Ok(OpOutcome::Applied { created }) => {
                    let mut txn = vec![complete];
                    match (&op.kind, &remote) {
                        (PendingOpKind::DeleteMessage { .. }, _) => txn.push(StoreMutation::RemoveMessage { id: message }),
                        (PendingOpKind::UpsertDraft { .. }, _) => {
                            // Every alias belongs to the previous revision. Leaving its Gmail id
                            // mapped prevents adoption of the next revision by Message-ID.
                            txn.extend(refs.into_iter().map(|server| StoreMutation::UnmapServerId { server }));
                            if let Some(server) = created {
                                txn.push(StoreMutation::MapServerId { message, server });
                            }
                        }
                        (PendingOpKind::PatchMailboxes { .. }, _) => {
                            if let Some(new_ref) = created {
                                let leaves_old = match (&remote, &target) {
                                    (RemoteOp::PatchMailboxes { .. }, Some(ServerMessageRef::Imap { mailbox, .. })) => {
                                        matches!(&op.kind, PendingOpKind::PatchMailboxes { remove, .. } if remove.contains(mailbox))
                                    }
                                    _ => false,
                                };
                                if let (true, Some(old)) = (leaves_old, &target) {
                                    txn.push(StoreMutation::UnmapServerId { server: old.clone() });
                                }
                                txn.push(StoreMutation::MapServerId { message, server: new_ref });
                            }
                        }
                        _ => {}
                    }
                    self.commit(account, txn)?;
                    pushed += 1;
                }
                // Server wins existence: never resurrect a message deleted on the server.
                Ok(OpOutcome::TargetGone) => {
                    self.commit(account, vec![complete, StoreMutation::RemoveMessage { id: message }])?;
                    pushed += 1;
                }
                Ok(OpOutcome::Conflict) => {
                    self.commit(account, vec![complete])?;
                    needs_resync = true;
                }
                Err(e) if is_transient(&e) => return Ok((pushed, needs_resync)),
                Err(e) if is_auth(&e) => return Err(e),
                Err(error) => {
                    self.commit(account, vec![complete])?;
                    needs_resync = true;
                    self.emit(DomainEvent::OperationRejected { account, op: op.id, error });
                }
            }
        }
        Ok((pushed, needs_resync))
    }
}

/// Setting key: keyword-label display names, `[(keyword, name)]`.
pub(crate) const LABEL_NAMES: &str = "labels";

/// Every address that is "me" for an account (its own, and the parent's for a shared mailbox).
pub(crate) fn own_addresses(core: &Core, account: &vietmail_core_types::AccountRecord) -> Vec<EmailAddress> {
    let mut own = vec![account.address.clone()];
    if let Some(parent) = account.shared.as_ref().and_then(|s| core.record(s.parent).ok()) {
        own.push(parent.address);
    }
    own
}
