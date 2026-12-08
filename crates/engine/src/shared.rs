//! Shared mailboxes (shared-mailbox spec): mounting, and the collaborative workflow keywords
//! with precise conflict control.

use std::sync::Arc;

use vietmail_core_types::{AccountId, AccountRecord, EmailAddress, ErrorCode, InputField, Keyword, MessageId, SharedOrigin};
use vietmail_ports::{
    ConcurrencyGuard, MailBackend, OpOutcome, RemoteOp, RemoteSharedAccount, StoreMutation, SyncCursor, SyncScope,
};

use crate::api::{CommandResult, Conflict, DomainEvent};
use crate::core::Core;
use crate::messages::primary_ref;

impl Core {
    /// Mounted shared accounts under `parent`.
    pub(crate) fn children(&self, parent: AccountId) -> Result<Vec<AccountRecord>, ErrorCode> {
        Ok(self
            .blocking(|| self.store.accounts())?
            .into_iter()
            .filter(|a| a.shared.as_ref().is_some_and(|s| s.parent == parent))
            .collect())
    }

    /// Re-opens the already-mounted shared accounts of a freshly attached account.
    pub(crate) async fn reattach_children(&self, parent: AccountId, backend: &Arc<dyn MailBackend>) -> Result<(), ErrorCode> {
        for child in self.children(parent)? {
            let Some(origin) = &child.shared else { continue };
            let remote = RemoteSharedAccount {
                account_id: origin.remote_id.clone(),
                name: child.address.addr.clone(),
                read_only: origin.read_only,
            };
            if let Ok(b) = backend.open_shared(&remote) {
                self.install_runtime(child.id, b);
            }
        }
        Ok(())
    }

    /// Mounts every shared account the server grants (and unmounts revoked ones), each as its
    /// own account under `parent`: separate folders, counters, rights, Drafts and Sent.
    pub(crate) async fn cmd_refresh_shared(&self, parent: AccountId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(parent)?;
        if rec.shared.is_some() {
            return Err(ErrorCode::InvalidInput { field: InputField::Account });
        }
        let backend = self.backend(parent)?;
        let granted = backend.shared_accounts().await.inspect_err(|e| self.on_server_error(parent, e))?;
        let mounted = self.children(parent)?;
        let mut ids = Vec::new();
        for remote in &granted {
            let existing = mounted.iter().find(|m| m.shared.as_ref().is_some_and(|s| s.remote_id == remote.account_id));
            let child_backend = backend.open_shared(remote)?;
            let mut child = match existing {
                Some(m) => m.clone(),
                None => {
                    let address = if remote.name.contains('@') { EmailAddress::new(remote.name.clone()) } else { rec.address.clone() };
                    let mut r = AccountRecord::new(address, rec.provider);
                    r.sync_window_days = rec.sync_window_days;
                    r
                }
            };
            child.shared = Some(SharedOrigin { parent, remote_id: remote.account_id.clone(), read_only: remote.read_only });
            child.capabilities = child_backend.capabilities().await?;
            let id = child.id;
            self.blocking(|| self.store.put_account(child))?;
            self.install_runtime(id, child_backend);
            if existing.is_none() {
                self.emit(DomainEvent::AccountAdded { account: id });
            }
            ids.push(id);
        }
        for gone in mounted.iter().filter(|m| !ids.contains(&m.id)) {
            self.remove_account(gone.id, true)?;
        }
        Ok(CommandResult::SharedMounted { accounts: ids })
    }

    /// The workflow state of a message: (status, assignee principal).
    fn workflow_of(&self, keywords: &std::collections::BTreeSet<Keyword>) -> (Option<String>, Option<String>) {
        let wf = &self.config.workflow;
        let status = keywords.iter().find(|k| wf.is_status(k)).and_then(|k| k.as_str().strip_prefix(wf.status_prefix.as_str())).map(str::to_owned);
        let assignee = keywords.iter().find(|k| wf.is_assignee(k)).and_then(|k| k.as_str().strip_prefix(wf.assignee_prefix.as_str())).map(str::to_owned);
        (status, assignee)
    }

    /// Sets the complete workflow state in one atomic patch: the new keywords on, every other
    /// status/assignee keyword off, guarded by what this client last saw. A change to another
    /// message never counts as a conflict (handled by the backend's `Email/changes` check); a
    /// change to this one is reported, never overwritten.
    pub(crate) async fn cmd_set_workflow(
        &self,
        account: AccountId,
        message: MessageId,
        status: Option<String>,
        assignee: Option<String>,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let boxes: Vec<_> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &boxes, |r| r.may_set_keywords)?;
        let wf = &self.config.workflow;
        let mut set = Vec::new();
        if let Some(s) = &status {
            set.push(wf.status_keyword(s)?);
        }
        if let Some(a) = &assignee {
            set.push(wf.assignee_keyword(a)?);
        }
        let mut unset: Vec<Keyword> = wf.all_status_keywords()?.into_iter().filter(|k| !set.contains(k)).collect();
        unset.extend(msg.keywords.iter().filter(|k| wf.is_assignee(k) && !set.contains(k)).cloned());

        let refs = self.blocking(|| self.store.server_refs(account, message))?;
        let target = primary_ref(&refs).ok_or(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message })?;
        let guard = match &target {
            vietmail_core_types::ServerMessageRef::Jmap { .. } => {
                match self.blocking(|| self.store.sync_cursor(account, &SyncScope::Account))? {
                    Some(SyncCursor::Jmap { state }) => Some(ConcurrencyGuard::JmapState { state }),
                    _ => None,
                }
            }
            vietmail_core_types::ServerMessageRef::Imap { mailbox, .. } => {
                match self.blocking(|| self.store.sync_cursor(account, &SyncScope::Mailbox { id: *mailbox }))? {
                    Some(SyncCursor::Imap { highest_modseq: Some(modseq), .. }) => Some(ConcurrencyGuard::ImapModseq { modseq }),
                    _ => None,
                }
            }
            vietmail_core_types::ServerMessageRef::Gmail { .. } => None,
        };
        let backend = self.backend(account)?;
        let op = RemoteOp::PatchKeywords { target, set: set.clone(), unset: unset.clone(), guard };
        match backend.apply_op(&op).await.inspect_err(|e| self.on_server_error(account, e))? {
            OpOutcome::Applied { .. } => {
                let mut updated = msg;
                for k in &unset {
                    updated.keywords.remove(k);
                }
                updated.keywords.extend(set);
                self.commit(account, vec![StoreMutation::UpsertMessage { message: updated }])?;
                // Our own patch moved the message past the state this client holds: catch up,
                // or the next guarded update would see its own change as someone else's. A
                // failure here is reported as `SyncFailed`; the patch itself succeeded.
                let _ = self.sync_account(account).await;
                Ok(CommandResult::Done)
            }
            OpOutcome::TargetGone => {
                self.commit(account, vec![StoreMutation::RemoveMessage { id: message }])?;
                Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message })
            }
            OpOutcome::Conflict => {
                // Fetch the server's current state of the message before telling the user.
                self.sync_account(account).await?;
                let current = self.message(account, message)?;
                let (status, assignee) = self.workflow_of(&current.keywords);
                let conflict = Conflict::Workflow { message, status, assignee };
                self.emit(DomainEvent::ConflictDetected { account, conflict: conflict.clone() });
                Ok(CommandResult::Conflict { conflict })
            }
        }
    }
}
