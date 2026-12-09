//! The inverted word index.

use std::collections::{BTreeMap, HashMap, HashSet};

use vietmail_core_types::{EmailAddress, MailboxId, MessageId, UtcTimestamp};

use crate::query::{Query, Term};
use crate::{Field, tokenize};

/// Body text beyond this many bytes is not indexed (bounds memory per message).
const MAX_INDEXED_BODY_BYTES: usize = 1024 * 1024;
/// Attachment text beyond this many bytes per message is not indexed.
const MAX_INDEXED_ATTACHMENT_TEXT_BYTES: usize = 2 * 1024 * 1024;

/// What the index learns about one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexDocument {
    pub id: MessageId,
    /// Every local mailbox (folder or label) holding the message, for scoped searches.
    pub mailboxes: Vec<MailboxId>,
    pub subject: String,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    /// Plain-text body (the HTML part already reduced to text by the caller).
    pub body: Option<String>,
    pub attachment_names: Vec<String>,
    /// The text read from the attachments (never for an encrypted message).
    pub attachment_text: Vec<String>,
    pub has_attachment: bool,
    pub received_at: UtcTimestamp,
    pub unread: bool,
    /// S/MIME or OpenPGP encrypted: body and attachment names are never indexed.
    pub encrypted: bool,
}

#[derive(Debug, Clone)]
struct DocMeta {
    mailboxes: Vec<MailboxId>,
    received_at: UtcTimestamp,
    unread: bool,
    has_attachment: bool,
    /// Indexed words, to remove the postings on update.
    words: Vec<String>,
}

/// An in-memory inverted index: word → message → fields containing it.
#[derive(Debug, Default, Clone)]
pub struct SearchIndex {
    postings: BTreeMap<String, HashMap<MessageId, u8>>,
    docs: HashMap<MessageId, DocMeta>,
}

impl SearchIndex {
    /// An empty index.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of indexed messages.
    #[must_use]
    pub fn len(&self) -> usize {
        self.docs.len()
    }

    /// Whether no message is indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Adds or replaces a message.
    pub fn upsert(&mut self, doc: &IndexDocument) {
        self.remove(doc.id);
        let mut fields: HashMap<String, u8> = HashMap::new();
        let mut add = |text: &str, field: Field| {
            for word in tokenize(text) {
                *fields.entry(word).or_default() |= field.bit();
            }
        };
        add(&doc.subject, Field::Subject);
        for (list, field) in [(&doc.from, Field::From), (&doc.to, Field::To), (&doc.cc, Field::Cc)] {
            for a in list {
                add(a.name.as_deref().unwrap_or_default(), field);
                add(&a.addr, field);
            }
        }
        if !doc.encrypted {
            if let Some(body) = &doc.body {
                add(truncate_to_char_boundary(body, MAX_INDEXED_BODY_BYTES), Field::Body);
            }
            for name in &doc.attachment_names {
                add(name, Field::Attachment);
            }
            let mut left = MAX_INDEXED_ATTACHMENT_TEXT_BYTES;
            for text in &doc.attachment_text {
                let part = truncate_to_char_boundary(text, left);
                add(part, Field::AttachmentText);
                left -= part.len();
            }
        }
        for (word, mask) in &fields {
            self.postings.entry(word.clone()).or_default().insert(doc.id, *mask);
        }
        self.docs.insert(
            doc.id,
            DocMeta {
                mailboxes: doc.mailboxes.clone(),
                received_at: doc.received_at,
                unread: doc.unread,
                has_attachment: doc.has_attachment,
                words: fields.into_keys().collect(),
            },
        );
    }

    /// Removes a message; unknown ids are ignored.
    pub fn remove(&mut self, id: MessageId) {
        let Some(meta) = self.docs.remove(&id) else { return };
        for word in meta.words {
            if let Some(p) = self.postings.get_mut(&word) {
                p.remove(&id);
                if p.is_empty() {
                    self.postings.remove(&word);
                }
            }
        }
    }

    /// Records a read/unread change without re-indexing the text.
    pub fn set_unread(&mut self, id: MessageId, unread: bool) {
        if let Some(meta) = self.docs.get_mut(&id) {
            meta.unread = unread;
        }
    }

    /// Whether `word` (already normalised) is in the index at all. Lets callers and tests check
    /// that nothing secret was indexed.
    #[must_use]
    pub fn contains_word(&self, word: &str) -> bool {
        self.postings.contains_key(word)
    }

    /// Messages matching every term of `query`, newest first, optionally limited to one
    /// mailbox (`None`: the whole account).
    #[must_use]
    pub fn search(&self, query: &Query, mailbox: Option<MailboxId>) -> Vec<MessageId> {
        let mut candidates: Option<HashSet<MessageId>> = None;
        for term in &query.terms {
            let (words, mask) = match term {
                Term::Text(words) => (words, u8::MAX),
                Term::In(field, words) => (words, field.bit()),
                _ => continue,
            };
            for word in words {
                let hits = self.prefix_hits(word, mask);
                candidates = Some(match candidates {
                    None => hits,
                    Some(c) => c.intersection(&hits).copied().collect(),
                });
            }
        }
        let pool: Box<dyn Iterator<Item = MessageId>> = match candidates {
            Some(c) => Box::new(c.into_iter()),
            None => Box::new(self.docs.keys().copied()),
        };
        let mut found: Vec<(UtcTimestamp, MessageId)> = pool
            .filter_map(|id| self.docs.get(&id).map(|m| (id, m)))
            .filter(|(_, m)| mailbox.is_none_or(|mb| m.mailboxes.contains(&mb)))
            .filter(|(_, m)| query.terms.iter().all(|t| flag_matches(t, m)))
            .map(|(id, m)| (m.received_at, id))
            .collect();
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.into_iter().map(|(_, id)| id).collect()
    }

    /// Messages with a word starting with `prefix` in one of the `mask` fields.
    fn prefix_hits(&self, prefix: &str, mask: u8) -> HashSet<MessageId> {
        self.postings
            .range(prefix.to_owned()..)
            .take_while(|(w, _)| w.starts_with(prefix))
            .flat_map(|(_, p)| p.iter().filter(|(_, m)| **m & mask != 0).map(|(id, _)| *id))
            .collect()
    }
}

fn flag_matches(term: &Term, m: &DocMeta) -> bool {
    match term {
        Term::HasAttachment => m.has_attachment,
        Term::Unread => m.unread,
        Term::Read => !m.unread,
        Term::After(t) => m.received_at >= *t,
        Term::Before(t) => m.received_at < *t,
        Term::Text(_) | Term::In(..) => true,
    }
}

fn truncate_to_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse_query;
    use proptest::prelude::*;

    fn doc(subject: &str, from: &str, body: &str) -> IndexDocument {
        IndexDocument {
            id: MessageId::new(),
            mailboxes: vec![],
            subject: subject.into(),
            from: vec![EmailAddress::new(from)],
            to: vec![],
            cc: vec![],
            body: Some(body.into()),
            attachment_names: vec![],
            attachment_text: vec![],
            has_attachment: false,
            received_at: UtcTimestamp::from_millis(0),
            unread: false,
            encrypted: false,
        }
    }

    fn day(y_m_d: &str) -> UtcTimestamp {
        let q = parse_query(&format!("after:{y_m_d}"), 0);
        match q.terms.first() {
            Some(Term::After(t)) => *t,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn accentless_query_finds_vietnamese_subject_offline() {
        let mut ix = SearchIndex::new();
        let d = doc("Đơn hàng tháng 12 đã duyệt", "shop@x.example", "");
        ix.upsert(&d);
        ix.upsert(&doc("Lịch họp", "a@x.example", "không liên quan"));
        assert_eq!(ix.search(&parse_query("don hang da duyet", 0), None), vec![d.id]);
    }

    #[test]
    fn decrypted_plaintext_is_never_indexed() {
        let mut ix = SearchIndex::new();
        let mut secret = doc("Thư mã hóa", "a@x.example", "mật khẩu ngân hàng 123456");
        secret.encrypted = true;
        secret.attachment_names = vec!["luong_thang_12.xlsx".into()];
        ix.upsert(&secret);
        assert!(ix.search(&parse_query("mat khau", 0), None).is_empty());
        for w in ["mat", "khau", "ngan", "hang", "123456", "luong", "xlsx"] {
            assert!(!ix.contains_word(w), "{w} leaked into the index");
        }
        // Outer headers stay searchable.
        assert_eq!(ix.search(&parse_query("thu ma hoa", 0), None), vec![secret.id]);
    }

    #[test]
    fn word_prefix_matches() {
        let mut ix = SearchIndex::new();
        let d = doc("Gửi bản thảo", "a@x.example", "Vui lòng ký hợp đồng trước thứ Sáu");
        ix.upsert(&d);
        assert_eq!(ix.search(&parse_query("hop d", 0), None), vec![d.id]);
        assert!(ix.search(&parse_query("hopx", 0), None).is_empty());
    }

    #[test]
    fn combined_operators_return_exactly_the_matching_message() {
        let mut ix = SearchIndex::new();
        let base = |subject: &str, at: &str| {
            let mut d = doc(subject, "ketoan@company.example", "");
            d.received_at = day(at);
            d.has_attachment = true;
            d.unread = true;
            d
        };
        let target = base("Báo cáo tài chính tháng 11", "2026-11-15");
        let read = IndexDocument { unread: false, ..base("Báo cáo tháng 11", "2026-11-16") };
        let no_attachment = IndexDocument { has_attachment: false, ..base("Báo cáo quý", "2026-11-17") };
        let too_early = base("Báo cáo tháng 10", "2026-10-31");
        let too_late = base("Báo cáo tháng 12", "2026-12-01");
        let other_subject = base("Lương tháng 11", "2026-11-18");
        let other_sender = IndexDocument {
            from: vec![EmailAddress::new("hr@company.example")],
            ..base("Báo cáo nhân sự", "2026-11-19")
        };
        for d in [&target, &read, &no_attachment, &too_early, &too_late, &other_subject, &other_sender] {
            ix.upsert(d);
        }
        let q = parse_query(
            r#"subject:"bao cao" from:ketoan@company.example has:attachment is:unread after:2026-11-01 before:2026-12-01"#,
            0,
        );
        assert_eq!(ix.search(&q, None), vec![target.id]);
    }

    #[test]
    fn mailbox_scope_and_updates() {
        let mut ix = SearchIndex::new();
        let inbox = MailboxId::new();
        let mut d = doc("Kế hoạch", "a@x.example", "");
        d.mailboxes = vec![inbox];
        d.unread = true;
        ix.upsert(&d);
        assert_eq!(ix.search(&parse_query("ke hoach", 0), Some(inbox)), vec![d.id]);
        assert!(ix.search(&parse_query("ke hoach", 0), Some(MailboxId::new())).is_empty());
        ix.set_unread(d.id, false);
        assert!(ix.search(&parse_query("is:unread", 0), None).is_empty());
        d.subject = "Đổi tên".into();
        ix.upsert(&d);
        assert!(!ix.contains_word("hoach"));
        ix.remove(d.id);
        assert!(ix.is_empty() && !ix.contains_word("doi"));
    }

    #[test]
    fn results_are_newest_first() {
        let mut ix = SearchIndex::new();
        let mut old = doc("Họp", "a@x.example", "");
        old.received_at = UtcTimestamp::from_millis(1);
        let mut new = doc("Họp", "a@x.example", "");
        new.received_at = UtcTimestamp::from_millis(2);
        ix.upsert(&old);
        ix.upsert(&new);
        assert_eq!(ix.search(&parse_query("hop", 0), None), vec![new.id, old.id]);
    }

    proptest! {
        #[test]
        fn every_indexed_subject_finds_itself(subject in "\\PC{1,40}") {
            let mut ix = SearchIndex::new();
            let d = doc(&subject, "a@x.example", "");
            ix.upsert(&d);
            let q = parse_query(&subject.replace(['"', ':'], " "), 0);
            if !q.terms.is_empty() {
                prop_assert_eq!(ix.search(&q, None), vec![d.id]);
            }
        }
    }

    #[test]
    fn attachment_text_is_searchable_unless_encrypted() {
        let mut index = SearchIndex::new();
        let clear = IndexDocument { attachment_text: vec!["Quyết định cấp học bổng học kỳ 2".into()], ..doc("Thông báo", "pdt@uni.example", "") };
        let secret = IndexDocument { encrypted: true, ..clear.clone() };
        let secret = IndexDocument { id: MessageId::new(), ..secret };
        index.upsert(&clear);
        index.upsert(&secret);
        assert_eq!(index.search(&parse_query("hoc bong", 0), None), vec![clear.id]);
        assert!(index.search(&parse_query("filename:hoc", 0), None).is_empty());
        let q = parse_query("\"hoc bong\" is:unread", 0);
        assert!(q.matches_attachment("quyet_dinh.pdf", "Quyết định cấp học bổng"));
        assert!(!q.matches_attachment("bao_cao.docx", "Báo cáo"));
        assert!(!parse_query("is:unread", 0).matches_attachment("ghi_chu.txt", "bất kỳ"));
        assert!(!parse_query("filename:hoc", 0).matches_attachment("quyet_dinh.pdf", "học bổng"));
    }
}
