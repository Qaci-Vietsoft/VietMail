//! Writing an outgoing message.
//!
//! The MIME tree is assembled explicitly (not left to `mail-builder`'s defaults) so inline
//! images sit in `multipart/related` next to the HTML they belong to:
//!
//! ```text
//! mixed                           (only with attachments or a forwarded message)
//! ├── alternative                 (rich mode or a calendar part; else text/plain alone)
//! │   ├── text/plain
//! │   ├── related                 (only with inline images; else text/html directly)
//! │   │   ├── text/html
//! │   │   └── image/* (Content-ID)
//! │   └── text/calendar; method=… (iMIP, RFC 6047: an RSVP reply)
//! ├── attachment…
//! └── message/rfc822              (forward as attachment)
//! ```

use mail_builder::MessageBuilder;
use mail_builder::headers::address::Address;
use mail_builder::headers::content_type::ContentType;
use mail_builder::headers::date::Date;
use mail_builder::headers::message_id::MessageId;
use mail_builder::mime::MimePart;
use vietmail_core_types::{EmailAddress, ErrorCode, InputField, UtcTimestamp};

use crate::forward::normalize_crlf;
use crate::ids::{is_valid_msg_id, trim_references};

/// The body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// `text/plain` only.
    Plain { text: String },
    /// `multipart/alternative` with both a plain-text and an HTML version.
    Rich { text: String, html: String },
}

/// An image referenced from the HTML as `cid:<content_id>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImage {
    pub content_id: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// A file attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub filename: String,
    pub content_type: String,
    pub data: Vec<u8>,
}

/// An iCalendar object sent as an alternative of the body (iMIP, RFC 6047 §2.4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarBody {
    /// The iTIP method (`REPLY`), echoed in the `method` parameter.
    pub method: String,
    /// The calendar object (CRLF lines).
    pub text: String,
}

/// Everything needed to write one message. Bcc recipients are deliberately absent: they belong
/// to the submission envelope only, never to the message headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutgoingMessage {
    pub from: EmailAddress,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    pub subject: String,
    /// Without brackets; see [`crate::new_message_id`].
    pub message_id: String,
    pub date: UtcTimestamp,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub body: Body,
    pub inline_images: Vec<InlineImage>,
    pub attachments: Vec<Attachment>,
    /// Forward as attachment: the original message's raw bytes.
    pub forwarded_message: Option<Vec<u8>>,
    /// A meeting reply carried beside the body.
    pub calendar: Option<CalendarBody>,
    /// `Disposition-Notification-To` (RFC 8098): asks the recipient for a read receipt.
    pub disposition_notification_to: Option<EmailAddress>,
    /// This message is a read receipt: the body becomes `multipart/report`.
    pub disposition_report: Option<DispositionReport>,
}

/// A read receipt (message disposition notification, RFC 8098), always sent manually.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispositionReport {
    /// The address that read the message (`Final-Recipient`).
    pub final_recipient: String,
    /// The `Message-ID` of the message that was read, without brackets.
    pub original_message_id: Option<String>,
}

/// `Reporting-UA` of every read receipt.
pub const REPORTING_UA: &str = "VietMail";

fn report_part(body: MimePart<'static>, r: &DispositionReport) -> MimePart<'static> {
    let recipient = single_line(r.final_recipient.trim());
    // RFC 6533: an address that is not ASCII is typed `utf-8`.
    let kind = if recipient.is_ascii() { "rfc822" } else { "utf-8" };
    let mut fields = format!("Reporting-UA: {REPORTING_UA}\r\nFinal-Recipient: {kind};{recipient}\r\n");
    if let Some(id) = r.original_message_id.as_ref().filter(|id| is_valid_msg_id(id)) {
        fields.push_str(&format!("Original-Message-ID: <{id}>\r\n"));
    }
    fields.push_str("Disposition: manual-action/MDN-sent-manually; displayed\r\n");
    let encoding = if fields.is_ascii() { "7bit" } else { "8bit" };
    let notification = MimePart::new("message/disposition-notification", fields).transfer_encoding(encoding);
    let content_type = ContentType::new("multipart/report").attribute("report-type", "disposition-notification");
    MimePart::new(content_type, vec![body, notification])
}

/// Writes the message as RFC 5322 bytes (CRLF line endings).
///
/// # Errors
/// `invalid_input { address }` for an address that could inject header text;
/// `invalid_input { message_bytes }` for an invalid Message-ID or an internal write failure.
pub fn build(msg: &OutgoingMessage) -> Result<Vec<u8>, ErrorCode> {
    if !is_valid_msg_id(&msg.message_id) {
        return Err(ErrorCode::InvalidInput { field: InputField::MessageBytes });
    }
    let mut b = MessageBuilder::new()
        .from(address(&msg.from)?)
        .subject(single_line(&msg.subject))
        .message_id(msg.message_id.clone())
        .date(Date::new(msg.date.as_unix_seconds()));
    if !msg.to.is_empty() {
        b = b.to(address_list(&msg.to)?);
    }
    if !msg.cc.is_empty() {
        b = b.cc(address_list(&msg.cc)?);
    }
    if !msg.reply_to.is_empty() {
        b = b.reply_to(address_list(&msg.reply_to)?);
    }
    if let Some(to) = &msg.disposition_notification_to {
        b = b.header("Disposition-Notification-To", address(to)?);
    }
    if let Some(id) = msg.in_reply_to.as_ref().filter(|id| is_valid_msg_id(id)) {
        b = b.in_reply_to(id.clone());
    }
    let references = trim_references(msg.references.clone());
    if !references.is_empty() {
        b = b.references(MessageId::from(references));
    }

    b.body(body_tree(msg)).write_to_vec().map_err(|_| ErrorCode::InvalidInput { field: InputField::MessageBytes })
}

fn body_tree(msg: &OutgoingMessage) -> MimePart<'static> {
    let mut alternatives = match &msg.body {
        Body::Plain { text } => vec![MimePart::new("text/plain", text.clone())],
        Body::Rich { text, html } => {
            let html_part = MimePart::new("text/html", html.clone());
            let html_side = if msg.inline_images.is_empty() {
                html_part
            } else {
                let mut related = vec![html_part];
                related.extend(msg.inline_images.iter().map(|img| {
                    MimePart::new(single_line(&img.content_type), img.data.clone())
                        .inline()
                        .cid(single_line(&img.content_id))
                }));
                MimePart::new("multipart/related", related)
            };
            vec![MimePart::new("text/plain", text.clone()), html_side]
        }
    };
    if let Some(cal) = &msg.calendar {
        let method: String = cal.method.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(32).collect();
        let content_type = ContentType::new("text/calendar").attribute("method", method).attribute("charset", "utf-8");
        alternatives.push(MimePart::new(content_type, cal.text.clone()));
    }
    let content = if alternatives.len() == 1
        && let Some(only) = alternatives.pop()
    {
        only
    } else {
        MimePart::new("multipart/alternative", alternatives)
    };
    let content = match &msg.disposition_report {
        Some(r) => report_part(content, r),
        None => content,
    };

    let mut mixed: Vec<MimePart<'static>> = msg
        .attachments
        .iter()
        .map(|a| MimePart::new(single_line(&a.content_type), a.data.clone()).attachment(single_line(&a.filename)))
        .collect();
    if let Some(raw) = &msg.forwarded_message {
        let raw = normalize_crlf(raw);
        // RFC 2046 §5.2.1: message/rfc822 is never base64/QP encoded.
        let encoding = if raw.is_ascii() { "7bit" } else { "8bit" };
        mixed.push(MimePart::new("message/rfc822", raw).attachment("forwarded.eml").transfer_encoding(encoding));
    }

    if mixed.is_empty() {
        content
    } else {
        mixed.insert(0, content);
        MimePart::new("multipart/mixed", mixed)
    }
}

/// Header text from user or hostile input never carries a line break.
fn single_line(s: &str) -> String {
    s.chars().map(|c| if c == '\r' || c == '\n' { ' ' } else { c }).collect()
}

fn address(a: &EmailAddress) -> Result<Address<'static>, ErrorCode> {
    let addr = a.addr.trim();
    let valid = addr.contains('@')
        && !addr.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | ',' | ';' | '"'));
    if !valid {
        return Err(ErrorCode::InvalidInput { field: InputField::Address });
    }
    let name = a.name.as_deref().map(single_line).filter(|n| !n.trim().is_empty());
    Ok(Address::new_address(name, addr.to_owned()))
}

fn address_list(list: &[EmailAddress]) -> Result<Address<'static>, ErrorCode> {
    Ok(Address::new_list(list.iter().map(address).collect::<Result<Vec<_>, _>>()?))
}
