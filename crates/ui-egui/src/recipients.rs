//! The recipient fields of the compose window (Đến, Cc, Bcc) as chips, Gmail style: what the
//! user types becomes a chip on `,` `;`, Enter, a paste or leaving the field; a chip whose
//! address cannot be right is shown red and blocks sending. Pure logic, no egui.
//!
//! Suggestions come from the people the user wrote to ([`vietmail_engine::Query::Correspondents`]),
//! matched on name and address without case or Vietnamese diacritics.

use vietmail_core_types::EmailAddress;
use vietmail_model::compose::fold_for_match;

/// How many suggestions the popup lists.
pub const SUGGESTIONS: usize = 6;

/// One recipient as a chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chip {
    pub addr: EmailAddress,
    /// [`valid_address`] of `addr.addr`.
    pub valid: bool,
}

impl Chip {
    #[must_use]
    pub fn new(addr: EmailAddress) -> Self {
        let valid = valid_address(&addr.addr);
        Self { addr, valid }
    }

    /// The name when there is one, else the address.
    #[must_use]
    pub fn label(&self) -> &str {
        self.addr.name.as_deref().map(str::trim).filter(|n| !n.is_empty()).unwrap_or(&self.addr.addr)
    }
}

/// A recipient field: chips plus the text being typed after them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecipientField {
    pub chips: Vec<Chip>,
    pub input: String,
}

impl RecipientField {
    /// Chips for the stored addresses (valid or not: a wrong one shows red).
    #[must_use]
    pub fn from_list(list: &[EmailAddress]) -> Self {
        Self { chips: list.iter().cloned().map(Chip::new).collect(), input: String::new() }
    }

    /// Nothing entered: no chip and no text.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.chips.is_empty() && self.input.trim().is_empty()
    }

    /// Turns the whole typed text into chips (Enter, leaving the field). Returns whether any
    /// chip was added.
    pub fn commit(&mut self) -> bool {
        let entries = split_entries(&self.input);
        self.input.clear();
        let added = !entries.is_empty();
        for a in entries {
            self.push(a);
        }
        added
    }

    /// While typing: everything before the last `,` `;` or line break becomes chips (a typed
    /// separator, a pasted list); the text after it stays in the field. Separators inside a
    /// quoted name (`"Nguyễn, An" <an@x.vn>`) do not count.
    pub fn commit_separated(&mut self) -> bool {
        let Some(cut) = last_separator(&self.input) else { return false };
        let head: String = self.input.get(..cut).unwrap_or_default().to_owned();
        let tail = self.input.get(cut + 1..).unwrap_or_default().trim_start().to_owned();
        self.input = head;
        let added = self.commit();
        self.input = tail;
        added
    }

    /// Adds an address unless a chip already holds it.
    pub fn push(&mut self, addr: EmailAddress) {
        if !self.chips.iter().any(|c| c.addr.same_mailbox(&addr)) {
            self.chips.push(Chip::new(addr));
        }
    }

    /// Takes a suggestion: it replaces the text being typed.
    pub fn pick(&mut self, addr: EmailAddress) {
        self.input.clear();
        self.push(addr);
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.chips.len() {
            self.chips.remove(i);
        }
    }

    /// Backspace in an empty field removes the last chip.
    pub fn pop_last(&mut self) -> Option<Chip> {
        if self.input.is_empty() { self.chips.pop() } else { None }
    }

    /// Double-click: the chip goes back into the field to be corrected (the text typed so far
    /// becomes chips first).
    pub fn edit(&mut self, i: usize) {
        if i >= self.chips.len() {
            return;
        }
        self.commit();
        let chip = self.chips.remove(i);
        self.input = display(&chip.addr);
    }

    /// Every address, the chips and what is still typed, so a save never loses the text that
    /// has not become a chip yet.
    #[must_use]
    pub fn addresses(&self) -> Vec<EmailAddress> {
        let mut list: Vec<EmailAddress> = self.chips.iter().map(|c| c.addr.clone()).collect();
        list.extend(split_entries(&self.input));
        list
    }

    /// The first address that cannot be right (a chip, or the text still typed).
    #[must_use]
    pub fn first_invalid(&self) -> Option<String> {
        self.chips
            .iter()
            .find(|c| !c.valid)
            .map(|c| c.addr.addr.clone())
            .or_else(|| split_entries(&self.input).into_iter().find(|a| !valid_address(&a.addr)).map(|a| a.addr))
    }

    /// Whether a chip holds this address.
    #[must_use]
    pub fn contains(&self, addr: &EmailAddress) -> bool {
        self.chips.iter().any(|c| c.addr.same_mailbox(addr))
    }
}

/// An address that can be sent to: one `@`, a non-empty local part, a domain with a dot and no
/// empty label, ASCII only, no spaces, control characters or `< > , ; " ( ) [ ] \`. Stricter
/// than the MIME builder: a Telex/VNI slip (`ăn@x.vn`) or a missing domain shows red at once.
#[must_use]
pub fn valid_address(addr: &str) -> bool {
    let Some((local, domain)) = addr.split_once('@') else { return false };
    let allowed = |c: char| c.is_ascii_graphic() && !matches!(c, '<' | '>' | ',' | ';' | '"' | '(' | ')' | '[' | ']' | '\\');
    !local.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && domain.split('.').all(|label| !label.is_empty())
        && addr.chars().all(allowed)
}

/// `Tên <a@b>` → the address with its name; `a@b` → the address alone. Blank → `None`.
#[must_use]
pub fn parse_entry(entry: &str) -> Option<EmailAddress> {
    let s = entry.trim();
    if s.is_empty() {
        return None;
    }
    Some(match s.rsplit_once('<') {
        Some((name, rest)) => {
            let mut a = EmailAddress::new(rest.trim_end_matches('>').trim());
            let name = name.trim().trim_matches('"').trim();
            if !name.is_empty() {
                a.name = Some(name.to_owned());
            }
            a
        }
        None => EmailAddress::new(s.trim_matches(|c| c == '<' || c == '>')),
    })
}

/// A list typed or pasted as `a, Tên <b>; c` (line breaks count too; quoted names may hold
/// commas). Bare addresses separated only by spaces (a pasted column, whose line breaks the
/// one-line field turned into spaces) are split too.
#[must_use]
pub fn split_entries(text: &str) -> Vec<EmailAddress> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let add = |entry: &str, out: &mut Vec<EmailAddress>| {
        if !entry.contains('<') && entry.matches('@').count() > 1 {
            out.extend(entry.split_whitespace().filter_map(parse_entry));
        } else {
            out.extend(parse_entry(entry));
        }
    };
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' | ';' | '\n' | '\r' if !quoted => {
                add(text.get(start..i).unwrap_or_default(), &mut out);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    add(text.get(start..).unwrap_or_default(), &mut out);
    out
}

/// Byte offset of the last separator outside quotes.
fn last_separator(text: &str) -> Option<usize> {
    let mut quoted = false;
    let mut last = None;
    for (i, c) in text.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' | ';' | '\n' | '\r' if !quoted => last = Some(i),
            _ => {}
        }
    }
    last
}

/// How an address is written back into the field: `Tên <a@b>` or `a@b`.
#[must_use]
pub fn display(a: &EmailAddress) -> String {
    match a.name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() => format!("{name} <{}>", a.addr),
        _ => a.addr.clone(),
    }
}

/// Up to `n` people whose name or address contains `query` (case and diacritics ignored),
/// in the given (ranked) order, leaving out addresses already in `taken`.
#[must_use]
pub fn suggest<'a>(people: &'a [EmailAddress], query: &str, taken: &[&RecipientField], n: usize) -> Vec<&'a EmailAddress> {
    let q = fold_for_match(query.trim());
    if q.is_empty() {
        return Vec::new();
    }
    people
        .iter()
        .filter(|p| !taken.iter().any(|f| f.contains(p)))
        .filter(|p| {
            fold_for_match(&p.addr).contains(&q) || p.name.as_deref().is_some_and(|name| fold_for_match(name).contains(&q))
        })
        .take(n)
        .collect()
}

/// The "Từ" row is shown only when there is another account to send from.
#[must_use]
pub const fn shows_from(accounts: usize) -> bool {
    accounts >= 2
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn addresses_are_checked_strictly() {
        for ok in ["minh@y.vn", "binh.tran+cv@vietsoft.com.vn", "a@b.co"] {
            assert!(valid_address(ok), "{ok}");
        }
        for bad in ["an@x", "a b@x.vn", "abc@", "@x.vn", "a@@x.vn", "a@x..vn", "a@.x.vn", "ăn@x.vn", "a@x.vn,", "", "minh"] {
            assert!(!valid_address(bad), "{bad}");
        }
        // The name is not part of the address.
        let named = parse_entry("\"Lê Minh\" <minh@y.vn>").unwrap();
        assert_eq!((named.name.as_deref(), named.addr.as_str()), (Some("Lê Minh"), "minh@y.vn"));
        assert!(Chip::new(named).valid);
    }

    #[test]
    fn typing_a_separator_or_pasting_a_list_makes_chips_and_keeps_the_rest() {
        let mut f = RecipientField { input: "an@x.vn,".into(), ..RecipientField::default() };
        assert!(f.commit_separated());
        assert_eq!((f.chips.len(), f.input.as_str()), (1, ""));

        f.input = "Trần Thị Bình <binh@x.vn>; \"Nguyễn, An\" <an2@x.vn>\nabc@, le".into();
        assert!(f.commit_separated());
        let labels: Vec<&str> = f.chips.iter().map(Chip::label).collect();
        assert_eq!(labels, ["an@x.vn", "Trần Thị Bình", "Nguyễn, An", "abc@"]);
        assert_eq!(f.input, "le", "still being typed");
        assert!(!f.chips[3].valid);
        assert_eq!(f.first_invalid().as_deref(), Some("abc@"));

        // Leaving the field turns the rest into a chip; a duplicate is not added twice.
        f.input = "AN@x.vn".into();
        f.commit();
        assert_eq!(f.chips.len(), 4);
        assert!(f.input.is_empty());
        // A pasted column arrives with spaces for line breaks.
        let mut pasted = RecipientField { input: "x@a.vn y@b.vn  z@c.vn".into(), ..RecipientField::default() };
        pasted.commit();
        assert_eq!(pasted.chips.iter().map(|c| c.addr.addr.as_str()).collect::<Vec<_>>(), ["x@a.vn", "y@b.vn", "z@c.vn"]);
        // No separator: nothing happens while typing.
        f.input = "nguyen".into();
        assert!(!f.commit_separated());
        assert_eq!(f.input, "nguyen");
    }

    #[test]
    fn backspace_removes_the_last_chip_and_double_click_edits_one() {
        let mut f = RecipientField::from_list(&[EmailAddress::new("a@x.vn"), EmailAddress::with_name("Bình", "b@x.vn")]);
        f.input = "c".into();
        assert_eq!(f.pop_last(), None, "only in an empty field");
        f.input.clear();
        assert_eq!(f.pop_last().map(|c| c.addr.addr), Some("b@x.vn".into()));
        f.push(EmailAddress::with_name("Bình", "b@x.vn"));
        f.input = "d@x.vn".into();
        f.edit(1);
        assert_eq!(f.input, "Bình <b@x.vn>");
        assert_eq!(f.chips.iter().map(|c| c.addr.addr.as_str()).collect::<Vec<_>>(), ["a@x.vn", "d@x.vn"]);
        f.remove(0);
        f.remove(9);
        assert_eq!(f.chips.len(), 1);
    }

    #[test]
    fn addresses_include_the_text_not_yet_a_chip() {
        let mut f = RecipientField::from_list(&[EmailAddress::new("a@x.vn")]);
        f.input = "Bình <b@x.vn>, c@x".into();
        let all: Vec<String> = f.addresses().into_iter().map(|a| a.addr).collect();
        assert_eq!(all, ["a@x.vn", "b@x.vn", "c@x"]);
        assert_eq!(f.first_invalid().as_deref(), Some("c@x"));
        assert!(!f.is_empty());
        assert!(RecipientField { input: "  ".into(), ..RecipientField::default() }.is_empty());
        // A field round-trips the stored list exactly (names kept).
        let list = vec![EmailAddress::with_name("Trần Bình", "binh@x.vn"), EmailAddress::new("sai@")];
        assert_eq!(RecipientField::from_list(&list).addresses(), list);
    }

    #[test]
    fn suggestions_match_without_diacritics_skip_chips_and_keep_the_ranking() {
        let people = vec![
            EmailAddress::with_name("Trần Thị Bình", "binh.tran@vietsoft.vn"),
            EmailAddress::with_name("Lê Minh", "le.minh@vietsoft.vn"),
            EmailAddress::new("binh.do@partner.vn"),
            EmailAddress::with_name("Đỗ Đức", "duc@x.vn"),
        ];
        let to = RecipientField::from_list(&[EmailAddress::new("Binh.Do@partner.vn")]);
        let cc = RecipientField::default();
        let hits: Vec<&str> = suggest(&people, "binh", &[&to, &cc], SUGGESTIONS).iter().map(|a| a.addr.as_str()).collect();
        assert_eq!(hits, ["binh.tran@vietsoft.vn"], "the one already in Đến is left out");
        let hits: Vec<&str> = suggest(&people, "Bình", &[&cc], SUGGESTIONS).iter().map(|a| a.addr.as_str()).collect();
        assert_eq!(hits, ["binh.tran@vietsoft.vn", "binh.do@partner.vn"], "engine order kept");
        assert_eq!(suggest(&people, "duc", &[], SUGGESTIONS).len(), 1);
        assert_eq!(suggest(&people, "vietsoft", &[], 1).len(), 1, "at most n");
        assert!(suggest(&people, " ", &[], SUGGESTIONS).is_empty());
    }

    #[test]
    fn the_from_row_needs_a_second_account() {
        assert!(!shows_from(0));
        assert!(!shows_from(1));
        assert!(shows_from(2));
    }
}
