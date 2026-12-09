//! VietSoft Suite integrations (suite-integrations spec): meeting invitations read from mail and
//! answered through the outbox (iMIP, RFC 6047), the `VietCalendar` hand-off, and attachments
//! saved, or opened in VietWord / VietCell / VietSlide / VietPDF.
//!
//! Nothing reaches the calendar when an invitation arrives: only an explicit answer (or the
//! removal of a cancelled event) hands it over. A malformed or oversize `.ics` is simply not an
//! invitation; the message still displays.

use std::path::Path;

use vietmail_core_types::{
    AccountId, Calendar, CalendarEvent, EmailAddress, EntityKind, ErrorCode, InputField, ItipMethod, MailboxRole,
    MessageId, RequiredCapability, RsvpResponse, SafeFileName,
};
use vietmail_mime_codec::{AttachmentPart, ParseLimits};
use vietmail_model::ical::{parse_calendar, rsvp_reply};
use vietmail_model::{OrganizationDomains, check_external_sender};
use vietmail_ports::{CalendarAction, CalendarHandoff, MessageRecord};

use crate::api::{
    AttachmentView, CalendarReply, CalendarSync, CommandResult, DraftKind, DraftOrigin, EInvoiceView, InvitationApproval,
    InvitationView, OriginAction, QueryResult, ReportFormat, SendSchedule,
};
use crate::core::{Core, put_setting};
use crate::messages::own_addresses;

/// Setting key prefix: the answer the user sent to the invitation of a message.
const ANSWERED_PREFIX: &str = "invitation/";

fn answered_key(message: MessageId) -> String {
    format!("{ANSWERED_PREFIX}{message}")
}

fn invalid_calendar() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::Calendar }
}

fn missing(capability: RequiredCapability) -> ErrorCode {
    ErrorCode::CapabilityMissing { capability }
}

/// The first invitation (`REQUEST`) or cancellation (`CANCEL`) of a message, with its main
/// event: the series or single event, else the one occurrence it is about.
fn find_invitation(raw: &[u8]) -> Option<(ItipMethod, CalendarEvent)> {
    vietmail_mime_codec::calendar_parts(raw, &ParseLimits::default()).iter().find_map(|part| {
        let Calendar { method, mut events } = parse_calendar(part).ok()?;
        let method = method.filter(|m| matches!(m, ItipMethod::Request | ItipMethod::Cancel))?;
        let at = events.iter().position(|e| e.recurrence_id.is_none()).unwrap_or(0);
        (at < events.len()).then(|| (method, events.swap_remove(at)))
    })
}

/// The files attached to a message, in order: inline images and the calendar alternative of an
/// invitation are not attachments.
fn attached_files(raw: &[u8]) -> Vec<AttachmentPart> {
    vietmail_mime_codec::parse(raw, &ParseLimits::default())
        .map(|p| {
            p.attachments
                .into_iter()
                .filter(|a| !a.inline && !(a.filename.is_none() && a.content_type == "text/calendar"))
                .collect()
        })
        .unwrap_or_default()
}

fn file_name(part: &AttachmentPart) -> SafeFileName {
    SafeFileName::sanitize(part.filename.as_deref().unwrap_or("attachment"))
}

fn attachment_view(index: usize, part: &AttachmentPart) -> AttachmentView {
    let name = file_name(part);
    let (blocked, suite_app) = match vietmail_link::suite_app_to_open(name.as_str(), &part.data) {
        Ok(app) => (None, Some(app)),
        Err(ErrorCode::DangerousAttachmentBlocked { reason }) => (Some(reason), None),
        Err(_) => (None, None),
    };
    AttachmentView {
        index: u32::try_from(index).unwrap_or(u32::MAX),
        name,
        size: u64::try_from(part.data.len()).unwrap_or(u64::MAX),
        content_type: part.content_type.clone(),
        blocked,
        suite_app,
    }
}

/// Subject prefix and body line of an RSVP reply.
const fn reply_wording(response: RsvpResponse) -> (&'static str, &'static str) {
    match response {
        RsvpResponse::Accepted => ("Đã chấp nhận:", "Tôi đã chấp nhận lời mời họp."),
        RsvpResponse::Declined => ("Đã từ chối:", "Tôi đã từ chối lời mời họp."),
        RsvpResponse::Tentative => ("Dự định:", "Tôi dự định tham dự cuộc họp."),
    }
}

impl Core {
    /// The invitation of a message being read (unencrypted messages only).
    pub(crate) fn invitation(
        &self,
        account: AccountId,
        record: &MessageRecord,
        raw: &[u8],
        suspicious: bool,
    ) -> Result<Option<InvitationView>, ErrorCode> {
        if record.encrypted {
            return Ok(None);
        }
        let Some((method, event)) = find_invitation(raw) else { return Ok(None) };
        let rec = self.record(account)?;
        let own = own_addresses(self, &rec);
        let is_me = |a: &EmailAddress| own.iter().any(|o| o.same_mailbox(a));
        let my_status = event.attendees.iter().find(|a| is_me(&a.address)).map(|a| a.partstat);
        let can_respond = method == ItipMethod::Request && event.organizer.as_ref().is_some_and(|o| !is_me(o));
        let approval = self.invitation_approval(account, event.organizer.as_ref(), suspicious)?;
        let answered = self.setting(account, &answered_key(record.id))?;
        Ok(Some(InvitationView { method, event, approval, my_status, answered, can_respond }))
    }

    /// Trusted: the user wrote to the organiser before, or the organiser is inside the
    /// organisation and nothing about the message is suspicious. Anyone else waits for approval.
    fn invitation_approval(
        &self,
        account: AccountId,
        organizer: Option<&EmailAddress>,
        suspicious: bool,
    ) -> Result<InvitationApproval, ErrorCode> {
        let Some(organizer) = organizer else { return Ok(InvitationApproval::PendingApproval) };
        if self.has_written_to(account, organizer)? {
            return Ok(InvitationApproval::Trusted);
        }
        let policy = self.security_policy(account)?;
        let org = OrganizationDomains::new(&policy.organization_domains);
        let internal = organizer.domain().is_some() && check_external_sender(organizer, &org).is_none();
        Ok(if internal && !suspicious { InvitationApproval::Trusted } else { InvitationApproval::PendingApproval })
    }

    /// Whether a message of the account's `Sent` folder went to `who`.
    fn has_written_to(&self, account: AccountId, who: &EmailAddress) -> Result<bool, ErrorCode> {
        let Ok(sent) = self.mailbox_by_role(account, MailboxRole::Sent) else { return Ok(false) };
        Ok(self.messages_in(account, sent.id)?.iter().any(|m| m.to.iter().chain(&m.cc).any(|a| a.same_mailbox(who))))
    }

    fn hand_to_calendar(&self, handoff: &CalendarHandoff) -> CalendarSync {
        match &self.calendar_bridge {
            None => CalendarSync::Missing,
            Some(bridge) => match self.blocking(|| bridge.deliver(handoff)) {
                Ok(()) => CalendarSync::Synced,
                Err(error) => CalendarSync::Failed { error },
            },
        }
    }

    pub(crate) async fn cmd_respond_to_invitation(
        &self,
        account: AccountId,
        message: MessageId,
        response: RsvpResponse,
    ) -> Result<CommandResult, ErrorCode> {
        let rec = self.record(account)?;
        let record = self.message(account, message)?;
        if record.encrypted {
            return Err(invalid_calendar());
        }
        let raw = self.raw_message(account, message).await?;
        let (method, mut event) = find_invitation(&raw).ok_or_else(invalid_calendar)?;
        let own = own_addresses(self, &rec);
        let is_me = |a: &EmailAddress| own.iter().any(|o| o.same_mailbox(a));
        let organizer = event.organizer.clone().filter(|o| !is_me(o));
        let (ItipMethod::Request, Some(organizer)) = (method, organizer) else { return Err(invalid_calendar()) };

        // Answer as the address the organiser invited (else the account's own).
        let invited = event.attendees.iter().find(|a| is_me(&a.address)).map(|a| a.address.clone());
        let me = invited.map_or_else(
            || rec.address.clone(),
            |a| EmailAddress { name: a.name.or_else(|| rec.address.name.clone()), addr: a.addr },
        );
        let text = rsvp_reply(&event, &me, response, self.now());

        let CommandResult::Draft { draft } = self.cmd_create_draft(account, DraftKind::New, false).await? else {
            return Err(ErrorCode::NotFound { entity: EntityKind::Draft });
        };
        let mut draft = *draft;
        let (prefix, line) = reply_wording(response);
        draft.content.to = vec![organizer];
        draft.content.cc.clear();
        draft.content.subject = format!("{prefix} {}", event.summary).trim().to_owned();
        draft.content.text = line.to_owned();
        draft.content.html = None;
        draft.content.signature = None;
        draft.in_reply_to.clone_from(&record.rfc_message_id);
        draft.references = record.references.iter().cloned().chain(record.rfc_message_id.clone()).collect();
        draft.is_reply = true;
        draft.origin = Some(DraftOrigin { account, message, action: OriginAction::Answered });
        draft.calendar_reply = Some(Box::new(CalendarReply { method: "REPLY".to_owned(), text }));
        let draft = self.save_draft(draft)?;
        let item = match self.cmd_send(account, draft.id, SendSchedule::Now, true) {
            Ok(CommandResult::Outbox { item }) => item,
            Ok(_) => return Err(ErrorCode::NotFound { entity: EntityKind::OutboxItem }),
            Err(e) => {
                // Nothing went out: no half-made reply is left among the drafts.
                let _ = self.cmd_discard_draft(account, draft.id);
                return Err(e);
            }
        };
        self.commit(account, vec![put_setting(answered_key(message), &response, Vec::new())?])?;

        for attendee in event.attendees.iter_mut().filter(|a| own.iter().any(|o| o.same_mailbox(&a.address))) {
            attendee.partstat = response.partstat();
        }
        let calendar = self.hand_to_calendar(&CalendarHandoff { account, event, action: CalendarAction::Respond { response } });
        Ok(CommandResult::InvitationAnswered { item, calendar })
    }

    pub(crate) async fn cmd_remove_cancelled_event(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let bridge = self.calendar_bridge.clone().ok_or_else(|| missing(RequiredCapability::CalendarBridge))?;
        if self.message(account, message)?.encrypted {
            return Err(invalid_calendar());
        }
        let raw = self.raw_message(account, message).await?;
        let (method, event) = find_invitation(&raw).ok_or_else(invalid_calendar)?;
        if method != ItipMethod::Cancel {
            return Err(invalid_calendar());
        }
        self.blocking(|| bridge.deliver(&CalendarHandoff { account, event, action: CalendarAction::Cancel }))?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn query_attachments(&self, account: AccountId, message: MessageId) -> Result<QueryResult, ErrorCode> {
        let record = self.message(account, message)?;
        let attachments = match (&record.body, record.encrypted) {
            (Some(body), false) => {
                let raw = self.read_blob(account, body)?;
                attached_files(&raw).iter().enumerate().map(|(i, a)| attachment_view(i, a)).collect()
            }
            _ => Vec::new(),
        };
        Ok(QueryResult::Attachments { attachments })
    }

    /// The XML attachments of a message read as invoices. Encrypted or not yet downloaded
    /// messages have none.
    pub(crate) fn query_einvoices(&self, account: AccountId, message: MessageId) -> Result<QueryResult, ErrorCode> {
        Ok(QueryResult::EInvoices { invoices: self.einvoices(account, message)? })
    }

    fn einvoices(&self, account: AccountId, message: MessageId) -> Result<Vec<EInvoiceView>, ErrorCode> {
        let record = self.message(account, message)?;
        let (Some(body), false) = (&record.body, record.encrypted) else { return Ok(Vec::new()) };
        let raw = self.read_blob(account, body)?;
        Ok(attached_files(&raw)
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                let name = a.filename.as_deref().unwrap_or("").to_ascii_lowercase();
                name.ends_with(".xml") || a.content_type.ends_with("/xml")
            })
            .map(|(i, a)| {
                let parsed = vietmail_model::parse_einvoice(&a.data);
                EInvoiceView {
                    index: u32::try_from(i).unwrap_or(u32::MAX),
                    name: file_name(a),
                    error: parsed.as_ref().err().cloned(),
                    summary: parsed.ok(),
                }
            })
            .collect())
    }

    pub(crate) fn query_einvoice_report(&self, account: AccountId, messages: &[MessageId], format: ReportFormat) -> Result<QueryResult, ErrorCode> {
        let mut all = Vec::new();
        for m in messages {
            all.extend(self.einvoices(account, *m)?.into_iter().filter_map(|v| v.summary));
        }
        let text = match format {
            ReportFormat::Csv => vietmail_model::einvoice_csv(&all),
            ReportFormat::Json => serde_json::to_string_pretty(&all).map_err(|_| ErrorCode::StorageCorrupted)?,
        };
        Ok(QueryResult::EInvoiceReport { text })
    }

    /// Attachment `index` of a message: its sanitised name and content.
    async fn attachment(&self, account: AccountId, message: MessageId, index: u32) -> Result<(SafeFileName, Vec<u8>), ErrorCode> {
        if self.message(account, message)?.encrypted {
            return Err(ErrorCode::InvalidInput { field: InputField::Attachment });
        }
        let raw = self.raw_message(account, message).await?;
        let part = attached_files(&raw)
            .into_iter()
            .nth(usize::try_from(index).unwrap_or(usize::MAX))
            .ok_or(ErrorCode::InvalidInput { field: InputField::Attachment })?;
        Ok((file_name(&part), part.data))
    }

    pub(crate) async fn cmd_save_attachment(
        &self,
        account: AccountId,
        message: MessageId,
        index: u32,
        dir: &Path,
    ) -> Result<CommandResult, ErrorCode> {
        let writer = self.attachment_writer.clone().ok_or_else(|| missing(RequiredCapability::AttachmentWriter))?;
        let (name, data) = self.attachment(account, message, index).await?;
        let path = self.blocking(|| writer.write_attachment(dir, &name, &data))?;
        Ok(CommandResult::SavedFile { path })
    }

    /// Safety checks first (a blocked file reports why), then the application, then the copy.
    pub(crate) async fn cmd_open_attachment(&self, account: AccountId, message: MessageId, index: u32) -> Result<CommandResult, ErrorCode> {
        let launcher = self.suite_launcher.clone().ok_or_else(|| missing(RequiredCapability::SuiteAppLauncher))?;
        let (name, data) = self.attachment(account, message, index).await?;
        let app = vietmail_link::suite_app_to_open(name.as_str(), &data)?;
        if !self.blocking(|| launcher.is_installed(app)) {
            return Err(missing(RequiredCapability::SuiteApp { app }));
        }
        let writer = self.attachment_writer.clone().ok_or_else(|| missing(RequiredCapability::AttachmentWriter))?;
        let dir = self.config.attachment_open_dir.clone().ok_or_else(|| missing(RequiredCapability::AttachmentWriter))?;
        let path = self.blocking(|| writer.write_attachment(&dir, &name, &data))?;
        self.blocking(|| launcher.open(app, &path))?;
        Ok(CommandResult::OpenedFile { app, path })
    }
}
