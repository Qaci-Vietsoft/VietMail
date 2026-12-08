//! In-memory state of one account partition, rebuilt by replaying the log.
//!
//! Mutations are validated and applied one by one while recording an undo log, so a
//! transaction is all-or-nothing in memory as well as on disk.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use vietmail_core_types::{EntityKind, ErrorCode, InputField, MailboxId, MessageId, OutboxState, ServerMessageRef};
use vietmail_ports::{
    BlobHash, BlobRef, MailboxRecord, MessageRecord, OutboxItem, Page, PendingOp, StoreMutation, SyncCursor, SyncScope,
};

/// One record of an account log. Storage owns this format; the port only knows
/// [`StoreMutation`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "t", content = "v", rename_all = "snake_case")]
pub(crate) enum LogRecord {
    /// A validated mutation, as applied by a caller.
    Mutation(StoreMutation),
    /// Snapshot restore of a mailbox (compaction), bypassing parent-order checks.
    RestoreMailbox(MailboxRecord),
    /// Snapshot restore of an outbox item in whatever state it had reached.
    RestoreOutbox(OutboxItem),
}

#[derive(Debug)]
enum Undo {
    Mailbox(MailboxId, Option<MailboxRecord>),
    Message(MessageId, Option<Box<MessageRecord>>),
    Ref(ServerMessageRef, Option<MessageId>),
    Ops(Vec<PendingOp>),
    Outbox(Vec<OutboxItem>),
    Cursor(SyncScope, Option<SyncCursor>),
    Setting(String, Option<Setting>),
}

/// One engine setting: its JSON text and the blobs it keeps alive.
#[derive(Debug, Clone)]
struct Setting {
    value: String,
    blobs: Vec<BlobRef>,
}

/// Undo entries of an applied transaction, newest last.
#[derive(Debug, Default)]
pub(crate) struct UndoLog(Vec<Undo>);

#[derive(Debug, Default)]
pub(crate) struct AccountState {
    mailboxes: BTreeMap<MailboxId, MailboxRecord>,
    messages: HashMap<MessageId, MessageRecord>,
    server_ids: HashMap<ServerMessageRef, MessageId>,
    refs_by_message: HashMap<MessageId, BTreeSet<ServerMessageRef>>,
    ops: Vec<PendingOp>,
    outbox: Vec<OutboxItem>,
    cursors: BTreeMap<SyncScope, SyncCursor>,
    settings: BTreeMap<String, Setting>,
}

impl AccountState {
    /// Applies records all-or-nothing, returning how to undo them.
    pub(crate) fn apply_records(&mut self, records: &[LogRecord]) -> Result<UndoLog, ErrorCode> {
        let mut undo = UndoLog::default();
        for r in records {
            let step = match r {
                LogRecord::Mutation(m) => self.apply_mutation(m, &mut undo),
                LogRecord::RestoreMailbox(mb) => {
                    let prev = self.mailboxes.insert(mb.id, mb.clone());
                    undo.0.push(Undo::Mailbox(mb.id, prev));
                    Ok(())
                }
                LogRecord::RestoreOutbox(item) => {
                    undo.0.push(Undo::Outbox(self.outbox.clone()));
                    self.outbox.retain(|i| i.id != item.id);
                    self.outbox.push(item.clone());
                    Ok(())
                }
            };
            if let Err(e) = step {
                self.rollback(undo);
                return Err(e);
            }
        }
        Ok(undo)
    }

    /// Reverts an applied transaction (used when it could not be made durable).
    pub(crate) fn rollback(&mut self, undo: UndoLog) {
        for entry in undo.0.into_iter().rev() {
            match entry {
                Undo::Mailbox(id, prev) => restore(&mut self.mailboxes, id, prev),
                Undo::Message(id, prev) => restore(&mut self.messages, id, prev.map(|b| *b)),
                Undo::Ref(r, prev) => {
                    self.set_ref(r, prev);
                }
                Undo::Ops(prev) => self.ops = prev,
                Undo::Outbox(prev) => self.outbox = prev,
                Undo::Cursor(scope, prev) => restore(&mut self.cursors, scope, prev),
                Undo::Setting(key, prev) => restore(&mut self.settings, key, prev),
            }
        }
    }

    fn apply_mutation(&mut self, m: &StoreMutation, undo: &mut UndoLog) -> Result<(), ErrorCode> {
        match m {
            StoreMutation::UpsertMailbox { mailbox } => {
                if let Some(parent) = mailbox.parent
                    && (parent == mailbox.id || !self.mailboxes.contains_key(&parent))
                {
                    return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
                }
                let prev = self.mailboxes.insert(mailbox.id, mailbox.clone());
                undo.0.push(Undo::Mailbox(mailbox.id, prev));
            }
            StoreMutation::RemoveMailbox { id } => self.remove_mailbox(*id, undo)?,
            StoreMutation::UpsertMessage { message } => {
                if message.mailboxes.iter().any(|mb| !self.mailboxes.contains_key(mb)) {
                    return Err(ErrorCode::NotFound { entity: EntityKind::Mailbox });
                }
                let prev = self.messages.insert(message.id, message.clone());
                undo.0.push(Undo::Message(message.id, prev.map(Box::new)));
            }
            StoreMutation::RemoveMessage { id } => {
                let refs: Vec<_> = self.refs_by_message.get(id).into_iter().flatten().cloned().collect();
                for r in refs {
                    let prev = self.set_ref(r.clone(), None);
                    undo.0.push(Undo::Ref(r, prev));
                }
                if let Some(prev) = self.messages.remove(id) {
                    undo.0.push(Undo::Message(*id, Some(Box::new(prev))));
                }
            }
            StoreMutation::MapServerId { message, server } => {
                if !self.messages.contains_key(message) {
                    return Err(ErrorCode::NotFound { entity: EntityKind::Message });
                }
                let prev = self.set_ref(server.clone(), Some(*message));
                undo.0.push(Undo::Ref(server.clone(), prev));
            }
            StoreMutation::UnmapServerId { server } => {
                let prev = self.set_ref(server.clone(), None);
                undo.0.push(Undo::Ref(server.clone(), prev));
            }
            StoreMutation::ClearImapMapping { mailbox } => self.clear_imap_mapping(*mailbox, undo),
            StoreMutation::EnqueueOp { op } => {
                if self.ops.iter().any(|o| o.id == op.id) {
                    return Err(ErrorCode::InvalidInput { field: InputField::PendingOp });
                }
                undo.0.push(Undo::Ops(self.ops.clone()));
                self.ops.push(op.clone());
            }
            StoreMutation::CompleteOp { id } => {
                if self.ops.iter().any(|o| o.id == *id) {
                    undo.0.push(Undo::Ops(self.ops.clone()));
                    self.ops.retain(|o| o.id != *id);
                }
            }
            StoreMutation::PutOutbox { item } => {
                if self.outbox.iter().any(|i| i.id == item.id) {
                    return Err(ErrorCode::InvalidInput { field: InputField::OutboxItem });
                }
                if !matches!(item.state, OutboxState::Pending { .. }) {
                    return Err(ErrorCode::InvalidTransition { from: "new".into(), to: item.state.name().into() });
                }
                undo.0.push(Undo::Outbox(self.outbox.clone()));
                self.outbox.push(item.clone());
            }
            StoreMutation::SetOutboxState { id, state } => {
                let pos = self.outbox_position(*id)?;
                let current = self.outbox.get(pos).ok_or(ErrorCode::NotFound { entity: EntityKind::OutboxItem })?;
                current.state.check_transition(state)?;
                undo.0.push(Undo::Outbox(self.outbox.clone()));
                if let Some(item) = self.outbox.get_mut(pos) {
                    item.state = state.clone();
                }
            }
            StoreMutation::RemoveOutbox { id, reason } => {
                let pos = self.outbox_position(*id)?;
                let current = self.outbox.get(pos).ok_or(ErrorCode::NotFound { entity: EntityKind::OutboxItem })?;
                current.state.check_removal(*reason)?;
                undo.0.push(Undo::Outbox(self.outbox.clone()));
                self.outbox.remove(pos);
            }
            StoreMutation::SetSyncCursor { scope, cursor } => {
                let prev = self.cursors.insert(scope.clone(), cursor.clone());
                undo.0.push(Undo::Cursor(scope.clone(), prev));
            }
            StoreMutation::ClearSyncCursor { scope } => {
                let prev = self.cursors.remove(scope);
                undo.0.push(Undo::Cursor(scope.clone(), prev));
            }
            StoreMutation::PutSetting { key, value, blobs } => {
                let prev = self.settings.insert(key.clone(), Setting { value: value.clone(), blobs: blobs.clone() });
                undo.0.push(Undo::Setting(key.clone(), prev));
            }
            StoreMutation::RemoveSetting { key } => {
                let prev = self.settings.remove(key);
                undo.0.push(Undo::Setting(key.clone(), prev));
            }
        }
        Ok(())
    }

    fn remove_mailbox(&mut self, id: MailboxId, undo: &mut UndoLog) -> Result<(), ErrorCode> {
        if !self.mailboxes.contains_key(&id) {
            return Ok(());
        }
        if self.mailboxes.values().any(|mb| mb.parent == Some(id)) {
            // Children go first, so a subtree is never orphaned silently.
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        let members: Vec<MessageId> =
            self.messages.values().filter(|m| m.mailboxes.contains(&id)).map(|m| m.id).collect();
        for mid in members {
            if let Some(msg) = self.messages.get_mut(&mid) {
                undo.0.push(Undo::Message(mid, Some(Box::new(msg.clone()))));
                msg.mailboxes.remove(&id);
            }
        }
        self.clear_imap_mapping(id, undo);
        let scope = SyncScope::Mailbox { id };
        if let Some(prev) = self.cursors.remove(&scope) {
            undo.0.push(Undo::Cursor(scope, Some(prev)));
        }
        let prev = self.mailboxes.remove(&id);
        undo.0.push(Undo::Mailbox(id, prev));
        Ok(())
    }

    fn clear_imap_mapping(&mut self, mailbox: MailboxId, undo: &mut UndoLog) {
        let stale: Vec<ServerMessageRef> = self
            .server_ids
            .keys()
            .filter(|r| matches!(r, ServerMessageRef::Imap { mailbox: m, .. } if *m == mailbox))
            .cloned()
            .collect();
        for r in stale {
            let prev = self.set_ref(r.clone(), None);
            undo.0.push(Undo::Ref(r, prev));
        }
    }

    /// Points `r` at `target` (or unmaps it), keeping the reverse index consistent.
    fn set_ref(&mut self, r: ServerMessageRef, target: Option<MessageId>) -> Option<MessageId> {
        let prev = match target {
            Some(m) => self.server_ids.insert(r.clone(), m),
            None => self.server_ids.remove(&r),
        };
        if let Some(p) = prev
            && let Some(set) = self.refs_by_message.get_mut(&p)
        {
            set.remove(&r);
            if set.is_empty() {
                self.refs_by_message.remove(&p);
            }
        }
        if let Some(m) = target {
            self.refs_by_message.entry(m).or_default().insert(r);
        }
        prev
    }

    fn outbox_position(&self, id: vietmail_core_types::OutboxItemId) -> Result<usize, ErrorCode> {
        self.outbox.iter().position(|i| i.id == id).ok_or(ErrorCode::NotFound { entity: EntityKind::OutboxItem })
    }

    // ---- queries ------------------------------------------------------------------------

    pub(crate) fn mailboxes(&self) -> Vec<MailboxRecord> {
        self.mailboxes.values().cloned().collect()
    }

    pub(crate) fn message(&self, id: MessageId) -> Option<MessageRecord> {
        self.messages.get(&id).cloned()
    }

    pub(crate) fn messages_in_mailbox(&self, mailbox: MailboxId, page: Page) -> Vec<MessageRecord> {
        let mut hits: Vec<&MessageRecord> = self.messages.values().filter(|m| m.mailboxes.contains(&mailbox)).collect();
        hits.sort_by(|a, b| b.received_at.cmp(&a.received_at).then(b.id.cmp(&a.id)));
        hits.into_iter().skip(page.offset).take(page.limit).cloned().collect()
    }

    pub(crate) fn resolve(&self, r: &ServerMessageRef) -> Option<MessageId> {
        self.server_ids.get(r).copied()
    }

    pub(crate) fn server_refs(&self, message: MessageId) -> Vec<ServerMessageRef> {
        self.refs_by_message.get(&message).map(|s| s.iter().cloned().collect()).unwrap_or_default()
    }

    pub(crate) fn pending_ops(&self) -> Vec<PendingOp> {
        self.ops.clone()
    }

    pub(crate) fn outbox(&self) -> Vec<OutboxItem> {
        self.outbox.clone()
    }

    pub(crate) fn cursor(&self, scope: &SyncScope) -> Option<SyncCursor> {
        self.cursors.get(scope).cloned()
    }

    pub(crate) fn setting(&self, key: &str) -> Option<String> {
        self.settings.get(key).map(|s| s.value.clone())
    }

    pub(crate) fn settings(&self, prefix: &str) -> Vec<(String, String)> {
        self.settings
            .range(prefix.to_owned()..)
            .take_while(|(k, _)| k.starts_with(prefix))
            .map(|(k, v)| (k.clone(), v.value.clone()))
            .collect()
    }

    /// Every blob hash a record still references (compaction's live set).
    pub(crate) fn referenced_blobs(&self) -> HashSet<BlobHash> {
        let bodies = self.messages.values().filter_map(|m| m.body.as_ref());
        let outbox = self.outbox.iter().map(|i| &i.mime);
        let pinned = self.settings.values().flat_map(|s| s.blobs.iter());
        bodies
            .chain(outbox)
            .chain(pinned)
            .filter_map(|b| match b {
                BlobRef::Sha256 { hash, .. } => Some(*hash),
                BlobRef::Inline { .. } => None,
            })
            .collect()
    }

    /// The whole state as one transaction, replayable into an empty state.
    pub(crate) fn snapshot(&self) -> Vec<LogRecord> {
        let mut out: Vec<LogRecord> = self.mailboxes.values().cloned().map(LogRecord::RestoreMailbox).collect();
        let mut messages: Vec<&MessageRecord> = self.messages.values().collect();
        messages.sort_by_key(|m| m.id);
        out.extend(
            messages.into_iter().map(|m| LogRecord::Mutation(StoreMutation::UpsertMessage { message: m.clone() })),
        );
        let mut refs: Vec<(&ServerMessageRef, &MessageId)> = self.server_ids.iter().collect();
        refs.sort();
        out.extend(
            refs.into_iter()
                .map(|(r, m)| LogRecord::Mutation(StoreMutation::MapServerId { message: *m, server: r.clone() })),
        );
        out.extend(self.ops.iter().map(|op| LogRecord::Mutation(StoreMutation::EnqueueOp { op: op.clone() })));
        out.extend(self.outbox.iter().cloned().map(LogRecord::RestoreOutbox));
        out.extend(
            self.cursors.iter().map(|(s, c)| {
                LogRecord::Mutation(StoreMutation::SetSyncCursor { scope: s.clone(), cursor: c.clone() })
            }),
        );
        out.extend(self.settings.iter().map(|(k, v)| {
            LogRecord::Mutation(StoreMutation::PutSetting { key: k.clone(), value: v.value.clone(), blobs: v.blobs.clone() })
        }));
        out
    }
}

fn restore<K: Ord + std::hash::Hash, V>(map: &mut impl MapLike<K, V>, key: K, prev: Option<V>) {
    match prev {
        Some(v) => {
            map.put(key, v);
        }
        None => {
            map.delete(&key);
        }
    }
}

/// The two map types the undo log restores into.
trait MapLike<K, V> {
    fn put(&mut self, k: K, v: V);
    fn delete(&mut self, k: &K);
}

impl<K: Ord, V> MapLike<K, V> for BTreeMap<K, V> {
    fn put(&mut self, k: K, v: V) {
        self.insert(k, v);
    }
    fn delete(&mut self, k: &K) {
        self.remove(k);
    }
}

impl<K: Eq + std::hash::Hash, V> MapLike<K, V> for HashMap<K, V> {
    fn put(&mut self, k: K, v: V) {
        self.insert(k, v);
    }
    fn delete(&mut self, k: &K) {
        self.remove(k);
    }
}
