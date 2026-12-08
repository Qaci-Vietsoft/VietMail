//! Drafts, signatures and templates (compose-automation spec; email-messaging › Compose).
//!
//! A draft lives as a setting (`draft/<id>`, the editable fields) plus its RFC 5322 copy in
//! the account's `Drafts` folder, uploaded through the `pending-ops` queue like any change.

use vietmail_core_types::{
    AccountId, AccountRecord, DraftId, EmailAddress, EntityKind, ErrorCode, InputField, Keyword, MailboxRole, MessageId,
};
use vietmail_mime_codec::{
    Attachment, Body, ForwardMode, OutgoingMessage, ParseLimits, ReplyMode, forward_seed, new_message_id, reply_seed,
};
use vietmail_ports::{BlobRef, PendingOpKind, StoreMutation};

use crate::api::{
    CommandResult, Draft, DraftAttachment, DraftContent, DraftKind, DraftOrigin, OriginAction, SignatureBlock,
    Signatures,
};
use crate::core::{Core, put_setting};
use crate::messages::{attach_body, enqueue, local_record, own_addresses, primary_ref};

const DRAFT_PREFIX: &str = "draft/";
const SIGNATURES: &str = "signatures";
/// RFC 3676 signature separator.
const SIG_SEPARATOR: &str = "-- ";

fn draft_key(id: DraftId) -> String {
    format!("{DRAFT_PREFIX}{id}")
}

/// The body as sent: the user's text followed by the signature block.
fn body_with_signature(content: &DraftContent) -> Body {
    let sig = content.signature.as_ref().filter(|s| !s.text.is_empty() || !s.html.is_empty());
    let text = match sig {
        Some(s) => format!("{}\r\n\r\n{SIG_SEPARATOR}\r\n{}", content.text, s.text),
        None => content.text.clone(),
    };
    match &content.html {
        None => Body::Plain { text },
        Some(html) => {
            let html = match sig {
                Some(s) if !s.html.is_empty() => format!("{html}<br><br>{SIG_SEPARATOR}<br>{}", s.html),
                Some(s) => format!("{html}<br><br>{SIG_SEPARATOR}<br>{}", escape_html(&s.text)),
                None => html.clone(),
            };
            Body::Rich { text, html }
        }
    }
}

fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('\n', "<br>")
}

fn domain_of(addr: &EmailAddress) -> String {
    addr.domain().unwrap_or_else(|| "vietmail.invalid".to_owned())
}

impl Core {
    pub(crate) fn draft(&self, account: AccountId, id: DraftId) -> Result<Draft, ErrorCode> {
        self.setting(account, &draft_key(id))?.ok_or(ErrorCode::NotFound { entity: EntityKind::Draft })
    }

    pub(crate) fn drafts(&self, account: AccountId) -> Result<Vec<Draft>, ErrorCode> {
        self.settings(account, DRAFT_PREFIX)
    }

    pub(crate) fn draft_for_message(&self, account: AccountId, message: MessageId) -> Result<Option<Draft>, ErrorCode> {
        Ok(self.drafts(account)?.into_iter().find(|d| d.message == Some(message)))
    }

    /// The setting mutation storing a draft (pinning its attachment blobs).
    pub(crate) fn draft_setting(&self, draft: &Draft) -> Result<StoreMutation, ErrorCode> {
        let mut blobs: Vec<BlobRef> = draft.content.attachments.iter().map(|a| a.blob.clone()).collect();
        blobs.extend(draft.forwarded_message.iter().cloned());
        put_setting(draft_key(draft.id), draft, blobs)
    }

    pub(crate) fn signatures(&self, account: AccountId) -> Result<Signatures, ErrorCode> {
        Ok(self.setting(account, SIGNATURES)?.unwrap_or_default())
    }

    fn signature_for(&self, account: AccountId, is_reply: bool) -> Result<Option<SignatureBlock>, ErrorCode> {
        let s = self.signatures(account)?;
        Ok(if is_reply { s.reply_forward } else { s.new_message })
    }

    /// The RFC 5322 bytes of a draft.
    pub(crate) fn build_draft(&self, draft: &Draft) -> Result<Vec<u8>, ErrorCode> {
        let mut attachments = Vec::with_capacity(draft.content.attachments.len());
        for a in &draft.content.attachments {
            attachments.push(Attachment {
                filename: a.filename.clone(),
                content_type: a.content_type.clone(),
                data: self.read_blob(draft.account, &a.blob)?,
            });
        }
        let forwarded = match &draft.forwarded_message {
            Some(b) => Some(self.read_blob(draft.account, b)?),
            None => None,
        };
        vietmail_mime_codec::build(&OutgoingMessage {
            from: draft.from.clone(),
            to: draft.content.to.clone(),
            cc: draft.content.cc.clone(),
            reply_to: Vec::new(),
            subject: draft.content.subject.clone(),
            message_id: draft.message_id.clone(),
            date: self.now(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
            body: body_with_signature(&draft.content),
            inline_images: Vec::new(),
            attachments,
            forwarded_message: forwarded,
        })
    }

    /// Persists a draft and its copy in `Drafts`, queuing the upload.
    pub(crate) fn save_draft(&self, mut draft: Draft) -> Result<Draft, ErrorCode> {
        let account = draft.account;
        let drafts_box = self.mailbox_by_role(account, MailboxRole::Drafts)?;
        // A read-only share has no Drafts to write to: compose from one's own account instead.
        self.require(&self.record(account)?, &[drafts_box.id], |r| r.may_add_items)?;
        let raw = self.build_draft(&draft)?;
        let body = self.put_blob(account, &raw)?;
        let now = self.now();
        draft.updated_at = now;
        let id = draft.message.unwrap_or_default();
        let mut record = match draft.message.and_then(|m| self.message(account, m).ok()) {
            Some(r) => r,
            None => {
                let mut r = local_record(std::iter::once(drafts_box.id).collect(), now);
                r.id = id;
                r.keywords = [Keyword::DRAFT, Keyword::SEEN].into_iter().filter_map(|k| Keyword::new(k).ok()).collect();
                r
            }
        };
        record.subject.clone_from(&draft.content.subject);
        record.from = vec![draft.from.clone()];
        record.to.clone_from(&draft.content.to);
        record.cc.clone_from(&draft.content.cc);
        record.rfc_message_id = Some(draft.message_id.clone());
        record.has_attachment = !draft.content.attachments.is_empty() || draft.forwarded_message.is_some();
        record.size = u64::try_from(raw.len()).unwrap_or(u64::MAX);
        record.body = Some(body);
        draft.message = Some(record.id);
        // The upload reads the draft as it is when pushed: one queued upload per draft is enough.
        let superseded: Vec<StoreMutation> = self
            .blocking(|| self.store.pending_ops(account))?
            .into_iter()
            .filter(|op| matches!(op.kind, PendingOpKind::UpsertDraft { draft: d, .. } if d == draft.id))
            .map(|op| StoreMutation::CompleteOp { id: op.id })
            .collect();
        let mut txn = vec![StoreMutation::UpsertMessage { message: record }, self.draft_setting(&draft)?];
        txn.extend(superseded);
        txn.push(enqueue(self, PendingOpKind::UpsertDraft { draft: draft.id, message: id }));
        self.commit(account, txn)?;
        self.kick(account);
        Ok(draft)
    }

    /// Removes a draft and its `Drafts` copy (on the server too, through the queue).
    pub(crate) fn remove_draft_txn(&self, draft: &Draft) -> Result<Vec<StoreMutation>, ErrorCode> {
        let account = draft.account;
        let mut txn = vec![StoreMutation::RemoveSetting { key: draft_key(draft.id) }];
        if let Some(message) = draft.message {
            let refs = self.blocking(|| self.store.server_refs(account, message))?;
            if primary_ref(&refs).is_some() {
                if let Ok(mut rec) = self.message(account, message) {
                    rec.mailboxes.clear();
                    txn.push(StoreMutation::UpsertMessage { message: rec });
                }
                txn.push(enqueue(self, PendingOpKind::DeleteMessage { message }));
            } else {
                let pending = self.blocking(|| self.store.pending_ops(account))?;
                txn.extend(
                    pending
                        .iter()
                        .filter(|op| crate::messages::op_message(&op.kind) == message)
                        .map(|op| StoreMutation::CompleteOp { id: op.id }),
                );
                if self.message(account, message).is_ok() {
                    txn.push(StoreMutation::RemoveMessage { id: message });
                }
            }
        }
        Ok(txn)
    }

    /// The sending identity: inside a shared mailbox, the group's JMAP identity (Send-As).
    async fn sending_identity(&self, rec: &AccountRecord) -> Option<String> {
        rec.shared.as_ref()?;
        let backend = self.backend(rec.id).ok()?;
        let ids = backend.identities().await.ok()?;
        ids.into_iter().find(|i| i.email.same_mailbox(&rec.address)).map(|i| i.id)
    }

    /// The raw bytes of a stored message, downloading them if only metadata is kept.
    async fn raw_message(&self, account: AccountId, message: MessageId) -> Result<Vec<u8>, ErrorCode> {
        match self.cmd_load_body(account, message).await? {
            CommandResult::Body { raw } => Ok(raw),
            _ => Err(ErrorCode::NotFound { entity: EntityKind::Message }),
        }
    }

    pub(crate) async fn cmd_create_draft(&self, account: AccountId, kind: DraftKind) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let limits = ParseLimits::default();
        let mut content = DraftContent::default();
        let mut draft = Draft {
            id: DraftId::new(),
            account,
            from: rec.address.clone(),
            identity_id: self.sending_identity(&rec).await,
            content: DraftContent::default(),
            signature_edited: false,
            is_reply: false,
            forwarded_message: None,
            in_reply_to: None,
            references: Vec::new(),
            origin: None,
            message_id: new_message_id(&domain_of(&rec.address)),
            message: None,
            outbox: None,
            conflict_copy: false,
            updated_at: self.now(),
        };
        match kind {
            DraftKind::New => {}
            DraftKind::Reply { message, all } => {
                let raw = self.raw_message(account, message).await?;
                let parsed = vietmail_mime_codec::parse(&raw, &limits)?;
                let mode = if all { ReplyMode::ReplyAll } else { ReplyMode::Reply };
                let seed = reply_seed(&parsed, &own_addresses(self, &rec), mode);
                content.to = seed.to;
                content.cc = seed.cc;
                content.subject = seed.subject;
                if let Some(security) = Core::reply_security(&raw) {
                    // Encrypted original: answer encrypted, and never quote its plaintext into a
                    // draft that is stored and synchronised in the clear.
                    content.security = security;
                } else {
                    content.text = format!("\r\n\r\n{}", seed.quoted_text);
                    if parsed.html_body.is_some() {
                        content.html = Some(String::new());
                    }
                }
                draft.in_reply_to = seed.in_reply_to;
                draft.references = seed.references;
                draft.is_reply = true;
                draft.origin = Some(DraftOrigin { account, message, action: OriginAction::Answered });
            }
            DraftKind::Forward { message, as_attachment } => {
                let raw = self.raw_message(account, message).await?;
                let parsed = vietmail_mime_codec::parse(&raw, &limits)?;
                let mode = if as_attachment { ForwardMode::AsAttachment } else { ForwardMode::Inline };
                let seed = forward_seed(&raw, &parsed, mode);
                content.subject = seed.subject;
                content.text = seed.quoted_text.map(|q| format!("\r\n\r\n{q}")).unwrap_or_default();
                content.html = seed.quoted_html;
                for a in seed.attachments {
                    let blob = self.put_blob(account, &a.data)?;
                    content.attachments.push(DraftAttachment { filename: a.filename, content_type: a.content_type, blob });
                }
                for (i, img) in seed.inline_images.into_iter().enumerate() {
                    let blob = self.put_blob(account, &img.data)?;
                    content.attachments.push(DraftAttachment {
                        filename: format!("inline-{i}"),
                        content_type: img.content_type,
                        blob,
                    });
                }
                if let Some(original) = seed.forwarded_message {
                    draft.forwarded_message = Some(self.put_blob(account, &original)?);
                }
                draft.is_reply = true;
                draft.origin = Some(DraftOrigin { account, message, action: OriginAction::Forwarded });
            }
            DraftKind::FromTemplate { template } => {
                let tpl = self.message(account, template)?;
                let templates = self.mailbox_by_role(account, MailboxRole::Templates)?;
                if !tpl.mailboxes.contains(&templates.id) {
                    return Err(ErrorCode::InvalidInput { field: InputField::Draft });
                }
                let raw = self.raw_message(account, template).await?;
                let parsed = vietmail_mime_codec::parse(&raw, &limits)?;
                content.to = parsed.to;
                content.cc = parsed.cc;
                content.subject = parsed.subject.unwrap_or_default();
                content.text = parsed.text_body.unwrap_or_default();
                content.html = parsed.html_body;
                for a in parsed.attachments.into_iter().filter(|a| !a.inline) {
                    let blob = self.put_blob(account, &a.data)?;
                    content.attachments.push(DraftAttachment {
                        filename: a.filename.unwrap_or_else(|| "attachment".into()),
                        content_type: a.content_type,
                        blob,
                    });
                }
            }
        }
        content.signature = self.signature_for(account, draft.is_reply)?;
        draft.content = content;
        let draft = self.save_draft(draft)?;
        Ok(CommandResult::Draft { draft: Box::new(draft) })
    }

    pub(crate) fn cmd_update_draft(&self, account: AccountId, id: DraftId, content: DraftContent) -> Result<CommandResult, ErrorCode> {
        let mut draft = self.draft(account, id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        if content.signature != draft.content.signature {
            draft.signature_edited = true;
        }
        draft.content = content;
        let draft = self.save_draft(draft)?;
        Ok(CommandResult::Draft { draft: Box::new(draft) })
    }

    /// Changing the sending account moves the draft; an untouched signature is replaced by the
    /// new account's one.
    pub(crate) async fn cmd_change_from(&self, account: AccountId, id: DraftId, to_account: AccountId) -> Result<CommandResult, ErrorCode> {
        let old = self.draft(account, id)?;
        if old.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        if to_account == account {
            return Ok(CommandResult::Draft { draft: Box::new(old) });
        }
        let target = self.record(to_account)?;
        let mut draft = old.clone();
        draft.account = to_account;
        draft.from = target.address.clone();
        draft.identity_id = self.sending_identity(&target).await;
        draft.message = None;
        draft.conflict_copy = false;
        draft.message_id = new_message_id(&domain_of(&target.address));
        if !draft.signature_edited {
            draft.content.signature = self.signature_for(to_account, draft.is_reply)?;
        }
        // Blobs live per account partition: copy the attachments over.
        for a in &mut draft.content.attachments {
            let data = self.read_blob(account, &a.blob)?;
            a.blob = self.put_blob(to_account, &data)?;
        }
        if let Some(fwd) = &draft.forwarded_message {
            let data = self.read_blob(account, fwd)?;
            draft.forwarded_message = Some(self.put_blob(to_account, &data)?);
        }
        let draft = self.save_draft(draft)?;
        let txn = self.remove_draft_txn(&old)?;
        self.commit(account, txn)?;
        Ok(CommandResult::Draft { draft: Box::new(draft) })
    }

    pub(crate) fn cmd_discard_draft(&self, account: AccountId, id: DraftId) -> Result<CommandResult, ErrorCode> {
        let draft = self.draft(account, id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "discarded".into() });
        }
        let txn = self.remove_draft_txn(&draft)?;
        self.commit(account, txn)?;
        self.kick(account);
        Ok(CommandResult::Done)
    }

    /// Saves both signatures locally and pushes the new-message pair as the server identity's
    /// default (`Identity/set`); servers without identities keep them locally only.
    pub(crate) async fn cmd_set_signatures(&self, account: AccountId, signatures: Signatures) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        self.commit(account, vec![put_setting(SIGNATURES.into(), &signatures, Vec::new())?])?;
        let Some(default) = &signatures.new_message else { return Ok(CommandResult::SignaturesSaved { pushed: false }) };
        let Ok(backend) = self.backend(account) else { return Ok(CommandResult::SignaturesSaved { pushed: false }) };
        let identities = match backend.identities().await {
            Ok(ids) => ids,
            Err(ErrorCode::CapabilityMissing { .. }) => return Ok(CommandResult::SignaturesSaved { pushed: false }),
            Err(e) => {
                self.on_server_error(account, &e);
                return Err(e);
            }
        };
        let Some(identity) = identities.iter().find(|i| i.email.same_mailbox(&rec.address)) else {
            return Ok(CommandResult::SignaturesSaved { pushed: false });
        };
        match backend.set_signature(&identity.id, &default.text, &default.html).await {
            Ok(()) => Ok(CommandResult::SignaturesSaved { pushed: true }),
            Err(ErrorCode::CapabilityMissing { .. }) => Ok(CommandResult::SignaturesSaved { pushed: false }),
            Err(e) => {
                self.on_server_error(account, &e);
                Err(e)
            }
        }
    }

    /// Saves a template into the `Templates` folder (created on the server when missing); it
    /// syncs to other devices like a draft.
    pub(crate) async fn cmd_save_template(&self, account: AccountId, content: DraftContent) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let templates = match self.mailbox_by_role(account, MailboxRole::Templates) {
            Ok(m) => m,
            Err(_) => {
                let id = match self.mailboxes(account)?.into_iter().find(|m| m.name == "Templates" && m.parent.is_none()) {
                    Some(m) => m.id,
                    None => self.create_folder(account, "Templates", None).await?,
                };
                let mut mb = self.mailbox(account, id)?;
                mb.role = Some(MailboxRole::Templates);
                self.commit(account, vec![StoreMutation::UpsertMailbox { mailbox: mb.clone() }])?;
                mb
            }
        };
        self.require(&rec, &[templates.id], |r| r.may_add_items)?;
        let draft = Draft {
            id: DraftId::new(),
            account,
            from: rec.address.clone(),
            identity_id: None,
            content,
            signature_edited: false,
            is_reply: false,
            forwarded_message: None,
            in_reply_to: None,
            references: Vec::new(),
            origin: None,
            message_id: new_message_id(&domain_of(&rec.address)),
            message: None,
            outbox: None,
            conflict_copy: false,
            updated_at: self.now(),
        };
        let raw = self.build_draft(&draft)?;
        let mut record = local_record(std::iter::once(templates.id).collect(), self.now());
        attach_body(self, account, &mut record, &raw)?;
        let message = record.id;
        let txn = vec![
            StoreMutation::UpsertMessage { message: record },
            enqueue(self, PendingOpKind::UpsertDraft { draft: draft.id, message }),
        ];
        self.commit(account, txn)?;
        self.kick(account);
        Ok(CommandResult::Message { message })
    }
}
