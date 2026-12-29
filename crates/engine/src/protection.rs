//! Triage and protection (email-messaging, spam-phishing-defense specs): pin, archive, the
//! one-button spam / phishing report, the account's sender-checking policy, the warnings shown
//! with a message, and safe unsubscribing.

use vietmail_core_types::{
    AccountId, AuthWarning, EmailAddress, ErrorCode, InputField, Keyword, LabelModel, MailboxId, MailboxRole, MessageId,
    PhishingWarning, RequiredCapability, UnsubscribeBlock,
};
use vietmail_model::{KnownCorrespondents, OrganizationDomains, analyze_message, evaluate_authentication_results};
use vietmail_ports::{MessageRecord, PendingOpKind};

use crate::api::{CommandResult, DomainEvent, DraftContent, DraftKind, ReportKind, SecurityPolicy, UnsubscribeOption};
use crate::core::{Core, put_setting};

/// Setting key: the account's [`SecurityPolicy`].
const SECURITY_POLICY: &str = "security_policy";
/// The folder created for archiving when the server has none.
const ARCHIVE_FOLDER: &str = "Archive";

fn keyword(k: &str) -> Result<Keyword, ErrorCode> {
    Keyword::new(k)
}

/// What the engine works out about a message while it is read.
pub(crate) struct Assessment {
    pub suspicious: bool,
    pub warnings: Vec<PhishingWarning>,
    pub auth_warnings: Vec<AuthWarning>,
    pub unsubscribe: Option<UnsubscribeOption>,
}

impl Core {
    pub(crate) fn cmd_set_pinned(&self, account: AccountId, message: MessageId, pinned: bool) -> Result<CommandResult, ErrorCode> {
        self.cmd_set_keyword(account, message, keyword(Keyword::PINNED)?, pinned)
    }

    pub(crate) async fn cmd_archive(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let inbox = self.mailbox_by_role(account, MailboxRole::Inbox)?;
        if !msg.mailboxes.contains(&inbox.id) {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        self.require(&rec, &[inbox.id], |r| r.may_remove_items)?;
        // Gmail: every message already lives in All Mail; archiving only drops the Inbox label.
        let add = match rec.capabilities.label_model {
            LabelModel::GmailLabels => Vec::new(),
            LabelModel::JmapMultiMailbox | LabelModel::ImapKeywords => vec![self.archive_mailbox(account).await?],
        };
        self.require(&rec, &add, |r| r.may_add_items)?;
        self.queue(account, msg, vec![PendingOpKind::PatchMailboxes { message, add, remove: vec![inbox.id] }])?;
        Ok(CommandResult::Done)
    }

    /// Undoes [`Self::cmd_archive`]: the message goes back into Inbox (out of the Archive folder
    /// where there is one; on Gmail the Inbox label comes back). Already in Inbox: nothing to do.
    pub(crate) fn cmd_unarchive(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let inbox = self.mailbox_by_role(account, MailboxRole::Inbox)?;
        if msg.mailboxes.contains(&inbox.id) {
            return Ok(CommandResult::Done);
        }
        let remove: Vec<MailboxId> = match rec.capabilities.label_model {
            LabelModel::GmailLabels => Vec::new(),
            LabelModel::JmapMultiMailbox | LabelModel::ImapKeywords => {
                let all = self.mailboxes(account)?;
                let archive = all.iter().find(|m| m.role == Some(MailboxRole::Archive)).or_else(|| {
                    all.iter().find(|m| {
                        m.role.is_none() && m.parent.is_none() && m.name.eq_ignore_ascii_case(ARCHIVE_FOLDER)
                    })
                });
                archive.map(|m| m.id).filter(|id| msg.mailboxes.contains(id)).into_iter().collect()
            }
        };
        self.require(&rec, &[inbox.id], |r| r.may_add_items)?;
        self.require(&rec, &remove, |r| r.may_remove_items)?;
        self.queue(account, msg, vec![PendingOpKind::PatchMailboxes { message, add: vec![inbox.id], remove }])?;
        Ok(CommandResult::Done)
    }

    /// The server's Archive folder, else a top-level `Archive` folder, created when missing.
    async fn archive_mailbox(&self, account: AccountId) -> Result<MailboxId, ErrorCode> {
        let all = self.mailboxes(account)?;
        let existing = all.iter().find(|m| m.role == Some(MailboxRole::Archive)).or_else(|| {
            all.iter().find(|m| m.role.is_none() && m.parent.is_none() && m.name.eq_ignore_ascii_case(ARCHIVE_FOLDER))
        });
        match existing {
            Some(m) => Ok(m.id),
            None => self.create_folder(account, ARCHIVE_FOLDER, None).await,
        }
    }

    pub(crate) fn cmd_report(&self, account: AccountId, message: MessageId, kind: ReportKind) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let junk = self.mailbox_by_role(account, MailboxRole::Junk)?;
        let current: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &current, |r| r.may_set_keywords)?;
        let (junk_kw, notjunk_kw) = (keyword(Keyword::JUNK)?, keyword(Keyword::NOTJUNK)?);
        let mut ops = vec![PendingOpKind::SetKeyword { message, keyword: junk_kw }];
        if msg.keywords.contains(&notjunk_kw) {
            ops.push(PendingOpKind::UnsetKeyword { message, keyword: notjunk_kw });
        }
        if !msg.mailboxes.contains(&junk.id) {
            // Out of every folder / label: a reported message lives in Junk only.
            self.require(&rec, &current, |r| r.may_remove_items)?;
            self.require(&rec, &[junk.id], |r| r.may_add_items)?;
            ops.push(PendingOpKind::PatchMailboxes { message, add: vec![junk.id], remove: current });
        }
        self.queue(account, msg, ops)?;
        self.emit(DomainEvent::MessageReported { account, message, kind });
        Ok(CommandResult::Done)
    }

    /// Undo of [`Self::cmd_report`]: `$junk` off, `$notjunk` back when the message had it, and
    /// the message back in `mailboxes` and out of `Junk` (unless it was there before).
    pub(crate) fn cmd_unreport(
        &self,
        account: AccountId,
        message: MessageId,
        mailboxes: &[MailboxId],
        notjunk: bool,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        if mailboxes.is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        for &mailbox in mailboxes {
            self.mailbox(account, mailbox)?;
        }
        let junk = self.mailbox_by_role(account, MailboxRole::Junk)?;
        let current: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &current, |r| r.may_set_keywords)?;
        let (junk_kw, notjunk_kw) = (keyword(Keyword::JUNK)?, keyword(Keyword::NOTJUNK)?);
        let mut ops = Vec::new();
        if msg.keywords.contains(&junk_kw) {
            ops.push(PendingOpKind::UnsetKeyword { message, keyword: junk_kw });
        }
        if notjunk && !msg.keywords.contains(&notjunk_kw) {
            ops.push(PendingOpKind::SetKeyword { message, keyword: notjunk_kw });
        }
        let add: Vec<MailboxId> = mailboxes.iter().copied().filter(|m| !msg.mailboxes.contains(m)).collect();
        let remove: Vec<MailboxId> =
            Some(junk.id).filter(|j| msg.mailboxes.contains(j) && !mailboxes.contains(j)).into_iter().collect();
        if !add.is_empty() || !remove.is_empty() {
            self.require(&rec, &add, |r| r.may_add_items)?;
            self.require(&rec, &remove, |r| r.may_remove_items)?;
            ops.push(PendingOpKind::PatchMailboxes { message, add, remove });
        }
        if !ops.is_empty() {
            self.queue(account, msg, ops)?;
        }
        Ok(CommandResult::Done)
    }

    /// The opposite of [`Self::cmd_report`] for spam: the message is good mail, back in Inbox.
    pub(crate) fn cmd_not_junk(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let msg = self.message(account, message)?;
        let current: Vec<MailboxId> = msg.mailboxes.iter().copied().collect();
        self.require(&rec, &current, |r| r.may_set_keywords)?;
        let (junk_kw, notjunk_kw) = (keyword(Keyword::JUNK)?, keyword(Keyword::NOTJUNK)?);
        let mut ops = vec![PendingOpKind::SetKeyword { message, keyword: notjunk_kw }];
        if msg.keywords.contains(&junk_kw) {
            ops.push(PendingOpKind::UnsetKeyword { message, keyword: junk_kw });
        }
        let junk = self.mailbox_by_role(account, MailboxRole::Junk)?;
        if msg.mailboxes.contains(&junk.id) {
            let inbox = self.mailbox_by_role(account, MailboxRole::Inbox)?;
            self.require(&rec, &[junk.id], |r| r.may_remove_items)?;
            self.require(&rec, &[inbox.id], |r| r.may_add_items)?;
            ops.push(PendingOpKind::PatchMailboxes { message, add: vec![inbox.id], remove: vec![junk.id] });
        }
        self.queue(account, msg, ops)?;
        Ok(CommandResult::Done)
    }

    /// The account's policy before applying any defaults.
    fn stored_policy(&self, account: AccountId) -> Result<SecurityPolicy, ErrorCode> {
        Ok(self.setting(account, SECURITY_POLICY)?.unwrap_or_default())
    }

    /// Personal Gmail has no implicit organisation for sender labels.
    pub(crate) fn sender_policy(&self, account: AccountId) -> Result<SecurityPolicy, ErrorCode> {
        let (mut policy, personal) = self.resolved_policy(account)?;
        if personal {
            policy.organization_domains.clear();
        }
        Ok(policy)
    }

    /// Calendar, forwarding and vacation retain the account-domain default.
    pub(crate) fn security_policy(&self, account: AccountId) -> Result<SecurityPolicy, ErrorCode> {
        Ok(self.resolved_policy(account)?.0)
    }

    /// The effective policy and whether its domain is a personal Gmail default.
    fn resolved_policy(&self, account: AccountId) -> Result<(SecurityPolicy, bool), ErrorCode> {
        let mut policy = self.stored_policy(account)?;
        if policy.organization_domains.is_empty() && let Some(domain) = self.record(account)?.address.domain() {
            let personal = matches!(domain.as_str(), "gmail.com" | "googlemail.com");
            policy.organization_domains.push(domain);
            return Ok((policy, personal));
        }
        Ok((policy, false))
    }

    pub(crate) fn cmd_set_security_policy(&self, account: AccountId, policy: SecurityPolicy) -> Result<CommandResult, ErrorCode> {
        self.record(account)?;
        if policy.organization_domains.iter().any(|d| OrganizationDomains::new([d]).is_empty()) {
            return Err(ErrorCode::InvalidInput { field: InputField::Address });
        }
        // Stored in ASCII form, each once.
        let organization_domains = OrganizationDomains::new(&policy.organization_domains).as_slice().to_vec();
        let authserv_id = policy.authserv_id.map(|a| a.trim().to_ascii_lowercase()).filter(|a| !a.is_empty());
        let stored = SecurityPolicy { organization_domains, authserv_id, remote_images: policy.remote_images };
        self.commit(account, vec![put_setting(SECURITY_POLICY.into(), &stored, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    /// Whether a message is in Junk or was reported as junk: no images, no unsubscribing.
    pub(crate) fn is_junk(&self, account: AccountId, record: &MessageRecord) -> Result<bool, ErrorCode> {
        let in_junk = self.mailbox_by_role(account, MailboxRole::Junk).is_ok_and(|j| record.mailboxes.contains(&j.id));
        Ok(in_junk || record.keywords.contains(&keyword(Keyword::JUNK)?))
    }

    /// The people the user wrote to (`Sent`) and the senders of `Inbox`, except `own`.
    fn learn_correspondents(
        &self,
        account: AccountId,
        own: &EmailAddress,
        known: &mut KnownCorrespondents,
    ) -> Result<(), ErrorCode> {
        if let Ok(sent) = self.mailbox_by_role(account, MailboxRole::Sent) {
            for m in self.messages_in(account, sent.id)? {
                m.to.iter().chain(&m.cc).filter(|a| !a.same_mailbox(own)).for_each(|a| known.add_correspondent(a));
            }
        }
        if let Ok(inbox) = self.mailbox_by_role(account, MailboxRole::Inbox) {
            for m in self.messages_in(account, inbox.id)? {
                m.from.iter().for_each(|a| known.add_sender(a));
            }
        }
        Ok(())
    }

    /// Sender, link and authentication warnings, and the unsubscribe option, of a message.
    pub(crate) fn assess(
        &self,
        account: AccountId,
        record: &MessageRecord,
        raw: &[u8],
        blocks: &[vietmail_core_types::DisplayBlock],
    ) -> Result<Assessment, ErrorCode> {
        let (policy, personal) = self.resolved_policy(account)?;
        let org = OrganizationDomains::new(&policy.organization_domains);
        // Look-alikes of the organisation's own domains are the ones worth catching first.
        let mut known = KnownCorrespondents::new();
        for d in org.as_slice() {
            known.add_domain(d);
        }
        let own = self.record(account)?.address;
        if record.from.first().is_some_and(|from| !from.same_mailbox(&own)) {
            self.learn_correspondents(account, &own, &mut known)?;
        }
        let mut warnings = record.from.first().map(|from| analyze_message(from, blocks, &org, &known)).unwrap_or_default();
        let auth_warnings = match &policy.authserv_id {
            Some(id) => {
                let headers = vietmail_mime_codec::header_values(raw, "Authentication-Results");
                let refs: Vec<&str> = headers.iter().map(String::as_str).collect();
                evaluate_authentication_results(&refs, id).warnings
            }
            None => Vec::new(),
        };
        let unsubscribe = self.unsubscribe_option(account, record, raw, &auth_warnings)?.ok();
        // Invitation approval still sees the original findings, even when a label is hidden.
        let suspicious = !warnings.is_empty() || !auth_warnings.is_empty();
        if personal {
            warnings.retain(|w| !matches!(w, PhishingWarning::ExternalSender { .. }));
        }
        Ok(Assessment { suspicious, warnings, auth_warnings, unsubscribe })
    }

    /// The unsubscribe option of a message, or why there is none.
    fn unsubscribe_option(
        &self,
        account: AccountId,
        record: &MessageRecord,
        raw: &[u8],
        auth_warnings: &[AuthWarning],
    ) -> Result<Result<UnsubscribeOption, UnsubscribeBlock>, ErrorCode> {
        if self.is_junk(account, record)? {
            return Ok(Err(UnsubscribeBlock::InJunk));
        }
        if auth_warnings.contains(&AuthWarning::DmarcFail) {
            return Ok(Err(UnsubscribeBlock::DmarcFail));
        }
        let Some(list) = vietmail_mime_codec::list_unsubscribe(raw) else { return Ok(Err(UnsubscribeBlock::NotOffered)) };
        let option = match (list.one_click && self.unsubscribe.is_some(), list.https, list.mailto) {
            (true, Some(url), _) => UnsubscribeOption::OneClick { url },
            (_, _, Some(uri)) if vietmail_mime_codec::parse_mailto(&uri).is_some() => UnsubscribeOption::Mailto { uri },
            _ => return Ok(Err(UnsubscribeBlock::NotOffered)),
        };
        Ok(Ok(option))
    }

    pub(crate) async fn cmd_unsubscribe(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let raw = match self.cmd_load_body(account, message).await? {
            CommandResult::Body { raw } => raw,
            _ => return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Message }),
        };
        let record = self.message(account, message)?;
        let auth_warnings = self.assess(account, &record, &raw, &[])?.auth_warnings;
        let option = self
            .unsubscribe_option(account, &record, &raw, &auth_warnings)?
            .map_err(|reason| ErrorCode::UnsubscribeUnavailable { reason })?;
        match option {
            UnsubscribeOption::OneClick { url } => {
                let client = self
                    .unsubscribe
                    .clone()
                    .ok_or(ErrorCode::CapabilityMissing { capability: RequiredCapability::OneClickUnsubscribe })?;
                client.one_click(&url).await?;
                Ok(CommandResult::Done)
            }
            UnsubscribeOption::Mailto { uri } => {
                let mailto = vietmail_mime_codec::parse_mailto(&uri)
                    .ok_or(ErrorCode::UnsubscribeUnavailable { reason: UnsubscribeBlock::NotOffered })?;
                let CommandResult::Draft { draft } = self.cmd_create_draft(account, DraftKind::New, false).await? else {
                    return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Draft });
                };
                let content = DraftContent {
                    to: mailto.to.iter().map(EmailAddress::new).collect(),
                    subject: mailto.subject.unwrap_or_else(|| "unsubscribe".to_owned()),
                    text: mailto.body.unwrap_or_default(),
                    ..draft.content.clone()
                };
                self.cmd_update_draft(account, draft.id, content)
            }
        }
    }
}
