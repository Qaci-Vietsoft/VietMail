//! Read receipts (message disposition notifications, RFC 8098).
//!
//! Asking for one is a draft option (`DraftContent::request_read_receipt`). Answering one is
//! never automatic: a receipt tells the sender when, and that, this address read the message,
//! so the reading view only offers it ([`ReadReceiptRequest`]) and the user sends or declines.
//! Either answer sets `$MDNSent` (RFC 3503) so no other device asks again.

use vietmail_core_types::{AccountId, EntityKind, ErrorCode, Keyword, MailboxId, MessageId};
use vietmail_ports::MessageRecord;
use vietmail_mime_codec::ParseLimits;

use crate::api::{CommandResult, DraftKind, ReadReceiptReport, ReadReceiptRequest, SendSchedule};
use crate::core::Core;
use crate::messages::own_addresses;

fn answered(record: &MessageRecord) -> bool {
    record.keywords.iter().any(|k| k.as_str() == Keyword::MDN_SENT)
}

impl Core {
    /// The receipt the sender of `record` asks for, unless it was answered already or the
    /// message is the user's own.
    pub(crate) fn read_receipt_request(
        &self,
        account: AccountId,
        record: &MessageRecord,
        raw: &[u8],
    ) -> Result<Option<ReadReceiptRequest>, ErrorCode> {
        if answered(record) {
            return Ok(None);
        }
        let Ok(parsed) = vietmail_mime_codec::parse(raw, &ParseLimits::default()) else { return Ok(None) };
        let Some(to) = parsed.disposition_notification_to.into_iter().next() else { return Ok(None) };
        let rec = self.record(account)?;
        let own = own_addresses(self, &rec);
        if record.from.iter().any(|f| own.iter().any(|o| o.same_mailbox(f))) || own.iter().any(|o| o.same_mailbox(&to)) {
            return Ok(None);
        }
        let differs_from_sender = !record.from.iter().any(|f| f.same_mailbox(&to));
        Ok(Some(ReadReceiptRequest { to, differs_from_sender }))
    }

    /// Checks the request is still open and the user may mark the message.
    async fn open_request(&self, account: AccountId, message: MessageId) -> Result<(MessageRecord, ReadReceiptRequest), ErrorCode> {
        let rec = self.record(account)?;
        let record = self.message(account, message)?;
        let boxes: Vec<MailboxId> = record.mailboxes.iter().copied().collect();
        self.require(&rec, &boxes, |r| r.may_set_keywords)?;
        let raw = self.raw_message(account, message).await?;
        let request = self.read_receipt_request(account, &record, &raw)?.ok_or(ErrorCode::NotFound { entity: EntityKind::Message })?;
        Ok((record, request))
    }

    fn mark_answered(&self, account: AccountId, message: MessageId) -> Result<(), ErrorCode> {
        let keyword = Keyword::new(Keyword::MDN_SENT).map_err(|_| ErrorCode::NotFound { entity: EntityKind::Message })?;
        self.cmd_set_keyword(account, message, keyword, true).map(|_| ())
    }

    pub(crate) async fn cmd_send_read_receipt(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        let (record, request) = self.open_request(account, message).await?;
        let CommandResult::Draft { draft } = self.cmd_create_draft(account, DraftKind::New, false).await? else {
            return Err(ErrorCode::NotFound { entity: EntityKind::Draft });
        };
        let mut draft = *draft;
        let subject = if record.subject.trim().is_empty() { "(không tiêu đề)" } else { record.subject.trim() };
        draft.content.to = vec![request.to];
        draft.content.cc.clear();
        draft.content.subject = format!("Đã đọc: {subject}");
        draft.content.text = format!(
            "Thư \"{subject}\" bạn gửi tới {} đã được hiển thị trên máy người nhận.\r\n\
             Điều này không xác nhận người nhận đã đọc kỹ, hiểu hay đồng ý với nội dung thư.",
            draft.from.addr
        );
        draft.content.html = None;
        draft.content.signature = None;
        draft.in_reply_to.clone_from(&record.rfc_message_id);
        draft.read_receipt =
            Some(Box::new(ReadReceiptReport { final_recipient: draft.from.addr.clone(), original_message_id: record.rfc_message_id.clone() }));
        let draft = self.save_draft(draft)?;
        let item = match self.cmd_send(account, draft.id, SendSchedule::Now, true) {
            Ok(CommandResult::Outbox { item }) => item,
            Ok(_) => return Err(ErrorCode::NotFound { entity: EntityKind::OutboxItem }),
            Err(e) => {
                let _ = self.cmd_discard_draft(account, draft.id);
                return Err(e);
            }
        };
        self.mark_answered(account, message)?;
        Ok(CommandResult::Outbox { item })
    }

    pub(crate) async fn cmd_decline_read_receipt(&self, account: AccountId, message: MessageId) -> Result<CommandResult, ErrorCode> {
        self.open_request(account, message).await?;
        self.mark_answered(account, message)?;
        Ok(CommandResult::Done)
    }
}
