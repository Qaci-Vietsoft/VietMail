//! Properties: arbitrary bytes never crash the parser; anything the builder writes parses back.

// Test code: panicking on an unexpected value is the assertion.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use proptest::prelude::*;
use vietmail_core_types::{EmailAddress, UtcTimestamp};
use vietmail_mime_codec::{Body, MAX_MSG_ID_LEN, MAX_REFERENCES, OutgoingMessage, ParseLimits, build, parse};

proptest! {
    #[test]
    fn arbitrary_bytes_never_panic_and_bounds_hold(raw in proptest::collection::vec(any::<u8>(), 0..4096)) {
        if let Ok(m) = parse(&raw, &ParseLimits::default()) {
            prop_assert!(m.references.len() <= MAX_REFERENCES);
            prop_assert!(m.references.iter().chain(m.in_reply_to.iter()).all(|r| r.len() <= MAX_MSG_ID_LEN));
        }
    }

    #[test]
    fn mime_shaped_garbage_never_panics(
        boundary in "[a-z]{1,8}",
        parts in proptest::collection::vec("[ -~\\r\\n]{0,200}", 0..8),
    ) {
        let mut raw = format!("Content-Type: multipart/mixed; boundary={boundary}\r\n\r\n");
        for part in parts {
            raw.push_str(&format!("--{boundary}\r\n{part}\r\n"));
        }
        let _ = parse(raw.as_bytes(), &ParseLimits::default());
    }

    #[test]
    fn built_messages_round_trip(subject in "\\PC{0,80}", text in "\\PC{0,300}", name in "[\\p{L} ]{0,20}") {
        let msg = OutgoingMessage {
            from: EmailAddress::with_name(name.clone(), "me@company.example"),
            to: vec![EmailAddress::new("you@partner.example")],
            cc: vec![],
            reply_to: vec![],
            subject: subject.clone(),
            message_id: "p@company.example".into(),
            date: UtcTimestamp::from_unix_seconds(1_764_000_000),
            in_reply_to: None,
            references: vec![],
            body: Body::Plain { text: text.clone() },
            inline_images: vec![],
            attachments: vec![],
            forwarded_message: None,
            calendar: None,
            disposition_notification_to: None,
            disposition_report: None,
        };
        let back = parse(&build(&msg).unwrap(), &ParseLimits::default()).unwrap();
        let back_subject = back.subject.unwrap_or_default();
        prop_assert_eq!(back_subject.trim(), subject.trim());
        prop_assert_eq!(&back.from[0].addr, "me@company.example");
        prop_assert_eq!(back.message_id.as_deref(), Some("p@company.example"));
        let body = back.text_body.unwrap_or_default().replace("\r\n", "\n");
        let expected = text.replace("\r\n", "\n");
        prop_assert_eq!(body.trim_end(), expected.trim_end());
    }
}
