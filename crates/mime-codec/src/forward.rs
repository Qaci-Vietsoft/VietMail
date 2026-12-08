//! Forward inline and Forward as `message/rfc822` attachment.

use crate::ParsedMessage;
use crate::build::{Attachment, InlineImage};
use crate::reply::{prefixed_subject, quote_text};

/// How to forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardMode {
    /// Quote the original and carry its attachments over.
    Inline,
    /// Attach the original message unchanged as `message/rfc822`.
    AsAttachment,
}

/// Everything a forward draft inherits from the original.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardSeed {
    pub subject: String,
    /// Inline: the original text, quoted.
    pub quoted_text: Option<String>,
    /// Inline: the original HTML (still hostile: the frontend shows it through `html-blocks`).
    pub quoted_html: Option<String>,
    /// Inline: the original's attachments.
    pub attachments: Vec<Attachment>,
    /// Inline: the original's inline images, so `cid:` references keep working.
    pub inline_images: Vec<InlineImage>,
    /// As attachment: the original message, CRLF-normalised.
    pub forwarded_message: Option<Vec<u8>>,
}

/// Computes a forward of `parsed` (whose raw bytes are `raw`).
#[must_use]
pub fn forward_seed(raw: &[u8], parsed: &ParsedMessage, mode: ForwardMode) -> ForwardSeed {
    let subject = prefixed_subject(parsed.subject.as_deref(), "Fwd: ", &["fwd:", "fw:"]);
    match mode {
        ForwardMode::AsAttachment => ForwardSeed {
            subject,
            quoted_text: None,
            quoted_html: None,
            attachments: Vec::new(),
            inline_images: Vec::new(),
            forwarded_message: Some(normalize_crlf(raw)),
        },
        ForwardMode::Inline => {
            let mut attachments = Vec::new();
            let mut inline_images = Vec::new();
            for part in &parsed.attachments {
                match (&part.content_id, part.inline) {
                    (Some(cid), true) => inline_images.push(InlineImage {
                        content_id: cid.clone(),
                        content_type: part.content_type.clone(),
                        data: part.data.clone(),
                    }),
                    _ => attachments.push(Attachment {
                        filename: part.filename.clone().unwrap_or_else(|| "attachment".to_owned()),
                        content_type: part.content_type.clone(),
                        data: part.data.clone(),
                    }),
                }
            }
            ForwardSeed {
                subject,
                quoted_text: parsed.text_body.as_deref().map(quote_text),
                quoted_html: parsed.html_body.clone(),
                attachments,
                inline_images,
                forwarded_message: None,
            }
        }
    }
}

/// Turns bare `\n` and bare `\r` into `\r\n` (SMTP requires CRLF).
pub(crate) fn normalize_crlf(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 32);
    let mut bytes = raw.iter().copied().peekable();
    while let Some(b) = bytes.next() {
        match b {
            b'\r' => {
                out.extend_from_slice(b"\r\n");
                bytes.next_if_eq(&b'\n');
            }
            b'\n' => out.extend_from_slice(b"\r\n"),
            _ => out.push(b),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crlf_normalisation() {
        assert_eq!(normalize_crlf(b"a\nb\r\nc\rd"), b"a\r\nb\r\nc\r\nd");
        assert_eq!(normalize_crlf(b"x\r"), b"x\r\n");
        assert_eq!(normalize_crlf(b""), b"");
    }
}
