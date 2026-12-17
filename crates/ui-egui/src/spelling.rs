//! Spelling mistakes shown inside the message being written: the words "Kiểm tra chính tả"
//! found, kept in step with the text as it is edited, underlined in red, with the checker's
//! suggestions and "Bỏ qua" on a right-click.

use std::collections::BTreeSet;
use std::ops::Range;

use vietmail_ports::SpellDiagnostic;

/// One word the checker flagged, at a byte range of the text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mistake {
    pub range: Range<usize>,
    pub word: String,
    /// Replacements, best first (may be empty).
    pub suggestions: Vec<String>,
}

/// The mistakes of one compose window's message.
#[derive(Debug, Default)]
pub struct Spelling {
    mistakes: Vec<Mistake>,
    /// The text the ranges are for.
    seen: String,
    /// Words "Bỏ qua" was pressed on: never flagged again in this window.
    ignored: BTreeSet<String>,
    /// The mistake whose menu is open (right-clicked).
    pub menu: Option<usize>,
}

impl Spelling {
    /// The checker's answer on `checked` (the body sent for checking) becomes the mistakes of
    /// `body` (the body as it is now, possibly edited since), of which the first `written` bytes
    /// are the message: findings past them (in the quoted history) are dropped. Returns how many
    /// are shown.
    pub fn set(&mut self, checked: &str, diagnostics: &[SpellDiagnostic], body: &str, written: usize) -> usize {
        self.mistakes = diagnostics
            .iter()
            .filter_map(|d| {
                let word = checked.get(d.span.start..d.span.end)?;
                (!word.trim().is_empty() && !self.ignored.contains(word)).then(|| Mistake {
                    range: d.span.start..d.span.end,
                    word: word.to_owned(),
                    suggestions: d.suggestions.clone(),
                })
            })
            .collect();
        self.mistakes.sort_by_key(|m| m.range.start);
        self.seen = checked.to_owned();
        self.menu = None;
        self.sync(body);
        self.mistakes.retain(|m| m.range.end <= written);
        self.seen = body.get(..written).unwrap_or(body).to_owned();
        self.mistakes.len()
    }

    /// Follows edits: mistakes the edit touched go away, the ones after it move with the text.
    pub fn sync(&mut self, text: &str) {
        if self.seen == text {
            return;
        }
        rebase(&mut self.mistakes, &self.seen, text);
        text.clone_into(&mut self.seen);
        self.menu = None;
    }

    #[must_use]
    pub fn mistakes(&self) -> &[Mistake] {
        &self.mistakes
    }

    /// The underlined ranges when `text` is the text they were found in (none otherwise).
    #[must_use]
    pub fn ranges_for(&self, text: &str) -> Vec<Range<usize>> {
        if self.seen == text { self.mistakes.iter().map(|m| m.range.clone()).collect() } else { Vec::new() }
    }

    /// The mistake at byte `at` of the text (its ends included).
    #[must_use]
    pub fn at(&self, at: usize) -> Option<usize> {
        self.mistakes.iter().position(|m| m.range.start <= at && at <= m.range.end)
    }

    /// Writes `suggestion` in place of mistake `i` in `text`.
    pub fn replace(&mut self, text: &mut String, i: usize, suggestion: &str) {
        if let Some(m) = self.mistakes.get(i).filter(|m| text.get(m.range.clone()) == Some(m.word.as_str())) {
            text.replace_range(m.range.clone(), suggestion);
        }
        self.sync(text);
    }

    /// "Bỏ qua": the word is not flagged again, here or in later checks of this window.
    pub fn ignore(&mut self, i: usize) {
        if let Some(word) = self.mistakes.get(i).map(|m| m.word.clone()) {
            self.mistakes.retain(|m| m.word != word);
            self.ignored.insert(word);
        }
        self.menu = None;
    }
}

/// Moves `mistakes` (ranges of `old`) onto `new`: the edit is what lies between the common
/// start and the common end of the two texts; a mistake touching it is dropped.
fn rebase(mistakes: &mut Vec<Mistake>, old: &str, new: &str) {
    let mut prefix = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let room = old.len().min(new.len()) - prefix;
    let mut suffix = old.bytes().rev().zip(new.bytes().rev()).take(room).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    mistakes.retain_mut(|m| {
        if m.range.end < prefix {
            true
        } else if m.range.start > old_end {
            m.range = m.range.start - old_end + new_end..m.range.end - old_end + new_end;
            true
        } else {
            false
        }
    });
}

/// `runs` (ordered byte ranges covering a text) cut at the ends of `marks`, each piece telling
/// whether it lies in a mark.
#[must_use]
pub fn split<T: Copy>(runs: &[(Range<usize>, T)], marks: &[Range<usize>]) -> Vec<(Range<usize>, T, bool)> {
    let mut out = Vec::new();
    for (range, style) in runs {
        let mut at = range.start;
        for mark in marks.iter().filter(|m| m.start < range.end && m.end > range.start) {
            let start = mark.start.max(range.start);
            let end = mark.end.min(range.end);
            if at < start {
                out.push((at..start, *style, false));
            }
            out.push((start..end, *style, true));
            at = end;
        }
        if at < range.end || range.is_empty() {
            out.push((at..range.end, *style, false));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use vietmail_ports::{SpellTier, TextSpan};

    use super::*;

    fn found(text: &str, word: &str, suggestion: &str) -> SpellDiagnostic {
        let start = text.find(word).unwrap();
        SpellDiagnostic {
            span: TextSpan { start, end: start + word.len() },
            tier: SpellTier::Typo,
            suggestions: vec![suggestion.to_owned()],
        }
    }

    fn words(s: &Spelling, text: &str) -> Vec<String> {
        s.mistakes().iter().map(|m| text[m.range.clone()].to_owned()).collect()
    }

    #[test]
    fn mistakes_follow_typing_before_and_after_them() {
        let text = "Chào ngừoi bạn, hẹn gặp lai nhé";
        let mut s = Spelling::default();
        let n = s.set(text, &[found(text, "ngừoi", "người"), found(text, "lai", "lại")], text, text.len());
        assert_eq!(n, 2);
        let edited = format!("Xin {text}");
        s.sync(&edited);
        assert_eq!(words(&s, &edited), ["ngừoi", "lai"]);
        let edited = format!("{edited} sớm");
        s.sync(&edited);
        assert_eq!(words(&s, &edited), ["ngừoi", "lai"]);
        let edited = edited.replace("hẹn gặp", "gặp");
        s.sync(&edited);
        assert_eq!(words(&s, &edited), ["ngừoi", "lai"]);
    }

    #[test]
    fn typing_inside_or_against_a_word_drops_it() {
        let text = "một ngừoi tốt";
        let mut s = Spelling::default();
        s.set(text, &[found(text, "ngừoi", "người")], text, text.len());
        s.sync("một ngừoix tốt");
        assert!(s.mistakes().is_empty());
        s.set(text, &[found(text, "ngừoi", "người")], text, text.len());
        s.sync("một ngừi tốt");
        assert!(s.mistakes().is_empty());
    }

    #[test]
    fn replacing_keeps_the_other_mistakes_in_place() {
        let mut text = "ngừoi và lai".to_owned();
        let mut s = Spelling::default();
        let checked = text.clone();
        s.set(&checked, &[found(&text, "ngừoi", "người"), found(&text, "lai", "lại")], &text, text.len());
        s.replace(&mut text, 0, "người");
        assert_eq!(text, "người và lai");
        assert_eq!(words(&s, &text), ["lai"]);
        s.replace(&mut text, 0, "lại");
        assert_eq!(text, "người và lại");
        assert!(s.mistakes().is_empty());
    }

    #[test]
    fn ignored_words_stay_unflagged_in_later_checks() {
        let text = "VietMail và VietMail";
        let first = found(text, "VietMail", "Viet Mail");
        let start = text.rfind("VietMail").unwrap();
        let second = SpellDiagnostic { span: TextSpan { start, end: start + 8 }, ..first.clone() };
        let mut s = Spelling::default();
        assert_eq!(s.set(text, &[first.clone(), second.clone()], text, text.len()), 2);
        s.ignore(1);
        assert!(s.mistakes().is_empty());
        assert_eq!(s.set(text, &[first, second], text, text.len()), 0);
    }

    #[test]
    fn findings_in_the_quoted_history_and_edits_since_the_check_are_handled() {
        let checked = "Chào bnạ\n\n> trích dẫn sai chíh tả";
        let mut s = Spelling::default();
        let body = format!("Ồ {checked}");
        let n = s.set(checked, &[found(checked, "bnạ", "bạn"), found(checked, "chíh", "chính")], &body, "Ồ Chào bnạ".len());
        assert_eq!(n, 1);
        assert_eq!(words(&s, "Ồ Chào bnạ"), ["bnạ"]);
        assert!(s.ranges_for("Ồ Chào bnạ").len() == 1 && s.ranges_for("khác").is_empty());
    }

    #[test]
    fn the_word_under_the_pointer_is_found_at_either_end() {
        let text = "ab ngừoi cd";
        let mut s = Spelling::default();
        s.set(text, &[found(text, "ngừoi", "người")], text, text.len());
        assert_eq!(s.at(3), Some(0));
        assert_eq!(s.at(3 + "ngừoi".len()), Some(0));
        assert_eq!(s.at(1), None);
    }

    #[test]
    fn runs_are_cut_at_the_marks() {
        let runs = [(0..4, 'a'), (4..10, 'b')];
        let cut = split(&runs, &[2..6, 8..9]);
        assert_eq!(
            cut,
            vec![
                (0..2, 'a', false),
                (2..4, 'a', true),
                (4..6, 'b', true),
                (6..8, 'b', false),
                (8..9, 'b', true),
                (9..10, 'b', false)
            ]
        );
        assert_eq!(split(&[(0..0, 'a')], &[]), vec![(0..0, 'a', false)]);
    }
}
