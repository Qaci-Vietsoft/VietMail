//! `vietmail-attachment-text` (layer L1): the text of attachments for the offline search index
//! (email-search spec, Full-Text Search Inside Attachments).
//!
//! Attachments are hostile input. Every reader here is pure Rust with hard limits: at most
//! [`MAX_INPUT_BYTES`] in, [`MAX_INFLATED_BYTES`] decompressed in all (a ZIP or Flate bomb
//! stops there), [`MAX_TEXT_CHARS`] out, and a time budget checked as the work goes (a reader
//! never blocks past it by more than one bounded step). Encrypted ZIP entries and
//! password-protected Office files (which are not ZIP at all) are refused. Nothing is written
//! to disk.
#![forbid(unsafe_code)]

mod office;
mod pdf;
mod zip;

use std::time::{Duration, Instant};

use vietmail_core_types::{ErrorCode, InputField, LimitKind};
use vietmail_ports::{AttachmentTextExtractor, TextSource};

/// Largest attachment read.
pub const MAX_INPUT_BYTES: usize = 10 * 1024 * 1024;
/// Most bytes decompressed from one attachment, all streams or entries together.
pub const MAX_INFLATED_BYTES: usize = 16 * 1024 * 1024;
/// Most characters of text kept from one attachment.
pub const MAX_TEXT_CHARS: usize = 256 * 1024;

pub(crate) fn unreadable() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::AttachmentText }
}

pub(crate) fn over_limit() -> ErrorCode {
    ErrorCode::LimitExceeded { limit: LimitKind::TextExtraction }
}

/// The time and decompression left for one attachment.
pub(crate) struct Budget {
    deadline: Instant,
    inflated: usize,
}

impl Budget {
    fn new(time: Duration) -> Self {
        Self { deadline: Instant::now() + time, inflated: 0 }
    }

    /// Fails once the time is up.
    pub(crate) fn check(&self) -> Result<(), ErrorCode> {
        if Instant::now() > self.deadline { Err(over_limit()) } else { Ok(()) }
    }

    /// The bytes still allowed to be decompressed.
    pub(crate) fn inflate_room(&self) -> usize {
        MAX_INFLATED_BYTES.saturating_sub(self.inflated)
    }

    pub(crate) fn spend(&mut self, inflated: usize) {
        self.inflated = self.inflated.saturating_add(inflated);
    }
}

/// Collects text up to [`MAX_TEXT_CHARS`].
#[derive(Default)]
pub(crate) struct TextOut {
    text: String,
    chars: usize,
}

impl TextOut {
    pub(crate) fn push(&mut self, s: &str) {
        for c in s.chars() {
            if self.chars >= MAX_TEXT_CHARS {
                return;
            }
            self.text.push(if c.is_control() && c != '\n' { ' ' } else { c });
            self.chars += 1;
        }
    }

    pub(crate) fn push_char(&mut self, c: char) {
        let mut buf = [0; 4];
        self.push(c.encode_utf8(&mut buf));
    }

    /// A word or line break, unless the text already ends with one.
    pub(crate) fn separate(&mut self, c: char) {
        if !self.text.is_empty() && !self.text.ends_with([' ', '\n']) {
            self.push_char(c);
        }
    }

    pub(crate) fn full(&self) -> bool {
        self.chars >= MAX_TEXT_CHARS
    }

    pub(crate) fn finish(self) -> String {
        self.text
    }
}

/// Plain text: UTF-8 (with or without a BOM) or UTF-16 with a BOM; anything else is read as
/// UTF-8 with the invalid bytes replaced.
fn plain_text(data: &[u8]) -> String {
    let mut out = TextOut::default();
    if let Some(rest) = data.strip_prefix(b"\xEF\xBB\xBF") {
        out.push(&String::from_utf8_lossy(rest));
    } else if let Some(rest) = data.strip_prefix(b"\xFF\xFE") {
        let units = rest.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes(*p));
        out.push(&char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect::<String>());
    } else if let Some(rest) = data.strip_prefix(b"\xFE\xFF") {
        let units = rest.as_chunks::<2>().0.iter().map(|p| u16::from_be_bytes(*p));
        out.push(&char::decode_utf16(units).map(|c| c.unwrap_or('\u{FFFD}')).collect::<String>());
    } else {
        out.push(&String::from_utf8_lossy(data));
    }
    out.finish()
}

/// The in-process extractor.
#[derive(Debug, Clone, Copy, Default)]
pub struct Extractor;

impl AttachmentTextExtractor for Extractor {
    fn extract(&self, source: TextSource, data: &[u8], budget: Duration) -> Result<String, ErrorCode> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(over_limit());
        }
        let mut budget = Budget::new(budget);
        let text = match source {
            TextSource::PlainText => plain_text(data),
            TextSource::Docx => office::docx(data, &mut budget)?,
            TextSource::Xlsx => office::xlsx(data, &mut budget)?,
            TextSource::Pdf => pdf::text(data, &mut budget)?,
        };
        budget.check()?;
        Ok(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_in_its_usual_encodings() {
        assert_eq!(plain_text("Học bổng".as_bytes()), "Học bổng");
        assert_eq!(plain_text(&[b"\xEF\xBB\xBF".as_slice(), "Học".as_bytes()].concat()), "Học");
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain("Học".encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(plain_text(&utf16), "Học");
        assert_eq!(plain_text(b"a\xffb"), "a\u{FFFD}b");
    }

    #[test]
    fn oversized_input_is_refused_before_reading() {
        let big = vec![b'a'; MAX_INPUT_BYTES + 1];
        assert_eq!(Extractor.extract(TextSource::PlainText, &big, Duration::from_millis(500)), Err(over_limit()));
    }
}
