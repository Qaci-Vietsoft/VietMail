//! Compose checks on the text the user wrote: the forgotten-attachment reminder and the
//! Vietnamese salutation structure (compose-automation spec).
//!
//! Only the new text counts: lines quoted with `>` and everything below a
//! `-----Original Message-----` / `---------- Forwarded message ----------` marker belong to
//! the history being replied to or forwarded. Phrases match whole words, case- and
//! diacritic-insensitively (`dinh kem` written without accents is still `đính kèm`).

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// Phrases saying a file is attached, folded (lower case, no diacritics, `đ` → `d`).
/// `file đính kèm` / `tệp đính kèm` are found through `đính kèm`. A bare `kèm theo` ("along
/// with") is too common to count on its own: only with what is attached around it.
const ATTACHMENT_PHRASES: &[&[&str]] = &[
    &["dinh", "kem"],
    &["tep", "kem"],
    &["gui", "kem"],
    &["file", "kem"],
    &["tai", "lieu", "kem"],
    &["kem", "theo", "file"],
    &["kem", "theo", "tep"],
    &["kem", "theo", "bai"],
    &["kem", "theo", "bao", "cao"],
    &["kem", "theo", "tai", "lieu"],
    &["kem", "theo", "ho", "so"],
    &["kem", "theo", "hinh"],
    &["kem", "theo", "day"],
    &["xem", "file"],
    &["attached"],
    &["attachment"],
    &["attachments"],
    &["attaching"],
    &["enclosed"],
];

/// Words that, just before an attachment phrase in the same clause, say there is no file
/// (`không đính kèm`, `không cần gửi kèm`), folded.
const NEGATIONS_VI: &[&str] = &["khong", "ko", "chang", "cha"];
/// The same in English (`no attachment`, `isn't attached`), without apostrophes. They count
/// only as typed in plain ASCII, so `nó đính kèm` ("it is attached") is not `no`.
const NEGATIONS_EN: &[&str] = &[
    "no", "not", "without", "never", "nothing", "dont", "doesnt", "didnt", "isnt", "arent", "wasnt", "werent",
    "havent", "hasnt", "wont", "cant", "cannot",
];

const GREETINGS: &[&[&str]] = &[&["kinh", "gui"], &["kinh", "thua"], &["thua"], &["dear"]];
const SELF_INTRODUCTIONS: &[&[&str]] =
    &[&["em", "la"], &["em", "ten"], &["toi", "la"], &["toi", "ten"], &["minh", "la"], &["my", "name"]];
const CLOSINGS: &[&[&str]] = &[&["tran", "trong"], &["kinh", "thu"], &["regards"], &["sincerely"]];

/// The text written for this message, without the quoted history.
#[must_use]
pub fn unquoted_text(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for line in body.lines() {
        let trimmed = line.trim_start();
        if is_history_marker(trimmed) {
            break;
        }
        if trimmed.starts_with('>') {
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// `text` folded for loose matching: lower case, no diacritics, `đ` → `d` (`Bình` → `binh`).
#[must_use]
pub fn fold_for_match(text: &str) -> String {
    text.to_lowercase().nfd().filter(|c| !is_combining_mark(*c)).map(|c| if c == 'đ' { 'd' } else { c }).collect()
}

/// Where the quoted history of a reply or forward starts in `body` (a byte offset at a line
/// start): the first `-----Original Message-----` / `---------- Forwarded message ----------`
/// line, else the first line of the trailing run of `>`-quoted (and blank) lines. `None` when
/// the body has no such history. The signature goes above it, as in Gmail.
#[must_use]
pub fn history_start(body: &str) -> Option<usize> {
    let mut offset = 0;
    let mut quoted_run = None;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if is_history_marker(trimmed) {
            return Some(offset);
        }
        if trimmed.starts_with('>') {
            quoted_run.get_or_insert(offset);
        } else if !trimmed.trim().is_empty() {
            quoted_run = None;
        }
        offset += line.len();
    }
    quoted_run
}

fn is_history_marker(line: &str) -> bool {
    if !line.starts_with('-') {
        return false;
    }
    let folded: String = fold(line).chars.into_iter().collect();
    folded.contains("original message") || folded.contains("forwarded message")
}

/// The first attachment phrase of the subject, else of the new body text (without the quoted
/// history and anything below a `-- ` signature separator), as written there. A phrase
/// negated just before it (`không đính kèm`, `not attached`) does not count.
#[must_use]
pub fn attachment_mention(subject: &str, body: &str) -> Option<String> {
    let body = without_signature(&unquoted_text(body));
    [subject, body.as_str()].into_iter().find_map(|text| {
        let folded = fold(text);
        let (start, end) = folded.find_first_where(ATTACHMENT_PHRASES, |at| !folded.negated_before(at))?;
        Some(text[start..end].to_owned())
    })
}

/// `text` up to its RFC 3676 signature separator line (`-- `, or `--` as often typed).
fn without_signature(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        if line.trim_end() == "--" {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

/// A part of the standard structure of a formal Vietnamese e-mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SalutationPart {
    /// First line: `Kính gửi Thầy/Cô …` (`Kính thưa`, `Thưa`, `Dear`).
    Greeting,
    /// `Em là …` / `Em tên là …` (`Tôi là`, `Mình là`, `My name`).
    SelfIntroduction,
    /// `Trân trọng` (`Kính thư`, `Regards`, `Sincerely`).
    Closing,
}

/// The parts of the formal structure that the new text lacks (in reading order).
/// `signature` counts for the closing.
#[must_use]
pub fn missing_salutation_parts(body: &str, signature: &str) -> Vec<SalutationPart> {
    let text = unquoted_text(body);
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default();
    let mut missing = Vec::new();
    if fold(first_line).find_first(GREETINGS).is_none() {
        missing.push(SalutationPart::Greeting);
    }
    if fold(&text).find_first(SELF_INTRODUCTIONS).is_none() {
        missing.push(SalutationPart::SelfIntroduction);
    }
    if fold(&text).find_first(CLOSINGS).is_none() && fold(signature).find_first(CLOSINGS).is_none() {
        missing.push(SalutationPart::Closing);
    }
    missing
}

/// A text folded for matching, one folded char per original char (combining marks merge into
/// the char before them), with the byte range of each in the original.
struct Folded {
    chars: Vec<char>,
    spans: Vec<(usize, usize)>,
}

fn fold(text: &str) -> Folded {
    let mut chars = Vec::with_capacity(text.len());
    let mut spans: Vec<(usize, usize)> = Vec::with_capacity(text.len());
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        if is_combining_mark(c) {
            if let Some(last) = spans.last_mut() {
                last.1 = end;
            }
            continue;
        }
        let lower = c.to_lowercase().next().unwrap_or(c);
        let base = match lower {
            'đ' => 'd',
            w if w.is_whitespace() => ' ',
            other => other.nfd().next().unwrap_or(other),
        };
        chars.push(base);
        spans.push((i, end));
    }
    Folded { chars, spans }
}

impl Folded {
    /// Byte range (in the original) of the earliest whole-word match of any phrase.
    fn find_first(&self, phrases: &[&[&str]]) -> Option<(usize, usize)> {
        self.find_first_where(phrases, |_| true)
    }

    /// [`Self::find_first`] among the matches whose start (in folded chars) passes `keep`.
    fn find_first_where(&self, phrases: &[&[&str]], keep: impl Fn(usize) -> bool) -> Option<(usize, usize)> {
        (0..self.chars.len()).find_map(|start| {
            let after_word = start.checked_sub(1).and_then(|p| self.chars.get(p)).is_some_and(|c| c.is_alphanumeric());
            if after_word || !keep(start) {
                return None;
            }
            phrases.iter().find_map(|words| {
                let end = self.match_words(start, words)?;
                Some((self.spans.get(start)?.0, self.spans.get(end.checked_sub(1)?)?.1))
            })
        })
    }

    /// Whether one of the two words before `pos`, in the same clause (no punctuation between),
    /// is a negation.
    fn negated_before(&self, pos: usize) -> bool {
        let mut words: Vec<(String, bool)> = Vec::new();
        let (mut word, mut ascii) = (String::new(), true);
        for i in (0..pos).rev() {
            let Some(&c) = self.chars.get(i) else { break };
            if c.is_alphanumeric() {
                word.insert(0, c);
                ascii &= self.spans.get(i).is_some_and(|(a, b)| b - a == 1);
            } else if c == '\'' || c == '\u{2019}' {
                // `don't`, `isn’t`: the apostrophe stays inside the word and is dropped.
            } else if c == ' ' {
                if !word.is_empty() {
                    words.push((std::mem::take(&mut word), ascii));
                    ascii = true;
                    if words.len() == 2 {
                        break;
                    }
                }
            } else {
                break;
            }
        }
        if !word.is_empty() && words.len() < 2 {
            words.push((word, ascii));
        }
        words
            .iter()
            .any(|(w, ascii)| NEGATIONS_VI.contains(&w.as_str()) || (*ascii && NEGATIONS_EN.contains(&w.as_str())))
    }

    /// The end (exclusive, in folded chars) of `words` starting at `pos`, separated by spaces
    /// and followed by a non-alphanumeric char or the end.
    fn match_words(&self, mut pos: usize, words: &[&str]) -> Option<usize> {
        for (i, word) in words.iter().enumerate() {
            if i > 0 {
                let spaces = self.chars.get(pos..).unwrap_or_default().iter().take_while(|c| **c == ' ').count();
                if spaces == 0 {
                    return None;
                }
                pos += spaces;
            }
            for wc in word.chars() {
                if self.chars.get(pos) != Some(&wc) {
                    return None;
                }
                pos += 1;
            }
        }
        match self.chars.get(pos) {
            Some(c) if c.is_alphanumeric() => None,
            _ => Some(pos),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn history_starts_at_the_trailing_quote_or_the_first_marker() {
        let reply = "Chào chị,\r\n\r\n> Anh gửi lịch họp\r\n>\r\n> Thân\r\n";
        assert_eq!(history_start(reply), reply.find("> Anh"));
        // A quote in the middle of the new text is not the history.
        let mid = "Chị viết:\n> câu này\nEm trả lời ở đây.\n";
        assert_eq!(history_start(mid), None);
        assert_eq!(history_start("\r\n\r\n> chỉ có trích dẫn\r\n"), Some(4));
        let fwd = "Gửi anh xem.\n---------- Forwarded message ----------\nTừ: a@b.vn\n> x\nchữ\n";
        assert_eq!(history_start(fwd), fwd.find("----------"));
        assert_eq!(history_start("Thư mới, không trích dẫn."), None);
        assert_eq!(history_start(""), None);
    }

    #[test]
    fn folding_for_match_drops_case_and_vietnamese_marks() {
        assert_eq!(fold_for_match("Trần Thị Bình"), "tran thi binh");
        assert_eq!(fold_for_match("ĐỖ Đức"), "do duc");
        assert_eq!(fold_for_match("an@x.vn"), "an@x.vn");
    }

    #[test]
    fn vietnamese_and_english_phrases_are_found_as_written() {
        let body = "Em gửi kèm báo cáo thực tập trong file đính kèm ạ";
        assert_eq!(attachment_mention("", body).as_deref(), Some("gửi kèm"));
        assert_eq!(attachment_mention("", "Báo cáo trong tệp kèm theo.").as_deref(), Some("tệp kèm"));
        assert_eq!(attachment_mention("", "Please find the report ATTACHED.").as_deref(), Some("ATTACHED"));
        assert_eq!(attachment_mention("Gửi file đính kèm", "").as_deref(), Some("đính kèm"));
        // Typed without accents, across a line break.
        assert_eq!(attachment_mention("", "em gui\nkem bai").as_deref(), Some("gui\nkem"));
    }

    #[test]
    fn decomposed_vietnamese_matches_too() {
        let nfd: String = "Em gửi kèm báo cáo".nfd().collect();
        let found = attachment_mention("", &nfd).unwrap();
        assert_eq!(found.nfc().collect::<String>(), "gửi kèm");
    }

    #[test]
    fn whole_words_only() {
        assert_eq!(attachment_mention("", "Tài liệu kèm theo đây").as_deref(), Some("Tài liệu kèm"));
        assert_eq!(attachment_mention("", "unattached wording, reattaching"), None);
        assert_eq!(attachment_mention("", "Giải thưởng kèm"), None);
        assert_eq!(attachment_mention("", "kemtheo"), None);
    }

    #[test]
    fn quoted_history_does_not_count() {
        let reply = "Dạ em cảm ơn thầy.\r\n\r\nVào thứ Hai, thầy đã viết:\r\n> Em xem file đính kèm nhé\r\n>> attached\r\n";
        assert_eq!(attachment_mention("Re: Lịch thi", reply), None);
        let fwd = "Chuyển anh xem.\n---------- Forwarded message ----------\nFrom: a@b.example\nXem file đính kèm.";
        assert_eq!(attachment_mention("Fwd: Hợp đồng", fwd), None);
        let outlook = "OK\n-----Original Message-----\nThe contract is attached.";
        assert_eq!(attachment_mention("", outlook), None);
    }

    #[test]
    fn every_spelling_is_found_with_and_without_tone_marks() {
        for (text, found) in [
            ("Em gửi bài trong tệp đính kèm.", "đính kèm"),
            ("em gui bai trong tep dinh kem", "dinh kem"),
            ("Thầy xem file đính kèm ạ", "xem file"),
            ("File đính kèm là bản cuối.", "đính kèm"),
            ("file dinh kem la ban cuoi", "dinh kem"),
            ("Tệp đính kèm gồm 3 trang.", "đính kèm"),
            ("Em gửi kèm bảng điểm.", "gửi kèm"),
            ("em gui kem bang diem", "gui kem"),
            ("Em nộp kèm theo file báo cáo.", "kèm theo file"),
            ("em nop kem theo tep bao cao", "kem theo tep"),
            ("Em nộp kèm theo bài tập lớn.", "kèm theo bài"),
            ("Em nộp kèm theo báo cáo tuần.", "kèm theo báo cáo"),
            ("em nop kem theo bao cao tuan", "kem theo bao cao"),
            ("Em gửi thầy kèm theo đây.", "kèm theo đây"),
            ("The slides are attached.", "attached"),
            ("See the attachment below.", "attachment"),
            ("Two attachments follow.", "attachments"),
            ("Enclosed is my CV.", "Enclosed"),
        ] {
            assert_eq!(attachment_mention("", text).as_deref(), Some(found), "{text}");
        }
    }

    #[test]
    fn a_bare_kem_theo_is_not_a_file() {
        assert_eq!(attachment_mention("", "Giải thưởng kèm theo một chuyến đi."), None);
        assert_eq!(attachment_mention("", "Em cảm ơn, kèm theo lời chúc sức khỏe."), None);
        assert_eq!(attachment_mention("", "kem theo loi chuc"), None);
    }

    #[test]
    fn a_negated_mention_does_not_count() {
        assert_eq!(attachment_mention("", "Lần này em không đính kèm gì."), None);
        assert_eq!(attachment_mention("", "lan nay em khong dinh kem gi"), None);
        assert_eq!(attachment_mention("", "Thầy không cần gửi kèm tài liệu."), None);
        assert_eq!(attachment_mention("", "em ko gui kem file"), None);
        assert_eq!(attachment_mention("", "No attachment this time."), None);
        assert_eq!(attachment_mention("", "Nothing is attached."), None);
        assert_eq!(attachment_mention("", "The file isn't attached, it is on the drive."), None);
        assert_eq!(attachment_mention("", "The file isn’t attached."), None);
        // `nó` ("it") is not `no`.
        assert_eq!(attachment_mention("", "Bài của nhóm, nó đính kèm ở dưới.").as_deref(), Some("đính kèm"));
        // A negation in another clause, or a later real mention, still counts.
        assert_eq!(attachment_mention("", "Không, em gửi kèm bài ạ.").as_deref(), Some("gửi kèm"));
        let later = "Lần trước em không đính kèm, nay em gửi kèm bài.";
        assert_eq!(attachment_mention("", later).as_deref(), Some("gửi kèm"));
    }

    #[test]
    fn the_signature_does_not_count() {
        let body = "Em chào thầy, em hỏi lịch thi ạ.\n\n-- \nNguyễn An\nXem file đính kèm trong mọi thư";
        assert_eq!(attachment_mention("", body), None);
        assert_eq!(attachment_mention("", "Chào chị\n--\nattachments are scanned"), None);
        // Above the separator it still counts.
        assert_eq!(attachment_mention("", "Em gửi kèm bài.\n-- \nAn").as_deref(), Some("gửi kèm"));
    }

    #[test]
    fn quoted_lines_do_not_count_in_any_spelling() {
        let reply = "Dạ em nhận được rồi ạ.\n\n> em gui kem bai\n> Enclosed is the form\n> kèm theo file\n";
        assert_eq!(attachment_mention("Re: Bài tập", reply), None);
    }

    #[test]
    fn salutation_parts_are_checked_on_the_new_text() {
        let good = "Kính gửi Thầy Nam,\n\nEm là Lan, lớp K65.\nEm xin cảm ơn thầy.\n\nTrân trọng,\nLan";
        assert!(missing_salutation_parts(good, "").is_empty());
        let bare = "Thầy ơi cho em hỏi điểm ạ\n> Kính gửi các em\n> Trân trọng";
        assert_eq!(
            missing_salutation_parts(bare, ""),
            vec![SalutationPart::Greeting, SalutationPart::SelfIntroduction, SalutationPart::Closing]
        );
        // The closing may live in the signature; a greeting must open the message.
        let late = "Em chào thầy.\nKính gửi thầy, em là Minh.";
        assert_eq!(missing_salutation_parts(late, "Trân trọng,\nMinh"), vec![SalutationPart::Greeting]);
    }

    proptest! {
        #[test]
        fn never_panics_and_a_match_is_never_blank(subject in "\\PC{0,40}", body in "(\\PC|\n|>){0,200}") {
            if let Some(found) = attachment_mention(&subject, &body) {
                prop_assert!(!found.trim().is_empty());
            }
            let _ = missing_salutation_parts(&body, &subject);
        }
    }
}
