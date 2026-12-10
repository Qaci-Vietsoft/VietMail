//! Folder management (online, mirrored locally) and filter rules
//! (folders-labels-rules › Folder Hierarchy; Sieve & Client-Side Rules).
//!
//! An account without a connected server (the offline sample mailbox, an account whose server
//! is not attached) keeps its folders on this device only: they are created, renamed, moved
//! and deleted in the local store. A folder that exists only locally (no server reference) is
//! handled the same way on any account; synchronisation never removes such a folder.

use std::collections::HashMap;

use vietmail_core_types::{AccountId, ErrorCode, InputField, MailboxId, ServerMailboxRef};
use vietmail_model::{Rule, SieveMailbox, compile_sieve};
use vietmail_ports::{MailboxRecord, StoreMutation};

use crate::api::{CommandResult, DomainEvent};
use crate::core::{Core, lock, put_setting};
use crate::sync::RULES;

impl Core {
    fn refuse_system(mailbox: &MailboxRecord) -> Result<(), ErrorCode> {
        match mailbox.role {
            Some(role) if role.is_system() => Err(ErrorCode::SystemFolderProtected { role }),
            _ => Ok(()),
        }
    }

    fn refuse_read_only(&self, account: AccountId, mailbox: MailboxId) -> Result<(), ErrorCode> {
        let rec = self.record(account)?;
        if rec.shared.as_ref().is_some_and(|s| s.read_only) {
            return Err(ErrorCode::PermissionDenied { mailbox });
        }
        Ok(())
    }

    fn server_ref(mailbox: &MailboxRecord) -> Result<ServerMailboxRef, ErrorCode> {
        mailbox.server.clone().ok_or(ErrorCode::InvalidInput { field: InputField::Mailbox })
    }

    /// No server is attached to the account: folder changes stay on this device.
    pub(crate) fn is_local_only(&self, account: AccountId) -> bool {
        lock(&self.accounts).is_ok_and(|map| !map.contains_key(&account))
    }

    /// Two sibling folders never share a name (a server would refuse it too).
    fn refuse_duplicate(all: &[MailboxRecord], name: &str, parent: Option<MailboxId>, except: Option<MailboxId>) -> Result<(), ErrorCode> {
        let taken = all.iter().any(|m| m.parent == parent && Some(m.id) != except && m.name.trim().eq_ignore_ascii_case(name.trim()));
        if taken { Err(ErrorCode::InvalidInput { field: InputField::Mailbox }) } else { Ok(()) }
    }

    /// Creates a folder on the server, then locally; returns its id. Without a server the
    /// folder is created locally only.
    pub(crate) async fn create_folder(&self, account: AccountId, name: &str, parent: Option<MailboxId>) -> Result<MailboxId, ErrorCode> {
        if name.trim().is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        let parent_rec = match parent {
            Some(p) => Some(self.mailbox(account, p)?),
            None => None,
        };
        if self.is_local_only(account) {
            let anchor = match &parent_rec {
                Some(p) => p.id,
                None => self.mailbox_by_role(account, vietmail_core_types::MailboxRole::Inbox).map(|m| m.id).unwrap_or_default(),
            };
            self.refuse_read_only(account, anchor)?;
            Self::refuse_duplicate(&self.mailboxes(account)?, name, parent, None)?;
            let id = MailboxId::new();
            let record = MailboxRecord { id, name: name.trim().to_owned(), parent, role: None, server: None, rights: None };
            self.commit(account, vec![StoreMutation::UpsertMailbox { mailbox: record }])?;
            self.emit(DomainEvent::MailboxesChanged { account });
            return Ok(id);
        }
        // A top-level folder of a read-only share is refused on the share's root (its Inbox).
        let anchor = match &parent_rec {
            Some(p) => p.id,
            None => self.mailbox_by_role(account, vietmail_core_types::MailboxRole::Inbox).map(|m| m.id).unwrap_or_default(),
        };
        self.refuse_read_only(account, anchor)?;
        let parent_ref = parent_rec.as_ref().map(Self::server_ref).transpose()?;
        let backend = self.backend(account)?;
        let server = backend.create_mailbox(name, parent_ref.as_ref()).await.inspect_err(|e| self.on_server_error(account, e))?;
        let id = MailboxId::new();
        let record = MailboxRecord { id, name: name.to_owned(), parent, role: None, server: Some(server), rights: None };
        self.commit(account, vec![StoreMutation::UpsertMailbox { mailbox: record }])?;
        self.emit(DomainEvent::MailboxesChanged { account });
        Ok(id)
    }

    /// Renames and/or moves a folder; descendants follow (IMAP names embed the path).
    pub(crate) async fn rename_or_move(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        name: Option<&str>,
        parent: Option<Option<MailboxId>>,
    ) -> Result<CommandResult, ErrorCode> {
        let all = self.mailboxes(account)?;
        let target = all.iter().find(|m| m.id == mailbox).cloned().ok_or(ErrorCode::NotFound {
            entity: vietmail_core_types::EntityKind::Mailbox,
        })?;
        Self::refuse_system(&target)?;
        self.refuse_read_only(account, mailbox)?;
        let new_name = name.unwrap_or(&target.name).to_owned();
        if new_name.trim().is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        // A folder cannot move under itself or one of its descendants.
        if let Some(Some(p)) = parent {
            let mut cur = Some(p);
            while let Some(c) = cur {
                if c == mailbox {
                    return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
                }
                cur = all.iter().find(|m| m.id == c).and_then(|m| m.parent);
            }
        }
        let parent_rec = match parent {
            Some(Some(p)) => Some(Some(all.iter().find(|m| m.id == p).cloned().ok_or(ErrorCode::NotFound {
                entity: vietmail_core_types::EntityKind::Mailbox,
            })?)),
            Some(None) => Some(None),
            None => None,
        };
        if self.is_local_only(account) || target.server.is_none() {
            // Nothing on a server to rename: the local record (and its place in the tree) changes.
            let new_parent = parent.unwrap_or(target.parent);
            Self::refuse_duplicate(&all, &new_name, new_parent, Some(mailbox))?;
            let mut updated = target;
            updated.name = new_name.trim().to_owned();
            updated.parent = new_parent;
            self.commit(account, vec![StoreMutation::UpsertMailbox { mailbox: updated }])?;
            self.emit(DomainEvent::MailboxesChanged { account });
            return Ok(CommandResult::Mailbox { mailbox });
        }
        let parent_ref: Option<Option<ServerMailboxRef>> =
            parent_rec.as_ref().map(|p| p.as_ref().map(Self::server_ref).transpose()).transpose()?;
        let old_ref = Self::server_ref(&target)?;
        let backend = self.backend(account)?;
        let new_ref = backend
            .rename_mailbox(&old_ref, &new_name, parent_ref.as_ref().map(Option::as_ref))
            .await
            .inspect_err(|e| self.on_server_error(account, e))?;

        let mut txn = Vec::new();
        let mut updated = target.clone();
        updated.name = new_name;
        if let Some(p) = parent {
            updated.parent = p;
        }
        updated.server = Some(new_ref.clone());
        txn.push(StoreMutation::UpsertMailbox { mailbox: updated });
        // IMAP descendants are addressed by full path: rewrite their prefix.
        if let (ServerMailboxRef::Imap { name: old, delimiter: Some(d) }, ServerMailboxRef::Imap { name: new, .. }) = (&old_ref, &new_ref) {
            let prefix = format!("{old}{d}");
            for m in &all {
                if let Some(ServerMailboxRef::Imap { name, delimiter }) = &m.server
                    && let Some(rest) = name.strip_prefix(&prefix)
                {
                    let mut child = m.clone();
                    child.server = Some(ServerMailboxRef::Imap { name: format!("{new}{d}{rest}"), delimiter: *delimiter });
                    txn.push(StoreMutation::UpsertMailbox { mailbox: child });
                }
            }
        }
        self.commit(account, txn)?;
        self.emit(DomainEvent::MailboxesChanged { account });
        Ok(CommandResult::Mailbox { mailbox })
    }

    /// Deletes a folder without subfolders; system folders are refused before anything is
    /// sent. Without a server (or for a folder that exists only locally) the deletion is local.
    pub(crate) async fn delete_folder(&self, account: AccountId, mailbox: MailboxId) -> Result<CommandResult, ErrorCode> {
        let all = self.mailboxes(account)?;
        let target = all.iter().find(|m| m.id == mailbox).cloned().ok_or(ErrorCode::NotFound {
            entity: vietmail_core_types::EntityKind::Mailbox,
        })?;
        Self::refuse_system(&target)?;
        self.refuse_read_only(account, mailbox)?;
        if all.iter().any(|m| m.parent == Some(mailbox)) {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        if let Some(server) = target.server.as_ref().filter(|_| !self.is_local_only(account)) {
            let backend = self.backend(account)?;
            backend.delete_mailbox(server).await.inspect_err(|e| self.on_server_error(account, e))?;
        }
        self.commit(account, vec![StoreMutation::RemoveMailbox { id: mailbox }])?;
        self.emit(DomainEvent::MailboxesChanged { account });
        Ok(CommandResult::Done)
    }

    /// Stores the rules; on Sieve accounts they are compiled and installed beside the user's
    /// own script (never replacing it), elsewhere they run on new mail during sync.
    pub(crate) async fn cmd_save_rules(&self, account: AccountId, rules: Vec<Rule>) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let known: std::collections::HashSet<MailboxId> = self.mailboxes(account)?.iter().map(|m| m.id).collect();
        let referenced = rules.iter().flat_map(|r| &r.actions).filter_map(|a| match a {
            vietmail_model::Action::MoveTo { mailbox } => Some(*mailbox),
            vietmail_model::Action::AddLabel { label: vietmail_model::LabelTarget::Mailbox { mailbox } } => Some(*mailbox),
            _ => None,
        });
        for mb in referenced {
            if !known.contains(&mb) {
                return Err(ErrorCode::InvalidInput { field: InputField::Rule });
            }
        }
        // Two devices running the same rule would both forward: server-side only.
        let forwards = rules.iter().flat_map(|r| &r.actions).any(|a| matches!(a, vietmail_model::Action::Forward { .. }));
        if forwards && !rec.capabilities.sieve {
            return Err(ErrorCode::InvalidInput { field: InputField::Rule });
        }
        if rec.capabilities.sieve {
            let mailboxes: HashMap<MailboxId, SieveMailbox> = self
                .mailboxes(account)?
                .into_iter()
                .filter_map(|m| {
                    let server_id = match m.server? {
                        ServerMailboxRef::Jmap { id } => id,
                        ServerMailboxRef::Imap { name, .. } => name,
                    };
                    Some((m.id, SieveMailbox { server_id, name: m.name }))
                })
                .collect();
            let script = compile_sieve(&rules, &mailboxes)?;
            let backend = self.backend(account)?;
            backend.install_rules(&script).await.inspect_err(|e| self.on_server_error(account, e))?;
        }
        self.commit(account, vec![put_setting(RULES.into(), &rules, Vec::new())?])?;
        self.audit_rules(account, &rules)?;
        Ok(CommandResult::RulesSaved { on_server: rec.capabilities.sieve })
    }
}
