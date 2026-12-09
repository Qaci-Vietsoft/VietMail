//! The protected parts of a message (S/MIME, PGP/MIME), and the split between message headers
//! and the MIME entity that signing or encryption wraps.
//!
//! [`secure_parts`] walks a message the way a reader sees it and stops at every protection
//! layer, handing back the exact bytes the crypto crates need: the signed entity as transmitted
//! (`multipart/signed`), the CMS blob (`application/pkcs7-mime`) or the OpenPGP message
//! (`multipart/encrypted`). The caller verifies or decrypts, then walks the inner entity again.

use mail_parser::{MessageParser, MessagePart, MimeHeaders, PartType};
use vietmail_core_types::{ErrorCode, InputField, LimitKind};

use crate::ParseLimits;

/// Which signature format a `multipart/signed` carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignatureProtocol {
    /// `application/pkcs7-signature` (RFC 8551).
    Smime,
    /// `application/pgp-signature` (RFC 3156).
    OpenPgp,
}

/// One unit of a message as a reader walks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecurePart {
    /// A displayable body part (for `multipart/alternative`, the richest alternative).
    Text { html: bool, text: String },
    /// `multipart/signed`: the signed entity byte-for-byte as transmitted, and the decoded
    /// detached signature.
    Signed { protocol: SignatureProtocol, content: Vec<u8>, signature: Vec<u8> },
    /// `application/pkcs7-mime` (enveloped, authEnveloped or opaque signed data), decoded.
    SmimeOpaque { der: Vec<u8> },
    /// `multipart/encrypted; protocol="application/pgp-encrypted"`: the OpenPGP message.
    PgpEncrypted { data: Vec<u8> },
    /// A file offered for saving (not an image the HTML shows inline): its name as the sender
    /// wrote it, hostile until sanitised (`vietmail_core_types::SafeFileName`).
    Attachment { filename: Option<String> },
}

/// Walks `raw` (a message or a bare MIME entity) and lists its body parts and protection
/// layers in reading order.
///
/// # Errors
/// `limit_exceeded { message_size }` above the limit; `invalid_input { message_bytes }` when the
/// bytes are not MIME.
pub fn secure_parts(raw: &[u8], limits: &ParseLimits) -> Result<Vec<SecurePart>, ErrorCode> {
    if raw.len() > limits.max_message_bytes {
        return Err(ErrorCode::LimitExceeded { limit: LimitKind::MessageSize });
    }
    let msg = MessageParser::default().parse(raw).ok_or(ErrorCode::InvalidInput { field: InputField::MessageBytes })?;
    let mut out = Vec::new();
    walk(&msg.parts, 0, raw, &mut out);
    Ok(out)
}

fn content_type(part: &MessagePart<'_>) -> String {
    part.content_type()
        .map(|ct| match ct.subtype() {
            Some(sub) => format!("{}/{sub}", ct.ctype()),
            None => ct.ctype().to_owned(),
        })
        .unwrap_or_else(|| "text/plain".to_owned())
        .to_ascii_lowercase()
}

fn param(part: &MessagePart<'_>, name: &str) -> Option<String> {
    part.content_type().and_then(|ct| ct.attribute(name)).map(str::to_ascii_lowercase)
}

fn is_attachment(part: &MessagePart<'_>) -> bool {
    part.content_disposition().is_some_and(|d| d.is_attachment())
}

fn raw_part<'a>(raw: &'a [u8], part: &MessagePart<'_>) -> &'a [u8] {
    let start = usize::try_from(part.offset_header).unwrap_or(usize::MAX);
    let end = usize::try_from(part.offset_end).unwrap_or(usize::MAX);
    raw.get(start..end).unwrap_or_default()
}

fn walk(parts: &[MessagePart<'_>], id: usize, raw: &[u8], out: &mut Vec<SecurePart>) {
    let Some(part) = parts.get(id) else { return };
    let ct = content_type(part);
    match &part.body {
        PartType::Multipart(children) => {
            let child = |i: usize| children.get(i).and_then(|c| parts.get(idx(*c)));
            match ct.as_str() {
                "multipart/signed" => {
                    let protocol = match param(part, "protocol").as_deref() {
                        Some("application/pkcs7-signature" | "application/x-pkcs7-signature") => Some(SignatureProtocol::Smime),
                        Some("application/pgp-signature") => Some(SignatureProtocol::OpenPgp),
                        _ => None,
                    };
                    if let (Some(protocol), Some(signed), Some(sig)) = (protocol, child(0), child(1)) {
                        out.push(SecurePart::Signed {
                            protocol,
                            content: raw_part(raw, signed).to_vec(),
                            signature: sig.contents().to_vec(),
                        });
                        return;
                    }
                }
                "multipart/encrypted" if param(part, "protocol").as_deref() == Some("application/pgp-encrypted") => {
                    if let Some(payload) = child(1) {
                        out.push(SecurePart::PgpEncrypted { data: payload.contents().to_vec() });
                    }
                    return;
                }
                "multipart/alternative" => {
                    // The last alternative is the richest; prefer HTML (or a related tree holding it).
                    let best = children.iter().rev().map(|c| idx(*c)).find(|c| {
                        parts.get(*c).is_some_and(|p| matches!(p.body, PartType::Html(_)) || content_type(p) == "multipart/related")
                    });
                    if let Some(c) = best.or_else(|| children.first().map(|c| idx(*c))) {
                        walk(parts, c, raw, out);
                    }
                    return;
                }
                _ => {}
            }
            for c in children {
                walk(parts, idx(*c), raw, out);
            }
        }
        PartType::Text(text) if !is_attachment(part) => out.push(SecurePart::Text { html: false, text: text.to_string() }),
        PartType::Html(text) if !is_attachment(part) => out.push(SecurePart::Text { html: true, text: text.to_string() }),
        PartType::Binary(data) | PartType::InlineBinary(data)
            if matches!(ct.as_str(), "application/pkcs7-mime" | "application/x-pkcs7-mime") =>
        {
            out.push(SecurePart::SmimeOpaque { der: data.to_vec() });
        }
        _ if !is_inline(part) => out.push(SecurePart::Attachment { filename: part.attachment_name().map(str::to_owned) }),
        _ => {}
    }
}

/// Shown inside the body (`Content-Disposition: inline`, or a `Content-ID` the HTML refers to)
/// rather than offered as a file: the same rule as [`crate::parse`].
fn is_inline(part: &MessagePart<'_>) -> bool {
    let disposition = part.content_disposition();
    disposition.is_some_and(|d| d.is_inline()) || (part.content_id().is_some() && !disposition.is_some_and(|d| d.is_attachment()))
}

/// Splits a message into its message headers (`From`, `Subject`…, each line with its CRLF)
/// and the MIME entity (`Content-*` headers, blank line, body) that gets signed or encrypted.
/// `MIME-Version` is dropped; [`join_entity`] writes it back.
#[must_use]
pub fn split_entity(raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let (head, body) = match find(raw, b"\r\n\r\n") {
        Some(i) => (raw.get(..i + 2).unwrap_or_default(), raw.get(i + 4..).unwrap_or_default()),
        None => (raw, &[][..]),
    };
    let mut outer = Vec::new();
    let mut entity = Vec::new();
    let mut current: Option<bool> = None; // Some(true): the field being copied is a Content-* one.
    for line in head.split_inclusive(|b| *b == b'\n') {
        let continuation = line.first().is_some_and(|b| *b == b' ' || *b == b'\t');
        if !continuation {
            let name = line.split(|b| *b == b':').next().unwrap_or_default().to_ascii_lowercase();
            current = if name == b"mime-version" {
                None
            } else {
                Some(name.starts_with(b"content-"))
            };
        }
        match current {
            Some(true) => entity.extend_from_slice(line),
            Some(false) => outer.extend_from_slice(line),
            None => {}
        }
    }
    entity.extend_from_slice(b"\r\n");
    entity.extend_from_slice(body);
    (outer, entity)
}

/// The inverse of [`split_entity`]: message headers, `MIME-Version`, then the entity.
#[must_use]
pub fn join_entity(outer_headers: &[u8], entity: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(outer_headers.len() + entity.len() + 19);
    out.extend_from_slice(outer_headers);
    out.extend_from_slice(b"MIME-Version: 1.0\r\n");
    out.extend_from_slice(entity);
    out
}

fn idx(id: u32) -> usize {
    usize::try_from(id).unwrap_or(usize::MAX)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIGNED: &str = "From: a@example.com\r\nSubject: s\r\nMIME-Version: 1.0\r\nContent-Type: multipart/signed; \
        protocol=\"application/pkcs7-signature\"; micalg=sha-256; boundary=\"B\"\r\n\r\npreamble\r\n--B\r\n\
        Content-Type: text/plain\r\n\r\nhello\r\n--B\r\nContent-Type: application/pkcs7-signature\r\n\
        Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n--B--\r\n";

    #[test]
    fn multipart_signed_yields_the_exact_signed_bytes_and_the_decoded_signature() {
        let parts = secure_parts(SIGNED.as_bytes(), &ParseLimits::default()).unwrap();
        assert_eq!(
            parts,
            vec![SecurePart::Signed {
                protocol: SignatureProtocol::Smime,
                content: b"Content-Type: text/plain\r\n\r\nhello".to_vec(),
                signature: vec![1, 2, 3],
            }]
        );
    }

    #[test]
    fn a_clear_part_beside_an_encrypted_one_is_listed_separately() {
        let raw = "Content-Type: multipart/mixed; boundary=\"M\"\r\n\r\n--M\r\nContent-Type: text/html\r\n\r\n\
            <img src=\"http://evil/?\r\n--M\r\nContent-Type: application/pkcs7-mime; smime-type=enveloped-data\r\n\
            Content-Transfer-Encoding: base64\r\n\r\nBAU=\r\n--M--\r\n";
        let parts = secure_parts(raw.as_bytes(), &ParseLimits::default()).unwrap();
        assert!(matches!(&parts[0], SecurePart::Text { html: true, .. }));
        assert_eq!(parts[1], SecurePart::SmimeOpaque { der: vec![4, 5] });
    }

    #[test]
    fn pgp_mime_encrypted_yields_the_second_part() {
        let raw = "Content-Type: multipart/encrypted; protocol=\"application/pgp-encrypted\"; boundary=\"E\"\r\n\r\n\
            --E\r\nContent-Type: application/pgp-encrypted\r\n\r\nVersion: 1\r\n--E\r\n\
            Content-Type: application/octet-stream\r\n\r\n-----BEGIN PGP MESSAGE-----\r\n--E--\r\n";
        let parts = secure_parts(raw.as_bytes(), &ParseLimits::default()).unwrap();
        assert!(matches!(&parts[0], SecurePart::PgpEncrypted { data } if data.starts_with(b"-----BEGIN PGP MESSAGE")));
    }

    #[test]
    fn files_are_listed_by_name_but_inline_images_are_not() {
        let raw = "Content-Type: multipart/mixed; boundary=\"M\"\r\n\r\n--M\r\n\
            Content-Type: multipart/related; boundary=\"R\"\r\n\r\n--R\r\nContent-Type: text/html\r\n\r\n<p>x</p>\r\n\
            --R\r\nContent-Type: image/png\r\nContent-ID: <logo>\r\n\r\nPNG\r\n--R--\r\n--M\r\n\
            Content-Type: application/pdf; name=\"Bao cao.pdf\"\r\nContent-Disposition: attachment; filename=\"Bao cao.pdf\"\r\n\r\n\
            %PDF\r\n--M\r\nContent-Type: text/plain\r\nContent-Disposition: attachment\r\n\r\nghi chu\r\n--M--\r\n";
        let parts = secure_parts(raw.as_bytes(), &ParseLimits::default()).unwrap();
        assert_eq!(
            parts,
            vec![
                SecurePart::Text { html: true, text: "<p>x</p>".into() },
                SecurePart::Attachment { filename: Some("Bao cao.pdf".into()) },
                SecurePart::Attachment { filename: None },
            ]
        );
    }

    #[test]
    fn split_and_join_move_only_the_content_headers_into_the_entity() {
        let raw = b"From: a@example.com\r\nSubject: folded\r\n  subject\r\nMIME-Version: 1.0\r\nContent-Type: text/plain;\r\n charset=utf-8\r\n\r\nbody\r\n";
        let (outer, entity) = split_entity(raw);
        assert_eq!(outer, b"From: a@example.com\r\nSubject: folded\r\n  subject\r\n");
        assert_eq!(entity, b"Content-Type: text/plain;\r\n charset=utf-8\r\n\r\nbody\r\n");
        let joined = join_entity(&outer, &entity);
        assert_eq!(joined, b"From: a@example.com\r\nSubject: folded\r\n  subject\r\nMIME-Version: 1.0\r\nContent-Type: text/plain;\r\n charset=utf-8\r\n\r\nbody\r\n");
    }
}
