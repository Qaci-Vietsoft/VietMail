//! `vietmail-mime-codec` (layer L2): sans-IO RFC 5322 / MIME reading and writing.
//!
//! Bytes in, values out; values in, bytes out. No sockets, no files, no clocks: the caller
//! supplies the date and the Message-ID. Every input is treated as hostile: sizes and header
//! lists are bounded, identifiers are validated before they are echoed into new headers, and
//! nothing panics on malformed mail.
//!
//! - [`parse`]: a message's envelope, bodies and parts (attachments, inline `cid:` images,
//!   attached `message/rfc822`); [`calendar_parts`]: the iMIP calendar objects.
//! - [`build`]: `text/plain` only, or `multipart/alternative` (text + HTML, with
//!   `multipart/related` for inline images, `text/calendar` for an RSVP reply), wrapped in
//!   `multipart/mixed` for attachments.
//! - [`reply_seed`] / [`forward_seed`]: header and recipient rules for Reply, Reply All,
//!   Forward inline and Forward as `message/rfc822`.
//! - [`header_values`] / [`list_unsubscribe`]: headers read as written
//!   (`Authentication-Results`, RFC 2369 / RFC 8058 unsubscribe options).
//! - [`secure_parts`] / [`split_entity`]: the protection layers of S/MIME and PGP/MIME messages
//!   for the reader, and the entity that signing / encryption wraps for the sender.
#![forbid(unsafe_code)]

mod build;
mod forward;
mod headers;
mod ids;
mod parse;
mod reply;
mod secure;

pub use build::{Attachment, Body, CalendarBody, DispositionReport, InlineImage, OutgoingMessage, REPORTING_UA, build};
pub use forward::{ForwardMode, ForwardSeed, forward_seed};
pub use headers::{ListUnsubscribe, Mailto, header_values, is_bulk, list_unsubscribe, parse_mailto};
pub use ids::{MAX_MSG_ID_LEN, MAX_REFERENCES, is_valid_msg_id, new_message_id};
pub use parse::{AttachmentPart, DEFAULT_MAX_MESSAGE_BYTES, MAX_CALENDAR_PARTS, ParseLimits, ParsedMessage, calendar_parts, parse};
pub use reply::{ReplyMode, ReplySeed, quote_text, reply_seed};
pub use secure::{SecurePart, SignatureProtocol, join_entity, secure_parts, split_entity};
