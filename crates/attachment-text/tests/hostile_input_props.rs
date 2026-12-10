use std::time::Duration;

use proptest::prelude::*;
use vietmail_attachment_text::{Extractor, MAX_INPUT_BYTES, MAX_TEXT_CHARS};
use vietmail_core_types::{ErrorCode, InputField, LimitKind};
use vietmail_ports::{AttachmentTextExtractor, TextSource};

const BUDGET: Duration = Duration::from_secs(5);
const SOURCES: [TextSource; 4] = [TextSource::PlainText, TextSource::Pdf, TextSource::Docx, TextSource::Xlsx];

proptest! {
    #[test]
    fn arbitrary_bytes_and_format_prefixes_never_exceed_the_text_limit(
        bytes in proptest::collection::vec(any::<u8>(), 0..4096),
    ) {
        let pdf = [b"%PDF-1.7\n".as_slice(), &bytes].concat();
        let zip = [b"PK\x03\x04".as_slice(), &bytes, b"PK\x05\x06", &[0; 18]].concat();
        let utf16 = [b"\xFF\xFE".as_slice(), &bytes].concat();
        let inputs: [&[u8]; 4] = [&utf16, &pdf, &zip, &zip];
        for (source, shaped) in SOURCES.into_iter().zip(inputs) {
            for input in [bytes.as_slice(), shaped] {
                match Extractor.extract(source, input, BUDGET) {
                    Ok(text) => {
                        prop_assert!(text.chars().count() <= MAX_TEXT_CHARS);
                        prop_assert!(text.chars().all(|c| c == '\n' || !c.is_control()));
                    }
                    Err(error) => prop_assert!(matches!(error,
                        ErrorCode::InvalidInput { field: InputField::AttachmentText }
                        | ErrorCode::LimitExceeded { limit: LimitKind::TextExtraction }
                    ), "unexpected extraction error: {:?}", error),
                }
            }
        }
    }

    #[test]
    fn encrypted_pdf_trailers_are_rejected(note in "[a-z]{0,32}") {
        let input = format!("%PDF-1.7\n% {note}\ntrailer\n<< /Encrypt 7 0 R >>\n%%EOF");
        let result = Extractor.extract(TextSource::Pdf, input.as_bytes(), BUDGET);
        let unreadable = ErrorCode::InvalidInput { field: InputField::AttachmentText };
        prop_assert_eq!(result, Err(unreadable));
    }
}

#[test]
fn input_and_output_limits_apply_at_the_public_entry_point() {
    let oversized = vec![b'a'; MAX_INPUT_BYTES + 1];
    for source in SOURCES {
        assert_eq!(
            Extractor.extract(source, &oversized, BUDGET),
            Err(ErrorCode::LimitExceeded { limit: LimitKind::TextExtraction }),
        );
    }

    let long_text = "đ".repeat(MAX_TEXT_CHARS + 1);
    let extracted = Extractor.extract(TextSource::PlainText, long_text.as_bytes(), BUDGET).expect("plain text");
    assert_eq!(extracted.chars().count(), MAX_TEXT_CHARS);
}
