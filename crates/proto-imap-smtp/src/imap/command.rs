//! IMAP command encoding. Every user-controlled string goes through [`Builder::astring`] (atom,
//! quoted or literal, never raw), so no value can inject CRLF or a second command.

use vietmail_core_types::{Keyword, UtcTimestamp};
use vietmail_ports::SearchCriterion;
use zeroize::Zeroizing;

use super::dates::search_date;
use super::uid_set::UidSet;
use super::utf7;

/// Metadata fetched for sync: everything but the body.
pub const FETCH_METADATA: &str = "(UID FLAGS RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])";
/// Metadata plus CONDSTORE `MODSEQ`.
pub const FETCH_METADATA_MODSEQ: &str = "(UID FLAGS MODSEQ RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER])";
/// Gmail metadata: message, thread and label ids too.
pub const FETCH_METADATA_GMAIL: &str =
    "(UID FLAGS MODSEQ RFC822.SIZE INTERNALDATE X-GM-MSGID X-GM-THRID X-GM-LABELS BODY.PEEK[HEADER])";
/// Flags only (flag resync).
pub const FETCH_FLAGS: &str = "(UID FLAGS)";
/// The whole message, without setting `\Seen`.
pub const FETCH_FULL: &str = "(UID BODY.PEEK[])";

/// One encoded command. Between two chunks the client must wait for a `+` continuation
/// (synchronising literal); with `LITERAL+` there is a single chunk. Wiped on drop because
/// `LOGIN` / `AUTHENTICATE` carry credentials.
#[derive(Debug)]
pub struct Encoded {
    pub tag: String,
    pub chunks: Vec<Zeroizing<Vec<u8>>>,
}

/// Adds or removes flags/labels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreOp {
    Add,
    Remove,
}

/// Allocates tags and encodes commands.
#[derive(Debug, Default)]
pub struct Encoder {
    counter: u32,
    literal_plus: bool,
}

/// Builds one command line.
#[derive(Debug)]
pub struct Builder {
    tag: String,
    chunks: Vec<Zeroizing<Vec<u8>>>,
    cur: Zeroizing<Vec<u8>>,
    literal_plus: bool,
}

impl Builder {
    /// Appends ` word` (a protocol keyword or a value already known to be a safe atom).
    fn atom(&mut self, word: &str) -> &mut Self {
        self.cur.push(b' ');
        self.cur.extend_from_slice(word.as_bytes());
        self
    }

    /// Appends ` value` as an atom, a quoted string or a literal, whichever is safe.
    fn astring(&mut self, value: &[u8]) -> &mut Self {
        self.cur.push(b' ');
        self.astring_raw(value);
        self
    }

    fn astring_raw(&mut self, value: &[u8]) {
        let atom_ok = !value.is_empty()
            && value.iter().all(|&c| c.is_ascii_graphic() && !b"(){ %*\"\\]".contains(&c))
            && !value.eq_ignore_ascii_case(b"NIL");
        if atom_ok {
            self.cur.extend_from_slice(value);
        } else if value.iter().all(|&c| (0x20..0x7f).contains(&c)) {
            self.cur.push(b'"');
            for &c in value {
                if c == b'"' || c == b'\\' {
                    self.cur.push(b'\\');
                }
                self.cur.push(c);
            }
            self.cur.push(b'"');
        } else {
            self.literal_raw(value);
        }
    }

    /// ` {n}` + bytes.
    fn literal(&mut self, value: &[u8]) -> &mut Self {
        self.cur.push(b' ');
        self.literal_raw(value);
        self
    }

    fn literal_raw(&mut self, value: &[u8]) {
        if self.literal_plus {
            self.cur.extend_from_slice(format!("{{{}+}}\r\n", value.len()).as_bytes());
            self.cur.extend_from_slice(value);
        } else {
            self.cur.extend_from_slice(format!("{{{}}}\r\n", value.len()).as_bytes());
            let done = std::mem::take(&mut self.cur);
            self.chunks.push(done);
            self.cur.extend_from_slice(value);
        }
    }

    /// A mailbox name (`INBOX` canonical, others modified UTF-7).
    fn mailbox(&mut self, name: &str) -> &mut Self {
        if name.eq_ignore_ascii_case("INBOX") {
            return self.atom("INBOX");
        }
        let wire = utf7::encode(name);
        self.astring(wire.as_bytes())
    }

    /// `(a b c)` of already-encoded items.
    fn list(&mut self, items: &[String]) -> &mut Self {
        self.cur.extend_from_slice(b" (");
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                self.cur.push(b' ');
            }
            self.cur.extend_from_slice(item.as_bytes());
        }
        self.cur.push(b')');
        self
    }

    fn finish(mut self) -> Encoded {
        self.cur.extend_from_slice(b"\r\n");
        self.chunks.push(self.cur);
        Encoded { tag: self.tag, chunks: self.chunks }
    }
}

impl Encoder {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Use non-synchronising literals (server advertised `LITERAL+`).
    pub const fn set_literal_plus(&mut self, on: bool) {
        self.literal_plus = on;
    }

    fn begin(&mut self, name: &str) -> Builder {
        self.counter = self.counter.wrapping_add(1);
        let tag = format!("V{}", self.counter);
        let mut cur = Zeroizing::new(Vec::with_capacity(64));
        cur.extend_from_slice(tag.as_bytes());
        cur.push(b' ');
        cur.extend_from_slice(name.as_bytes());
        Builder { tag, chunks: Vec::new(), cur, literal_plus: self.literal_plus }
    }

    pub fn simple(&mut self, name: &str) -> Encoded {
        self.begin(name).finish()
    }

    pub fn capability(&mut self) -> Encoded {
        self.simple("CAPABILITY")
    }

    pub fn starttls(&mut self) -> Encoded {
        self.simple("STARTTLS")
    }

    pub fn noop(&mut self) -> Encoded {
        self.simple("NOOP")
    }

    pub fn logout(&mut self) -> Encoded {
        self.simple("LOGOUT")
    }

    pub fn idle(&mut self) -> Encoded {
        self.simple("IDLE")
    }

    /// Ends `IDLE` (untagged line).
    #[must_use]
    pub fn idle_done() -> &'static [u8] {
        b"DONE\r\n"
    }

    pub fn login(&mut self, user: &str, password: &str) -> Encoded {
        let mut b = self.begin("LOGIN");
        b.astring(user.as_bytes()).astring(password.as_bytes());
        b.finish()
    }

    /// `AUTHENTICATE <mech> <initial-response>` (SASL-IR, RFC 4959).
    pub fn authenticate(&mut self, mechanism: &str, initial_response_b64: &str) -> Encoded {
        let mut b = self.begin("AUTHENTICATE");
        b.atom(mechanism).atom(if initial_response_b64.is_empty() { "=" } else { initial_response_b64 });
        b.finish()
    }

    pub fn enable(&mut self, extensions: &[&str]) -> Encoded {
        let mut b = self.begin("ENABLE");
        for e in extensions {
            b.atom(e);
        }
        b.finish()
    }

    /// `LIST "" "*" RETURN (SPECIAL-USE)` when supported.
    pub fn list_all(&mut self, special_use: bool) -> Encoded {
        let mut b = self.begin("LIST");
        b.atom("\"\" \"*\"");
        if special_use {
            b.atom("RETURN (SPECIAL-USE)");
        }
        b.finish()
    }

    /// `SELECT` with `CONDSTORE` or `QRESYNC (uidvalidity modseq)`.
    pub fn select(&mut self, mailbox: &str, condstore: bool, qresync: Option<(u32, u64)>) -> Encoded {
        let mut b = self.begin("SELECT");
        b.mailbox(mailbox);
        if let Some((uidvalidity, modseq)) = qresync {
            b.atom(&format!("(QRESYNC ({uidvalidity} {modseq}))"));
        } else if condstore {
            b.atom("(CONDSTORE)");
        }
        b.finish()
    }

    /// `UID FETCH set items [(CHANGEDSINCE m [VANISHED])]`.
    pub fn uid_fetch(&mut self, set: &UidSet, items: &str, changed_since: Option<u64>, vanished: bool) -> Encoded {
        let mut b = self.begin("UID FETCH");
        b.atom(&set.to_string()).atom(items);
        if let Some(m) = changed_since {
            b.atom(&if vanished { format!("(CHANGEDSINCE {m} VANISHED)") } else { format!("(CHANGEDSINCE {m})") });
        }
        b.finish()
    }

    /// `UID STORE set [(UNCHANGEDSINCE m)] ±FLAGS.SILENT (flags)`.
    pub fn uid_store_flags(&mut self, set: &UidSet, op: StoreOp, flags: &[String], unchanged_since: Option<u64>) -> Encoded {
        let mut b = self.begin("UID STORE");
        b.atom(&set.to_string());
        if let Some(m) = unchanged_since {
            b.atom(&format!("(UNCHANGEDSINCE {m})"));
        }
        b.atom(match op {
            StoreOp::Add => "+FLAGS.SILENT",
            StoreOp::Remove => "-FLAGS.SILENT",
        });
        b.list(flags);
        b.finish()
    }

    /// Gmail `UID STORE set ±X-GM-LABELS (labels)`: system labels (`\Inbox`) as atoms, user
    /// labels modified UTF-7.
    pub fn uid_store_gmail_labels(&mut self, set: &UidSet, op: StoreOp, labels: &[String]) -> Encoded {
        let mut b = self.begin("UID STORE");
        b.atom(&set.to_string()).atom(match op {
            StoreOp::Add => "+X-GM-LABELS.SILENT",
            StoreOp::Remove => "-X-GM-LABELS.SILENT",
        });
        b.cur.extend_from_slice(b" (");
        for (i, label) in labels.iter().enumerate() {
            if i > 0 {
                b.cur.push(b' ');
            }
            if label.starts_with('\\') && label.bytes().skip(1).all(|c| c.is_ascii_alphabetic()) {
                b.cur.extend_from_slice(label.as_bytes());
            } else {
                let wire = utf7::encode(label);
                b.astring_raw(wire.as_bytes());
            }
        }
        b.cur.push(b')');
        b.finish()
    }

    pub fn uid_move(&mut self, set: &UidSet, destination: &str) -> Encoded {
        let mut b = self.begin("UID MOVE");
        b.atom(&set.to_string()).mailbox(destination);
        b.finish()
    }

    pub fn uid_copy(&mut self, set: &UidSet, destination: &str) -> Encoded {
        let mut b = self.begin("UID COPY");
        b.atom(&set.to_string()).mailbox(destination);
        b.finish()
    }

    /// UIDPLUS `UID EXPUNGE set`: expunges only these messages.
    pub fn uid_expunge(&mut self, set: &UidSet) -> Encoded {
        let mut b = self.begin("UID EXPUNGE");
        b.atom(&set.to_string());
        b.finish()
    }

    pub fn create(&mut self, mailbox: &str) -> Encoded {
        let mut b = self.begin("CREATE");
        b.mailbox(mailbox);
        b.finish()
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Encoded {
        let mut b = self.begin("RENAME");
        b.mailbox(from).mailbox(to);
        b.finish()
    }

    pub fn delete(&mut self, mailbox: &str) -> Encoded {
        let mut b = self.begin("DELETE");
        b.mailbox(mailbox);
        b.finish()
    }

    /// `NAMESPACE` (RFC 2342).
    pub fn namespace(&mut self) -> Encoded {
        self.begin("NAMESPACE").finish()
    }

    pub fn myrights(&mut self, mailbox: &str) -> Encoded {
        let mut b = self.begin("MYRIGHTS");
        b.mailbox(mailbox);
        b.finish()
    }

    /// `APPEND mailbox (flags) {n}` + message.
    pub fn append(&mut self, mailbox: &str, flags: &[String], message: &[u8]) -> Encoded {
        let mut b = self.begin("APPEND");
        b.mailbox(mailbox).list(flags).literal(message);
        b.finish()
    }

    /// `UID SEARCH [CHARSET UTF-8] keys` (all criteria ANDed).
    pub fn uid_search(&mut self, criteria: &[SearchCriterion]) -> Encoded {
        let mut b = self.begin("UID SEARCH");
        if criteria.iter().any(needs_utf8) {
            b.atom("CHARSET UTF-8");
        }
        if criteria.is_empty() {
            b.atom("ALL");
        }
        for c in criteria {
            search_key(&mut b, c);
        }
        b.finish()
    }

    /// `UID SEARCH SINCE <date>` (sync window start).
    pub fn uid_search_since(&mut self, since: UtcTimestamp) -> Encoded {
        self.uid_search(&[SearchCriterion::After(since)])
    }

    /// Gmail: find a message in the selected mailbox by `X-GM-MSGID`.
    pub fn uid_search_gmail_msgid(&mut self, msgid: u64) -> Encoded {
        let mut b = self.begin("UID SEARCH");
        b.atom("X-GM-MSGID").atom(&msgid.to_string());
        b.finish()
    }
}

/// The IMAP flag for a keyword: system keywords become `\Flags`, others stay keywords.
#[must_use]
pub fn keyword_to_flag(k: &Keyword) -> String {
    match k.as_str() {
        "$seen" => "\\Seen".to_owned(),
        "$flagged" => "\\Flagged".to_owned(),
        "$answered" => "\\Answered".to_owned(),
        "$draft" => "\\Draft".to_owned(),
        "$deleted" => "\\Deleted".to_owned(),
        other => other.to_owned(),
    }
}

/// Whether a criterion carries non-ASCII text (`CHARSET UTF-8` needed).
fn needs_utf8(c: &SearchCriterion) -> bool {
    match c {
        SearchCriterion::Text(s) | SearchCriterion::From(s) | SearchCriterion::To(s) | SearchCriterion::Subject(s) => {
            !s.is_ascii()
        }
        SearchCriterion::Not(inner) => needs_utf8(inner),
        _ => false,
    }
}

/// One `SEARCH` key (RFC 3501 §6.4.4).
fn search_key(b: &mut Builder, c: &SearchCriterion) {
    match c {
        SearchCriterion::Text(s) => b.atom("TEXT").astring(s.as_bytes()),
        SearchCriterion::From(s) => b.atom("FROM").astring(s.as_bytes()),
        SearchCriterion::To(s) => b.atom("TO").astring(s.as_bytes()),
        SearchCriterion::Subject(s) => b.atom("SUBJECT").astring(s.as_bytes()),
        // No standard key; a mixed multipart is the usual sign of an attachment.
        SearchCriterion::HasAttachment => b.atom("HEADER Content-Type \"multipart/mixed\""),
        SearchCriterion::Unread => b.atom("UNSEEN"),
        SearchCriterion::Flagged => b.atom("FLAGGED"),
        SearchCriterion::After(t) => b.atom("SINCE").atom(&search_date(*t)),
        SearchCriterion::Before(t) => b.atom("BEFORE").atom(&search_date(*t)),
        SearchCriterion::Not(inner) => {
            b.atom("NOT");
            search_key(b, inner);
            b
        }
    };
}

/// The keyword for an IMAP flag (`\Recent` and unknown system flags are dropped).
#[must_use]
pub fn flag_to_keyword(flag: &str) -> Option<Keyword> {
    let lower = flag.to_ascii_lowercase();
    let kw = match lower.as_str() {
        "\\seen" => "$seen",
        "\\flagged" => "$flagged",
        "\\answered" => "$answered",
        "\\draft" => "$draft",
        "\\deleted" => "$deleted",
        s if s.starts_with('\\') => return None,
        s => s,
    };
    Keyword::new(kw).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wire(e: &Encoded) -> String {
        e.chunks.iter().map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn values_cannot_inject_commands() {
        let mut enc = Encoder::new();
        let e = enc.login("me@x.example", "p\"w\\d\r\nV9 DELETE INBOX");
        assert_eq!(e.tag, "V1");
        // CR/LF force a literal: the injected text is data, never a new command line.
        let pw = "p\"w\\d\r\nV9 DELETE INBOX";
        assert_eq!(wire(&e), format!("V1 LOGIN me@x.example {{{}}}\r\n|{pw}\r\n", pw.len()));
        enc.set_literal_plus(true);
        let e = enc.login("a b", "\"q\"");
        assert_eq!(wire(&e), "V2 LOGIN \"a b\" \"\\\"q\\\"\"\r\n");
        let e = enc.login("nil", "x");
        assert_eq!(wire(&e), "V3 LOGIN \"nil\" x\r\n");
    }

    #[test]
    fn mailbox_names_are_modified_utf7() {
        let mut enc = Encoder::new();
        assert_eq!(wire(&enc.create("Khách hàng")), "V1 CREATE \"Kh&AOE-ch h&AOA-ng\"\r\n");
        assert_eq!(wire(&enc.rename("Khách hàng", "Khách hàng 2026")), "V2 RENAME \"Kh&AOE-ch h&AOA-ng\" \"Kh&AOE-ch h&AOA-ng 2026\"\r\n");
        assert_eq!(wire(&enc.select("inbox", true, None)), "V3 SELECT INBOX (CONDSTORE)\r\n");
        assert_eq!(wire(&enc.select("A", false, Some((67_890_007, 90_060_115)))), "V4 SELECT A (QRESYNC (67890007 90060115))\r\n");
    }

    #[test]
    fn conditional_store_and_gmail_labels() {
        let mut enc = Encoder::new();
        let set = UidSet::from_uids(&[7]);
        assert_eq!(
            wire(&enc.uid_store_flags(&set, StoreOp::Add, &["vm-status-open".into()], Some(12_345))),
            "V1 UID STORE 7 (UNCHANGEDSINCE 12345) +FLAGS.SILENT (vm-status-open)\r\n"
        );
        assert_eq!(
            wire(&enc.uid_store_gmail_labels(&set, StoreOp::Add, &["Quan trọng".into(), "\\Inbox".into()])),
            "V2 UID STORE 7 +X-GM-LABELS.SILENT (\"Quan tr&Hs0-ng\" \\Inbox)\r\n"
        );
    }

    #[test]
    fn search_append_and_literals() {
        let mut enc = Encoder::new();
        enc.set_literal_plus(true);
        let e = enc.uid_search(&[SearchCriterion::Subject("báo cáo".into()), SearchCriterion::Unread]);
        let expected = format!("V1 UID SEARCH CHARSET UTF-8 SUBJECT {{{}+}}\r\nbáo cáo UNSEEN\r\n", "báo cáo".len());
        assert_eq!(wire(&e), expected);
        let e = enc.append("Drafts", &["\\Draft".into()], b"Subject: x\r\n\r\nhi");
        assert_eq!(wire(&e), "V2 APPEND Drafts (\\Draft) {16+}\r\nSubject: x\r\n\r\nhi\r\n");
        let after = UtcTimestamp::parse_rfc3339("2026-11-01T00:00:00Z").unwrap();
        assert_eq!(wire(&enc.uid_search(&[SearchCriterion::After(after)])), "V3 UID SEARCH SINCE 1-Nov-2026\r\n");
        let not = SearchCriterion::Not(Box::new(SearchCriterion::From("quảng cáo".into())));
        assert_eq!(
            wire(&enc.uid_search(&[
                not,
                SearchCriterion::Flagged,
                SearchCriterion::Not(Box::new(SearchCriterion::Unread))
            ])),
            format!(
                "V4 UID SEARCH CHARSET UTF-8 NOT FROM {{{}+}}\r\nquảng cáo FLAGGED NOT UNSEEN\r\n",
                "quảng cáo".len()
            )
        );
    }

    #[test]
    fn flags_map_both_ways() {
        let seen = Keyword::new("$seen").unwrap();
        assert_eq!(keyword_to_flag(&seen), "\\Seen");
        assert_eq!(flag_to_keyword("\\SEEN"), Some(seen));
        assert_eq!(flag_to_keyword("\\Recent"), None);
        assert_eq!(flag_to_keyword("$Forwarded"), Keyword::new("$forwarded").ok());
    }
}
