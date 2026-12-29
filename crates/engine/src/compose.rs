//! Drafts, signatures and templates (compose-automation spec; email-messaging › Compose).
//!
//! A draft lives as a setting (`draft/<id>`, the editable fields) plus its RFC 5322 copy in
//! the account's `Drafts` folder, uploaded through the `pending-ops` queue like any change.

use vietmail_core_types::{
    AccountId, AccountRecord, DraftId, EmailAddress, EntityKind, ErrorCode, InputField, Keyword, LimitKind, MailboxRole,
    MessageId, Protocol, RequiredCapability,
};
use vietmail_mime_codec::{
    Attachment, Body, ForwardMode, OutgoingMessage, ParseLimits, ReplyMode, forward_seed, new_message_id, reply_seed,
};
use vietmail_ports::{BlobRef, CloudFile, LOCALE_VI_VN, PendingOpKind, SpellDiagnostic, StoreMutation};

use crate::api::{
    CloudLink, CommandResult, Draft, DraftAttachment, DraftContent, DraftKind, DraftOrigin, OriginAction, QueryResult,
    SignatureBlock, Signatures, TemplateFieldInfo, TemplateInfo,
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

/// Heading of the cloud-link block written into the message.
const LINKS_HEADING: &str = "Tệp đính kèm qua liên kết:";

/// Where the trailing top-level `<blockquote>` of `html` starts, when the HTML ends with it
/// (the quoted history of a reply written in the compose window).
fn trailing_blockquote(html: &str) -> Option<usize> {
    let lower = html.to_ascii_lowercase();
    let (mut depth, mut i) = (0usize, 0usize);
    let (mut start, mut end) = (None, None);
    while let Some(rest) = lower.get(i..) {
        let Some(at) = rest.find("<blockquote").into_iter().chain(rest.find("</blockquote")).min() else { break };
        let pos = i + at;
        if lower.get(pos..).is_some_and(|r| r.starts_with("</")) {
            depth = depth.saturating_sub(1);
            let close = lower.get(pos..).and_then(|r| r.find('>')).map_or(lower.len(), |gt| pos + gt + 1);
            if depth == 0 {
                end = Some(close);
            }
            i = close;
        } else {
            if depth == 0 {
                start = Some(pos);
                end = None;
            }
            depth += 1;
            i = pos + 1;
        }
    }
    let trimmed = html.trim_end().len();
    start.filter(|_| depth == 0 && end == Some(trimmed))
}

/// The body as sent: the user's text, the cloud links, the signature block, then the quoted
/// history of a reply or forward (signature above it, as in Gmail).
fn body_with_signature(content: &DraftContent, utc_offset_minutes: i32) -> Body {
    let sig = content.signature.as_ref().filter(|s| !s.text.is_empty() || !s.html.is_empty());
    let links = &content.cloud_links;
    let adds = sig.is_some() || !links.is_empty();
    let history = vietmail_model::compose::history_start(&content.text).filter(|_| adds);
    let new_text = history.and_then(|at| content.text.get(..at)).unwrap_or(&content.text);
    let mut text = if history.is_some() { new_text.trim_end().to_owned() } else { content.text.clone() };
    if !links.is_empty() {
        text.push_str("\r\n\r\n");
        text.push_str(LINKS_HEADING);
        for l in links {
            text.push_str(&format!("\r\n- {}: {} ({})", l.filename, l.url, link_details(l, utc_offset_minutes)));
        }
    }
    if let Some(s) = sig {
        text = format!("{text}\r\n\r\n{SIG_SEPARATOR}\r\n{}", s.text);
    }
    if let Some(quoted) = history.and_then(|at| content.text.get(at..)) {
        text.push_str("\r\n\r\n");
        text.push_str(quoted);
    }
    match &content.html {
        None => Body::Plain { text },
        Some(full) => {
            // The HTML's history: its trailing quote, or all of it when nothing new was written
            // above the quote (an untouched forward keeps the original message's HTML).
            let split = history.and_then(|_| {
                trailing_blockquote(full).or_else(|| new_text.trim().is_empty().then_some(0))
            });
            let (head, tail) = match split {
                Some(at) => (full.get(..at).unwrap_or_default(), full.get(at..)),
                None => (full.as_str(), None),
            };
            let mut html = head.to_owned();
            if !links.is_empty() {
                html.push_str(&format!("<p>{LINKS_HEADING}</p><ul>"));
                for l in links {
                    html.push_str(&format!(
                        "<li><a href=\"{}\">{}</a> ({})</li>",
                        escape_html(&l.url),
                        escape_html(&l.filename),
                        link_details(l, utc_offset_minutes)
                    ));
                }
                html.push_str("</ul>");
            }
            match sig {
                Some(s) if !s.html.is_empty() => html = format!("{html}<br><br>{SIG_SEPARATOR}<br>{}", s.html),
                Some(s) => html = format!("{html}<br><br>{SIG_SEPARATOR}<br>{}", escape_html(&s.text)),
                None => {}
            }
            if let Some(tail) = tail {
                html.push_str("<br>");
                html.push_str(tail);
            }
            Body::Rich { text, html }
        }
    }
}

/// `45 MiB, hết hạn 16/12/2026` (the date in the user's time zone), or the size alone.
fn link_details(link: &CloudLink, utc_offset_minutes: i32) -> String {
    let mib = link.size.div_ceil(1024 * 1024).max(1);
    let Some(expires_at) = link.expires_at else { return format!("{mib} MiB") };
    let d = expires_at.saturating_add_millis(i64::from(utc_offset_minutes) * 60_000).to_civil();
    format!("{mib} MiB, hết hạn {:02}/{:02}/{:04}", d.day, d.month, d.year)
}

pub(crate) fn escape_html(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\n', "<br>")
}

fn blob_size(blob: &BlobRef) -> u64 {
    match blob {
        BlobRef::Inline { bytes } => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        BlobRef::Sha256 { size, .. } => *size,
    }
}

/// A share link fit to be written into a message: `https://`, one line, no spaces.
fn is_safe_link(url: &str) -> bool {
    url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        && url.len() > 8
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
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
        // No reply signature set: replies and forwards get the new-message one.
        Ok(if is_reply { s.reply_forward.or(s.new_message) } else { s.new_message })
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
            reply_to: draft.content.reply_to.clone(),
            subject: draft.content.subject.clone(),
            message_id: draft.message_id.clone(),
            date: self.now(),
            in_reply_to: draft.in_reply_to.clone(),
            references: draft.references.clone(),
            body: body_with_signature(&draft.content, self.config.utc_offset_minutes),
            inline_images: Vec::new(),
            attachments,
            forwarded_message: forwarded,
            calendar: draft
                .calendar_reply
                .as_ref()
                .map(|c| vietmail_mime_codec::CalendarBody { method: c.method.clone(), text: c.text.clone() }),
            disposition_notification_to: draft.content.request_read_receipt.then(|| draft.from.clone()),
            disposition_report: draft.read_receipt.as_ref().map(|r| vietmail_mime_codec::DispositionReport {
                final_recipient: r.final_recipient.clone(),
                original_message_id: r.original_message_id.clone(),
            }),
        })
    }

    /// The RFC 5322 bytes of the message actually sent. It carries its own `Message-ID`, never
    /// the one of the copies uploaded to `Drafts`: Gmail merges messages sharing a `Message-ID`,
    /// so the sent copy would fold into the draft (no `Sent` entry, and removing the draft
    /// afterwards would take the sent message with it).
    pub(crate) fn build_outgoing(&self, draft: &Draft) -> Result<Vec<u8>, ErrorCode> {
        let mut sent = draft.clone();
        sent.message_id = new_message_id(&domain_of(&draft.from));
        self.build_draft(&sent)
    }

    /// Persists a draft and its copy in `Drafts`, queuing the upload and waking sync.
    pub(crate) fn save_draft(&self, draft: Draft) -> Result<Draft, ErrorCode> {
        self.save_draft_with_kick(draft, true)
    }

    /// Persists a draft and its copy in `Drafts`, queuing the upload; wakes sync only when `kick`.
    fn save_draft_with_kick(&self, mut draft: Draft, kick: bool) -> Result<Draft, ErrorCode> {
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
        if kick {
            self.kick(account);
        }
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
    pub(crate) async fn raw_message(&self, account: AccountId, message: MessageId) -> Result<Vec<u8>, ErrorCode> {
        match self.cmd_load_body(account, message).await? {
            CommandResult::Body { raw } => Ok(raw),
            _ => Err(ErrorCode::NotFound { entity: EntityKind::Message }),
        }
    }

    pub(crate) async fn cmd_create_draft(&self, account: AccountId, kind: DraftKind, by_agent: bool) -> Result<CommandResult, ErrorCode> {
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
            created_by_agent: by_agent,
            calendar_reply: None,
            read_receipt: None,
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
            DraftKind::StudentTemplate { template, fields } => {
                let tpl = vietmail_model::student_template(&template)
                    .ok_or(ErrorCode::InvalidInput { field: InputField::Draft })?;
                let (subject, body) = tpl.render(&fields)?;
                content.subject = subject;
                content.text = body.replace('\n', "\r\n");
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
        let draft = self.save_draft_with_kick(draft, by_agent)?;
        Ok(CommandResult::Draft { draft: Box::new(draft) })
    }

    pub(crate) fn cmd_update_draft(&self, account: AccountId, id: DraftId, content: DraftContent) -> Result<CommandResult, ErrorCode> {
        self.update_draft(account, id, content, true)
    }

    pub(crate) fn update_draft(
        &self,
        account: AccountId,
        id: DraftId,
        content: DraftContent,
        kick: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let mut draft = self.draft(account, id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        if content.signature != draft.content.signature {
            draft.signature_edited = true;
        }
        draft.content = content;
        let draft = self.save_draft_with_kick(draft, kick)?;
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
        let queued = txn.iter().any(|m| matches!(m, StoreMutation::EnqueueOp { .. }));
        self.commit(account, txn)?;
        if queued {
            self.kick(account);
        }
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

    /// Uploads the largest attachments until the rest weigh no more than the threshold; they
    /// become cloud links. All uploads succeed or the draft stays unchanged.
    pub(crate) async fn cmd_convert_attachments_to_links(&self, account: AccountId, id: DraftId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let draft = self.draft(account, id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        let (Some(limit), Some(uploader)) = (rec.capabilities.cloud_upload_limit, self.cloud_uploader.clone()) else {
            return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::CloudUpload });
        };
        let mut by_size: Vec<&DraftAttachment> = draft.content.attachments.iter().collect();
        by_size.sort_by_key(|a| std::cmp::Reverse(blob_size(&a.blob)));
        let mut total: u64 = by_size.iter().map(|a| blob_size(&a.blob)).sum();
        let mut chosen = Vec::new();
        for a in by_size {
            if total <= self.config.cloud_link_threshold {
                break;
            }
            let size = blob_size(&a.blob);
            if size > limit {
                return Err(ErrorCode::LimitExceeded { limit: LimitKind::AttachmentSize });
            }
            total -= size;
            chosen.push(a.clone());
        }
        if chosen.is_empty() {
            return Ok(CommandResult::Draft { draft: Box::new(draft) });
        }
        let mut links = Vec::with_capacity(chosen.len());
        for a in &chosen {
            let file = CloudFile {
                filename: a.filename.clone(),
                content_type: a.content_type.clone(),
                data: self.read_blob(account, &a.blob)?,
            };
            let shared = uploader.upload(account, file).await?;
            if !is_safe_link(&shared.url) {
                return Err(ErrorCode::ProtocolViolation { protocol: Protocol::Http });
            }
            links.push(CloudLink {
                filename: a.filename.clone(),
                size: blob_size(&a.blob),
                url: shared.url,
                expires_at: Some(shared.expires_at),
            });
        }
        // The draft may have been edited during the uploads: apply the change to its latest state.
        let mut draft = self.draft(account, id)?;
        if draft.outbox.is_some() {
            return Err(ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() });
        }
        for (a, link) in chosen.iter().zip(links) {
            if let Some(pos) = draft.content.attachments.iter().position(|x| x == a) {
                draft.content.attachments.remove(pos);
                draft.content.cloud_links.push(link);
            }
        }
        let draft = self.save_draft(draft)?;
        Ok(CommandResult::Draft { draft: Box::new(draft) })
    }

    pub(crate) fn query_student_templates() -> QueryResult {
        let templates = vietmail_model::STUDENT_TEMPLATES
            .iter()
            .map(|t| TemplateInfo {
                id: t.id.to_owned(),
                name: t.name.to_owned(),
                fields: t
                    .fields
                    .iter()
                    .map(|f| TemplateFieldInfo {
                        id: f.id.to_owned(),
                        label: f.label.to_owned(),
                        default: f.default.map(str::to_owned),
                    })
                    .collect(),
            })
            .collect();
        QueryResult::StudentTemplates { templates }
    }

    /// Runs the spell checker on the subject and the plain text; spans outside the text are dropped.
    /// Real words in the wrong place, which it does not look for, are added.
    pub(crate) fn query_spell_check(&self, account: AccountId, id: DraftId) -> Result<QueryResult, ErrorCode> {
        let draft = self.draft(account, id)?;
        let checker = self
            .spell_checker
            .clone()
            .ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::SpellChecker })?;
        let check = |text: &str| -> Result<Vec<SpellDiagnostic>, ErrorCode> {
            let mut found: Vec<SpellDiagnostic> = self
                .blocking(|| checker.check(text, LOCALE_VI_VN))?
                .into_iter()
                .filter(|d| {
                    d.span.start <= d.span.end
                        && text.is_char_boundary(d.span.start)
                        && text.is_char_boundary(d.span.end)
                })
                .collect();
            let misused: Vec<_> = vietmail_model::misused_words(text)
                .into_iter()
                .filter(|m| !found.iter().any(|d| d.span.start < m.span.end && m.span.start < d.span.end))
                .collect();
            // The checker's own order stays: it may rank findings on the same words.
            for m in misused {
                let at = found.iter().position(|d| d.span.start > m.span.start).unwrap_or(found.len());
                found.insert(at, m);
            }
            Ok(found)
        };
        Ok(QueryResult::SpellCheck { subject: check(&draft.content.subject)?, body: check(&draft.content.text)? })
    }

    pub(crate) fn query_salutation(&self, account: AccountId, id: DraftId) -> Result<QueryResult, ErrorCode> {
        let draft = self.draft(account, id)?;
        let signature = draft.content.signature.as_ref().map(|s| s.text.as_str()).unwrap_or_default();
        Ok(QueryResult::Salutation { missing: vietmail_model::missing_salutation_parts(&draft.content.text, signature) })
    }

    /// Saves a template into the `Templates` folder (created on the server when missing); it
    /// syncs to other devices like a draft. An account without a connected server keeps the
    /// folder and the template on this device. The signature is not part of a template: a
    /// draft made from it receives the sending account's signature like any new message.
    pub(crate) async fn cmd_save_template(&self, account: AccountId, mut content: DraftContent) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        content.signature = None;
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
            created_by_agent: false,
            calendar_reply: None,
            read_receipt: None,
        };
        let raw = self.build_draft(&draft)?;
        let mut record = local_record(std::iter::once(templates.id).collect(), self.now());
        attach_body(self, account, &mut record, &raw)?;
        let message = record.id;
        let mut txn = vec![StoreMutation::UpsertMessage { message: record }];
        // A folder that exists only on this device has nothing to upload to.
        if templates.server.is_some() {
            txn.push(enqueue(self, PendingOpKind::UpsertDraft { draft: draft.id, message }));
        }
        self.commit(account, txn)?;
        self.kick(account);
        Ok(CommandResult::Message { message })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(text: &str, html: Option<&str>, sig: Option<&str>) -> DraftContent {
        DraftContent {
            text: text.into(),
            html: html.map(Into::into),
            signature: sig.map(|s| SignatureBlock { text: s.into(), html: String::new() }),
            ..DraftContent::default()
        }
    }

    #[test]
    fn the_signature_goes_above_a_reply_quote_and_after_new_text_otherwise() {
        let reply = content("Đã nhận.\r\n\r\n> Họp lúc 9h\n> Thân\n", None, Some("Nam Trần"));
        assert_eq!(
            body_with_signature(&reply, 420),
            Body::Plain { text: "Đã nhận.\r\n\r\n-- \r\nNam Trần\r\n\r\n> Họp lúc 9h\n> Thân\n".into() }
        );
        // Nothing typed yet: the signature still sits above the quote.
        let empty = content("\r\n\r\n> Họp lúc 9h\n", None, Some("Nam"));
        assert_eq!(body_with_signature(&empty, 420), Body::Plain { text: "\r\n\r\n-- \r\nNam\r\n\r\n> Họp lúc 9h\n".into() });
        // A new message, and a reply without a signature, are unchanged.
        let new = content("Chào anh", None, Some("Nam"));
        assert_eq!(body_with_signature(&new, 420), Body::Plain { text: "Chào anh\r\n\r\n-- \r\nNam".into() });
        let bare = content("Ok\r\n\r\n> x\n", None, None);
        assert_eq!(body_with_signature(&bare, 420), Body::Plain { text: "Ok\r\n\r\n> x\n".into() });
    }

    #[test]
    fn the_html_signature_goes_before_the_trailing_quote_or_an_untouched_forward() {
        let reply = content(
            "Đã nhận.\n\n> Họp\n",
            Some("<p>Đã nhận.</p><blockquote>Họp<blockquote>cũ</blockquote></blockquote>"),
            Some("Nam"),
        );
        let Body::Rich { html, .. } = body_with_signature(&reply, 420) else { panic!() };
        assert_eq!(html, "<p>Đã nhận.</p><br><br>-- <br>Nam<br><blockquote>Họp<blockquote>cũ</blockquote></blockquote>");
        // A quote in the middle of the HTML is not history: the signature is appended.
        let mid = content("A\n> b\nC", Some("<p>A</p><blockquote>b</blockquote><p>C</p>"), Some("Nam"));
        let Body::Rich { html, .. } = body_with_signature(&mid, 420) else { panic!() };
        assert!(html.ends_with("<p>C</p><br><br>-- <br>Nam"), "{html}");
        // An untouched inline forward: nothing new above the quote, the original HTML follows.
        let fwd = content("\r\n\r\n> gốc\n", Some("<div>gốc</div>"), Some("Nam"));
        let Body::Rich { html, .. } = body_with_signature(&fwd, 420) else { panic!() };
        assert_eq!(html, "<br><br>-- <br>Nam<br><div>gốc</div>");
    }
}
