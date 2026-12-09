//! Reading a message into owned values.

use mail_parser::{Address, HeaderName, HeaderValue, MessageParser, MessagePart, MimeHeaders, PartType};
use vietmail_core_types::{EmailAddress, ErrorCode, InputField, LimitKind, UtcTimestamp};

use crate::ids::{MAX_REFERENCES, keep_last_valid};

/// Default upper bound on a message's raw size.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 64 * 1024 * 1024;

/// Hostile-input bounds for [`parse`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseLimits {
    pub max_message_bytes: usize,
    pub max_references: usize,
}

impl Default for ParseLimits {
    fn default() -> Self {
        Self { max_message_bytes: DEFAULT_MAX_MESSAGE_BYTES, max_references: MAX_REFERENCES }
    }
}

/// A non-body MIME part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachmentPart {
    /// The name as the sender wrote it: hostile, sanitise before touching the disk
    /// (`vietmail_core_types::SafeFileName`).
    pub filename: Option<String>,
    /// Lowercase `type/subtype`.
    pub content_type: String,
    /// `Content-ID` without angle brackets.
    pub content_id: Option<String>,
    /// Shown inline (an image referenced by the HTML) rather than offered as a file.
    pub inline: bool,
    /// Decoded content (for `message/rfc822`, the attached message's raw bytes).
    pub data: Vec<u8>,
}

/// The parts of a message the Core works with.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedMessage {
    /// `Message-ID` without brackets (absent if missing or invalid).
    pub message_id: Option<String>,
    pub in_reply_to: Vec<String>,
    /// At most `max_references` valid ids, the most recent ones.
    pub references: Vec<String>,
    pub subject: Option<String>,
    pub from: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    /// `Disposition-Notification-To` (RFC 8098): where the sender wants a read receipt.
    pub disposition_notification_to: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub date: Option<UtcTimestamp>,
    /// The first `text/plain` body, if the message has one.
    pub text_body: Option<String>,
    /// The first `text/html` body, if the message has one (unsanitised: hostile HTML).
    pub html_body: Option<String>,
    pub attachments: Vec<AttachmentPart>,
}

/// Parses raw RFC 5322 bytes.
///
/// # Errors
/// `limit_exceeded { message_size }` above `limits.max_message_bytes`;
/// `invalid_input { message_bytes }` when nothing resembling a message is found.
pub fn parse(raw: &[u8], limits: &ParseLimits) -> Result<ParsedMessage, ErrorCode> {
    if raw.len() > limits.max_message_bytes {
        return Err(ErrorCode::LimitExceeded { limit: LimitKind::MessageSize });
    }
    let msg = MessageParser::default().parse(raw).ok_or(ErrorCode::InvalidInput { field: InputField::MessageBytes })?;

    let message_id = msg.message_id().map(str::to_owned).filter(|id| crate::is_valid_msg_id(id));
    let text_body = msg.text_part(0).filter(|p| !p.is_text_html()).and_then(|p| p.text_contents()).map(str::to_owned);
    let html_body = msg.html_part(0).filter(|p| p.is_text_html()).and_then(|p| p.text_contents()).map(str::to_owned);

    let attachments = msg
        .attachments()
        .map(|part| {
            let content_type = part
                .content_type()
                .map(|ct| match ct.subtype() {
                    Some(sub) => format!("{}/{sub}", ct.ctype()),
                    None => ct.ctype().to_owned(),
                })
                .unwrap_or_else(|| "application/octet-stream".to_owned())
                .to_ascii_lowercase();
            let content_id = part.content_id().map(|c| c.trim_matches(['<', '>']).to_owned()).filter(|c| !c.is_empty());
            let disposition_inline = part.content_disposition().is_some_and(|d| d.is_inline());
            let disposition_attachment = part.content_disposition().is_some_and(|d| d.is_attachment());
            AttachmentPart {
                filename: part.attachment_name().map(str::to_owned),
                inline: disposition_inline || (content_id.is_some() && !disposition_attachment),
                content_type,
                content_id,
                data: part.contents().to_vec(),
            }
        })
        .collect();

    Ok(ParsedMessage {
        message_id,
        in_reply_to: keep_last_valid(id_list(msg.in_reply_to()), limits.max_references),
        references: keep_last_valid(id_list(msg.references()), limits.max_references),
        subject: msg.subject().map(str::to_owned),
        from: addresses(msg.from()),
        reply_to: addresses(msg.reply_to()),
        disposition_notification_to: msg.header_raw(HeaderName::DispositionNotificationTo).map(address_header).unwrap_or_default(),
        to: addresses(msg.to()),
        cc: addresses(msg.cc()),
        date: msg.date().map(|d| UtcTimestamp::from_unix_seconds(d.to_timestamp())),
        text_body,
        html_body,
        attachments,
    })
}

/// The most calendar parts read from one message.
pub const MAX_CALENDAR_PARTS: usize = 4;

/// The iCalendar objects of a message (iMIP, RFC 6047): `text/calendar`, `application/ics` and
/// `*.ics` parts of the message itself (never of an attached message), at most
/// [`MAX_CALENDAR_PARTS`]. Empty for an oversize or unreadable message.
#[must_use]
pub fn calendar_parts(raw: &[u8], limits: &ParseLimits) -> Vec<Vec<u8>> {
    if raw.len() > limits.max_message_bytes {
        return Vec::new();
    }
    let Some(msg) = MessageParser::default().parse(raw) else { return Vec::new() };
    msg.parts.iter().filter(|p| is_calendar(p)).take(MAX_CALENDAR_PARTS).map(|p| p.contents().to_vec()).collect()
}

fn is_calendar(part: &MessagePart<'_>) -> bool {
    if matches!(part.body, PartType::Multipart(_) | PartType::Message(_)) {
        return false;
    }
    let typed = part.content_type().is_some_and(|ct| {
        let sub = ct.subtype().map(str::to_ascii_lowercase);
        match ct.ctype().to_ascii_lowercase().as_str() {
            "text" => sub.as_deref() == Some("calendar"),
            "application" => sub.as_deref() == Some("ics"),
            _ => false,
        }
    });
    typed || part.attachment_name().is_some_and(|n| n.trim_end_matches(['.', ' ']).to_ascii_lowercase().ends_with(".ics"))
}

fn id_list(v: &HeaderValue<'_>) -> Vec<String> {
    match v {
        HeaderValue::TextList(list) => list.iter().map(|s| s.to_string()).collect(),
        HeaderValue::Text(s) => vec![s.to_string()],
        _ => Vec::new(),
    }
}

/// The addresses of a header the parser left raw, read with the same address parser as `To`.
fn address_header(raw: &str) -> Vec<EmailAddress> {
    /// More than any real address list; a longer value is ignored.
    const MAX: usize = 4096;
    if raw.len() > MAX {
        return Vec::new();
    }
    let one = format!("To:{raw}\r\n\r\n");
    MessageParser::default().parse_headers(one.as_bytes()).map(|m| addresses(m.to())).unwrap_or_default()
}

fn addresses(a: Option<&Address<'_>>) -> Vec<EmailAddress> {
    a.map(|a| {
        a.iter()
            .filter_map(|addr| {
                let address = addr.address()?.trim();
                if address.is_empty() {
                    return None;
                }
                let name = addr.name().map(str::trim).filter(|n| !n.is_empty()).map(str::to_owned);
                Some(EmailAddress { name, addr: address.to_owned() })
            })
            .collect()
    })
    .unwrap_or_default()
}
