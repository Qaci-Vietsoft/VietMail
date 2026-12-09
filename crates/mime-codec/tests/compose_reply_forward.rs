//! email-messaging › Compose, Reply, Reply All, and Forward Semantics (MIME/header part; updating
//! the original's `$answered` / `$forwarded` keyword is the engine's job, task 4.2).

// Test code: panicking on an unexpected value is the assertion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use vietmail_core_types::{EmailAddress, UtcTimestamp};
use vietmail_mime_codec::{
    Attachment, Body, CalendarBody, ForwardMode, InlineImage, OutgoingMessage, ParseLimits, ParsedMessage, ReplyMode,
    build, calendar_parts, forward_seed, parse, reply_seed,
};

fn p(raw: &[u8]) -> ParsedMessage {
    parse(raw, &ParseLimits::default()).unwrap()
}

fn header_line<'a>(raw: &'a str, name: &str) -> Option<&'a str> {
    raw.lines().find(|l| l.to_ascii_lowercase().starts_with(&format!("{}:", name.to_ascii_lowercase())))
}

fn me() -> EmailAddress {
    EmailAddress::new("me@company.example")
}

fn outgoing(body: Body) -> OutgoingMessage {
    OutgoingMessage {
        from: me(),
        to: vec![],
        cc: vec![],
        reply_to: vec![],
        subject: String::new(),
        message_id: "reply-1@company.example".into(),
        date: UtcTimestamp::from_unix_seconds(1_764_000_000),
        in_reply_to: None,
        references: vec![],
        body,
        inline_images: vec![],
        attachments: vec![],
        forwarded_message: None,
        calendar: None,
        disposition_notification_to: None,
        disposition_report: None,
    }
}

const ORIGINAL: &str = "From: Partner <sender@partner.example>\r\n\
To: me@company.example\r\n\
Subject: =?utf-8?B?S+G6vyBob+G6oWNoIFE0?=\r\n\
Message-ID: <msg-1@example>\r\n\
References: <msg-0@example>\r\n\
Date: Mon, 24 Nov 2025 10:00:00 +0700\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Nội dung gốc\r\n";

/// Scenario: Trả lời một email đã nhận.
#[test]
fn reply_sets_in_reply_to_and_references_and_rich_mode_is_alternative() {
    let original = p(ORIGINAL.as_bytes());
    assert_eq!(original.subject.as_deref(), Some("Kế hoạch Q4"));
    let seed = reply_seed(&original, &[me()], ReplyMode::Reply);
    assert_eq!(seed.subject, "Re: Kế hoạch Q4");
    assert_eq!(seed.to, vec![EmailAddress::with_name("Partner", "sender@partner.example")]);

    let mut msg = outgoing(Body::Rich { text: "Đã nhận".into(), html: "<p>Đã nhận</p>".into() });
    msg.to = seed.to;
    msg.subject = seed.subject;
    msg.in_reply_to = seed.in_reply_to;
    msg.references = seed.references;
    let raw = build(&msg).unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();

    assert_eq!(header_line(&text, "In-Reply-To"), Some("In-Reply-To: <msg-1@example>"));
    assert_eq!(header_line(&text, "References"), Some("References: <msg-0@example> <msg-1@example>"));
    assert!(header_line(&text, "Content-Type").unwrap().contains("multipart/alternative"));

    let back = p(&raw);
    assert_eq!(back.in_reply_to, vec!["msg-1@example"]);
    assert_eq!(back.references, vec!["msg-0@example", "msg-1@example"]);
    assert_eq!(back.text_body.as_deref().map(str::trim_end), Some("Đã nhận"));
    assert_eq!(back.html_body.as_deref().map(str::trim_end), Some("<p>Đã nhận</p>"));
}

/// Scenario: Trả lời một email đã nhận — plain-text mode sends `text/plain` only.
#[test]
fn reply_in_plain_mode_is_text_plain_only() {
    let raw = build(&outgoing(Body::Plain { text: "Chỉ văn bản".into() })).unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();
    let ct = header_line(&text, "Content-Type").unwrap();
    assert!(ct.contains("text/plain"), "{ct}");
    assert!(!text.contains("multipart/"));
    let back = p(&raw);
    assert_eq!(back.html_body, None);
    assert_eq!(back.text_body.as_deref().map(str::trim_end), Some("Chỉ văn bản"));
}

/// Scenario: Reply All tôn trọng Reply-To và loại trừ địa chỉ của chính tài khoản.
#[test]
fn reply_all_honours_reply_to_and_excludes_own_address() {
    let raw = "From: sender@partner.example\r\n\
Reply-To: support@partner.example\r\n\
To: me@company.example, peer@company.example\r\n\
Cc: cc@partner.example\r\n\
Subject: Hỗ trợ\r\n\
Message-ID: <q@partner.example>\r\n\
\r\n\
body\r\n";
    let seed = reply_seed(&p(raw.as_bytes()), &[EmailAddress::new("ME@Company.Example")], ReplyMode::ReplyAll);
    let to: Vec<&str> = seed.to.iter().map(|a| a.addr.as_str()).collect();
    let cc: Vec<&str> = seed.cc.iter().map(|a| a.addr.as_str()).collect();
    assert_eq!(to, ["support@partner.example", "peer@company.example"]);
    assert_eq!(cc, ["cc@partner.example"]);
    // References fall back to the original's own id when it had none.
    assert_eq!(seed.references, vec!["q@partner.example"]);
}

#[test]
fn reply_to_own_sent_message_goes_to_its_recipients() {
    let raw = "From: me@company.example\r\nTo: client@x.example\r\nSubject: s\r\n\r\nb\r\n";
    let seed = reply_seed(&p(raw.as_bytes()), &[me()], ReplyMode::Reply);
    assert_eq!(seed.to, vec![EmailAddress::new("client@x.example")]);
}

const WITH_ATTACHMENT: &str = "From: a@x.example\r\n\
To: me@company.example\r\n\
Subject: =?utf-8?Q?B=C3=A1o_c=C3=A1o?=\r\n\
Message-ID: <orig@x.example>\r\n\
MIME-Version: 1.0\r\n\
Content-Type: multipart/mixed; boundary=\"b1\"\r\n\
\r\n\
--b1\r\n\
Content-Type: text/plain; charset=utf-8\r\n\
\r\n\
Xem tệp đính kèm\r\n\
--b1\r\n\
Content-Type: application/pdf\r\n\
Content-Disposition: attachment; filename=\"bao_cao.pdf\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
JVBERi0xLjQKJcfsj6IKMSAwIG9iago8PD4+CmVuZG9iagp0cmFpbGVyCjw8Pj4KJSVFT0YK\r\n\
--b1--\r\n";

/// Scenario: Chuyển tiếp email dạng inline.
#[test]
fn forward_inline_keeps_original_attachments_and_quotes_the_body() {
    let original = p(WITH_ATTACHMENT.as_bytes());
    let pdf = original.attachments[0].data.clone();
    assert!(pdf.starts_with(b"%PDF-1.4"));

    let seed = forward_seed(WITH_ATTACHMENT.as_bytes(), &original, ForwardMode::Inline);
    assert_eq!(seed.subject, "Fwd: Báo cáo");
    assert_eq!(seed.quoted_text.as_deref(), Some("> Xem tệp đính kèm\n"));
    let mut msg = outgoing(Body::Plain { text: format!("Chuyển tiếp:\n{}", seed.quoted_text.unwrap()) });
    msg.to = vec![EmailAddress::new("boss@company.example")];
    msg.subject = seed.subject;
    msg.attachments = seed.attachments;

    let back = p(&build(&msg).unwrap());
    assert_eq!(back.attachments.len(), 1);
    assert_eq!(back.attachments[0].filename.as_deref(), Some("bao_cao.pdf"));
    assert_eq!(back.attachments[0].content_type, "application/pdf");
    assert_eq!(back.attachments[0].data, pdf);
    assert!(back.text_body.unwrap().contains("> Xem tệp đính kèm"));
}

/// Scenario: Chuyển tiếp email dạng đính kèm message/rfc822.
#[test]
fn forward_as_attachment_embeds_the_original_as_message_rfc822() {
    let original = p(WITH_ATTACHMENT.as_bytes());
    let seed = forward_seed(WITH_ATTACHMENT.as_bytes(), &original, ForwardMode::AsAttachment);
    let mut msg = outgoing(Body::Plain { text: "FYI".into() });
    msg.to = vec![EmailAddress::new("boss@company.example")];
    msg.subject = seed.subject;
    msg.forwarded_message = seed.forwarded_message;
    let raw = build(&msg).unwrap();

    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("Content-Type: message/rfc822"));
    assert!(!text.contains("message/rfc822\r\nContent-Transfer-Encoding: base64"));

    let back = p(&raw);
    let attached = back.attachments.iter().find(|a| a.content_type == "message/rfc822").expect("rfc822 part");
    let inner = p(&attached.data);
    assert_eq!(inner.message_id.as_deref(), Some("orig@x.example"));
    assert_eq!(inner.subject.as_deref(), Some("Báo cáo"));
    assert_eq!(inner.attachments[0].data, original.attachments[0].data, "the original is intact");
}

#[test]
fn inline_cid_images_are_related_to_the_html() {
    let mut msg = outgoing(Body::Rich { text: "logo".into(), html: "<img src=\"cid:logo@example\">".into() });
    msg.to = vec![EmailAddress::new("x@y.example")];
    msg.inline_images = vec![InlineImage {
        content_id: "logo@example".into(),
        content_type: "image/png".into(),
        data: b"\x89PNG\r\n\x1a\nfake".to_vec(),
    }];
    msg.attachments =
        vec![Attachment { filename: "a.txt".into(), content_type: "text/plain".into(), data: b"hi".to_vec() }];
    let raw = build(&msg).unwrap();
    let text = String::from_utf8_lossy(&raw);
    for ct in ["multipart/mixed", "multipart/alternative", "multipart/related"] {
        assert!(text.contains(ct), "missing {ct}");
    }
    let back = p(&raw);
    let img = back.attachments.iter().find(|a| a.content_id.as_deref() == Some("logo@example")).unwrap();
    assert!(img.inline);
    assert_eq!(img.content_type, "image/png");
}

#[test]
fn hostile_references_are_bounded_and_header_injection_is_neutralised() {
    let mut raw = String::from("From: a@x.example\r\nMessage-ID: <self@x>\r\nIn-Reply-To: <self@x>\r\nReferences:");
    for i in 0..500 {
        raw.push_str(&format!(" <r{i}@x>"));
    }
    raw.push_str(&format!(" <{}@x>\r\n\r\nb\r\n", "y".repeat(2000)));
    let parsed = p(raw.as_bytes());
    assert_eq!(parsed.references.len(), 32);
    assert_eq!(parsed.references.last().unwrap(), "r499@x", "the over-long id is dropped");
    assert!(parsed.references.iter().all(|r| r.len() <= 998));

    let mut msg = outgoing(Body::Plain { text: "x".into() });
    msg.subject = "Hi\r\nBcc: victim@evil.example".into();
    msg.to = vec![EmailAddress::with_name("Evil\r\nBcc: v@evil.example", "to@x.example")];
    msg.references = vec!["ok@x".into(), "bad>\r\nX-Injected: 1".into()];
    let out = String::from_utf8(build(&msg).unwrap()).unwrap();
    assert!(!out.lines().any(|l| l.starts_with("Bcc:") || l.starts_with("X-Injected:")));

    msg.to = vec![EmailAddress::new("to@x.example>\r\nBcc: v@evil.example")];
    assert!(build(&msg).is_err());
}

#[test]
fn vietnamese_legacy_charset_windows_1258_is_decoded() {
    let mut raw = b"From: a@x.example\r\nContent-Type: text/plain; charset=windows-1258\r\n\r\n".to_vec();
    raw.extend_from_slice(b"\xD0\xF5n h\xE0ng"); // "Đơn hàng" in windows-1258
    assert_eq!(p(&raw).text_body.as_deref(), Some("Đơn hàng"));
}

#[test]
fn oversized_and_empty_input_are_refused_without_panicking() {
    let limits = ParseLimits { max_message_bytes: 10, ..ParseLimits::default() };
    assert!(parse(ORIGINAL.as_bytes(), &limits).is_err());
    let _ = parse(b"", &ParseLimits::default());
}

const ICS: &str = "BEGIN:VCALENDAR\r\nMETHOD:REPLY\r\nBEGIN:VEVENT\r\nUID:u-1\r\nSUMMARY:Họp\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n";

#[test]
fn rsvp_reply_travels_as_a_text_calendar_alternative() {
    let mut msg = outgoing(Body::Plain { text: "Đã chấp nhận".into() });
    msg.calendar = Some(CalendarBody { method: "REPLY\r\nX-Evil: 1".into(), text: ICS.into() });
    let raw = build(&msg).unwrap();
    let text = String::from_utf8(raw.clone()).unwrap();
    assert!(text.contains("multipart/alternative"), "{text}");
    assert!(text.contains("text/calendar; method=REPLYX-Evil1; charset=utf-8") || text.contains("method=\"REPLYX-Evil1\""), "{text}");
    assert!(!text.lines().any(|l| l.starts_with("X-Evil")));
    let parts = calendar_parts(&raw, &ParseLimits::default());
    assert_eq!(parts.len(), 1);
    assert_eq!(String::from_utf8(parts[0].clone()).unwrap().replace("\r\n", "\n"), ICS.replace("\r\n", "\n"));
    assert_eq!(p(&raw).text_body.as_deref(), Some("Đã chấp nhận"));
}

#[test]
fn calendar_parts_skip_attached_messages_and_find_ics_files() {
    let mut inner = outgoing(Body::Plain { text: "inner".into() });
    inner.calendar = Some(CalendarBody { method: "REQUEST".into(), text: ICS.into() });
    let inner_raw = build(&inner).unwrap();
    let mut outer = outgoing(Body::Plain { text: "outer".into() });
    outer.forwarded_message = Some(inner_raw);
    assert!(calendar_parts(&build(&outer).unwrap(), &ParseLimits::default()).is_empty());

    outer.attachments =
        vec![Attachment { filename: "moi_hop.ics".into(), content_type: "application/octet-stream".into(), data: ICS.as_bytes().to_vec() }];
    let parts = calendar_parts(&build(&outer).unwrap(), &ParseLimits::default());
    assert_eq!(parts, vec![ICS.as_bytes().to_vec()]);
    assert!(calendar_parts(b"garbage", &ParseLimits { max_message_bytes: 3, ..ParseLimits::default() }).is_empty());
}

/// Scenario: Soạn thư kèm Direct replies to và Request read receipt.
#[test]
fn direct_replies_to_and_read_receipt_request_are_headers_the_reader_sees() {
    let mut msg = outgoing(Body::Plain { text: "Xin chào".into() });
    msg.to = vec![EmailAddress::new("partner@partner.example")];
    msg.reply_to = vec![EmailAddress::new("team@company.example")];
    msg.disposition_notification_to = Some(me());
    let raw = build(&msg).unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(header_line(&text, "Reply-To").unwrap().contains("team@company.example"), "{text}");
    assert!(header_line(&text, "Disposition-Notification-To").unwrap().contains("me@company.example"), "{text}");
    let back = p(&raw);
    assert_eq!(back.reply_to, [EmailAddress::new("team@company.example")]);
    assert_eq!(back.disposition_notification_to, [me()]);
    // A reply goes to Reply-To.
    assert_eq!(reply_seed(&back, &[EmailAddress::new("partner@partner.example")], ReplyMode::Reply).to, [EmailAddress::new("team@company.example")]);

    // An address that could inject a header is refused.
    msg.disposition_notification_to = Some(EmailAddress::new("x@y.example>\r\nBcc: spy@evil.example"));
    assert!(build(&msg).is_err());
}

#[test]
fn a_read_receipt_is_a_disposition_notification_report() {
    let mut msg = outgoing(Body::Plain { text: "Thư đã được hiển thị.".into() });
    msg.to = vec![EmailAddress::new("sender@partner.example")];
    msg.disposition_report = Some(vietmail_mime_codec::DispositionReport {
        final_recipient: "me@company.example".into(),
        original_message_id: Some("msg-1@example".into()),
    });
    let raw = build(&msg).unwrap();
    let text = String::from_utf8_lossy(&raw);
    assert!(text.contains("multipart/report") && text.contains("report-type=\"disposition-notification\""), "{text}");
    assert!(text.contains("message/disposition-notification"), "{text}");
    assert!(text.contains("Final-Recipient: rfc822;me@company.example\r\n"), "{text}");
    assert!(text.contains("Original-Message-ID: <msg-1@example>\r\n"), "{text}");
    assert!(text.contains("Disposition: manual-action/MDN-sent-manually; displayed\r\n"), "{text}");
    // A receipt never asks for a receipt.
    assert!(header_line(&text, "Disposition-Notification-To").is_none());
}
