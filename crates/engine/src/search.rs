//! Offline search and server-side expansion (email-search spec).

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use vietmail_core_types::{AccountId, ErrorCode, Keyword, MailboxId, MessageId, SafeFileName, ServerMessageRef};
use vietmail_link::ContentKind;
use vietmail_mime_codec::{AttachmentPart, ParseLimits, ParsedMessage};
use vietmail_ports::{BlobRef, MessageRecord, Page, RemoteMessage, SearchCriterion, ServerSearch, StoreMutation, TextSource};
use vietmail_search_index::{Field, IndexDocument, Query, SearchIndex, Term, parse_query_at};

use crate::api::{CommandResult, QueryResult};
use crate::core::{Core, lock};
use crate::messages::{attach_body, record_from_remote};

/// Largest attachment whose text is read.
const MAX_TEXT_ATTACHMENT_BYTES: usize = 10 * 1024 * 1024;
/// How long reading one attachment's text may take.
const TEXT_BUDGET: Duration = Duration::from_millis(500);
/// Attachment text kept in memory at most; past it the cache starts over.
const MAX_CACHED_TEXT_BYTES: usize = 64 * 1024 * 1024;

/// Extracted text keyed by position in the parsed attachments.
type AttachmentTexts = Arc<Vec<(usize, String)>>;

/// Attachment text already read, by message body, so re-indexing a message after a flag change
/// does not read its PDFs again. Memory only: extracted text never reaches the disk.
#[derive(Default)]
pub(crate) struct TextCache {
    entries: HashMap<BlobRef, AttachmentTexts>,
    bytes: usize,
}

/// Which reader an attachment's text needs, from its name and confirmed by its first bytes:
/// `None` for any other kind, a disguised file (an executable or HTML named `.pdf` / `.txt`) or
/// one over 10 MiB.
pub(crate) fn text_source(name: &str, data: &[u8]) -> Option<TextSource> {
    if data.len() > MAX_TEXT_ATTACHMENT_BYTES {
        return None;
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    let source = match (ext.as_str(), vietmail_link::sniff(data)) {
        ("txt" | "csv" | "log" | "md", ContentKind::Unknown) => Some(TextSource::PlainText),
        ("pdf", ContentKind::Pdf) => Some(TextSource::Pdf),
        ("docx", ContentKind::Zip) => Some(TextSource::Docx),
        ("xlsx", ContentKind::Zip) => Some(TextSource::Xlsx),
        _ => None,
    }?;
    vietmail_link::ensure_safe_to_open(name, data).ok()?;
    Some(source)
}

impl Core {
    /// A search as the user typed it, made now (for `after:today` and the like).
    pub(crate) fn parse(&self, input: &str) -> Query {
        parse_query_at(input, self.config.utc_offset_minutes, self.now())
    }

    /// The text of the readable attachments of a clear message body. A file that is damaged,
    /// password-protected, too big or too slow to read is left out.
    fn attachment_texts(&self, body: &BlobRef, parts: &[AttachmentPart]) -> AttachmentTexts {
        let Some(extractor) = &self.attachment_text else { return Arc::default() };
        if let Ok(cache) = lock(&self.text_cache)
            && let Some(hit) = cache.entries.get(body)
        {
            return Arc::clone(hit);
        }
        let texts: Vec<_> = parts
            .iter()
            .enumerate()
            .filter(|(_, a)| !a.inline)
            .filter_map(|(index, a)| {
                let name = SafeFileName::sanitize(a.filename.as_deref()?);
                let source = text_source(name.as_str(), &a.data)?;
                let text = extractor.extract(source, &a.data, TEXT_BUDGET).ok()?;
                (!text.trim().is_empty()).then_some((index, text))
            })
            .collect();
        let texts = Arc::new(texts);
        if let Ok(mut cache) = lock(&self.text_cache) {
            let size: usize = texts.iter().map(|(_, t)| t.len()).sum();
            if cache.bytes.saturating_add(size) > MAX_CACHED_TEXT_BYTES {
                *cache = TextCache::default();
            }
            cache.bytes = cache.bytes.saturating_add(size);
            cache.entries.insert(body.clone(), Arc::clone(&texts));
        }
        texts
    }

    /// The attachments of a message whose name or text holds every word of `input`.
    pub(crate) fn query_attachment_matches(&self, account: AccountId, message: MessageId, input: &str) -> Result<QueryResult, ErrorCode> {
        let query = self.parse(input);
        let m = self.message(account, message)?;
        let mut names = Vec::new();
        if let (Some(parsed), Some(body)) = (self.clear_body(account, &m), &m.body) {
            let texts = self.attachment_texts(body, &parsed.attachments);
            for (index, a) in parsed.attachments.iter().enumerate().filter(|(_, a)| !a.inline) {
                let Some(raw_name) = a.filename.as_deref() else { continue };
                let name = SafeFileName::sanitize(raw_name);
                let text = texts.binary_search_by_key(&index, |(part, _)| *part).ok().and_then(|i| texts.get(i));
                if query.matches_attachment(raw_name, text.map_or("", |(_, text)| text)) && !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        Ok(QueryResult::AttachmentMatches { names })
    }

    /// What the index learns about a message. Encrypted messages: headers only (never the
    /// decrypted text, which never reaches the disk either).
    fn index_document(&self, account: AccountId, m: &MessageRecord) -> IndexDocument {
        let mut body = None;
        let mut attachment_names = Vec::new();
        let mut attachment_text = Vec::new();
        if let Some(parsed) = self.clear_body(account, m) {
            body = body_text(&parsed);
            if let Some(blob) = &m.body {
                attachment_text = self.attachment_texts(blob, &parsed.attachments).iter().map(|(_, t)| t.clone()).collect();
            }
            attachment_names = parsed.attachments.into_iter().filter(|a| !a.inline).filter_map(|a| a.filename).collect();
        }
        let unread = Keyword::new(Keyword::SEEN).is_ok_and(|seen| !m.keywords.contains(&seen));
        let flagged = Keyword::new(Keyword::FLAGGED).is_ok_and(|flag| m.keywords.contains(&flag));
        IndexDocument {
            id: m.id,
            mailboxes: m.mailboxes.iter().copied().collect(),
            subject: m.subject.clone(),
            from: m.from.clone(),
            to: m.to.clone(),
            cc: m.cc.clone(),
            body,
            attachment_names,
            attachment_text,
            has_attachment: m.has_attachment,
            received_at: m.received_at,
            unread,
            flagged,
            encrypted: m.encrypted,
        }
    }

    /// The stored body of a message that is not encrypted, parsed (`None` when not downloaded,
    /// encrypted or unreadable).
    pub(crate) fn clear_body(&self, account: AccountId, m: &MessageRecord) -> Option<ParsedMessage> {
        if m.encrypted {
            return None;
        }
        let raw = self.read_blob(account, m.body.as_ref()?).ok()?;
        if crate::crypto::encrypted_protocol(&raw).is_some() {
            return None;
        }
        vietmail_mime_codec::parse(&raw, &ParseLimits::default()).ok()
    }

    /// Nothing at all for a message holding an encrypted part anywhere, not just the clear parts
    /// around it: whoever asks (an agent, a cloud AI) gets no text of a confidential message.
    pub(crate) fn query_message_text(&self, account: AccountId, message: MessageId) -> Result<QueryResult, ErrorCode> {
        let record = self.message(account, message)?;
        let raw = match record.body.as_ref() {
            Some(body) if !record.encrypted => self.read_blob(account, body)?,
            _ => return Ok(QueryResult::MessageText { text: None }),
        };
        if crate::crypto::encrypted_protocol(&raw).is_some() {
            return Ok(QueryResult::MessageText { text: None });
        }
        let text = vietmail_mime_codec::parse(&raw, &ParseLimits::default()).ok().as_ref().and_then(body_text);
        Ok(QueryResult::MessageText { text })
    }

    /// Keeps a built index in step with committed changes (unbuilt indexes are left alone).
    pub(crate) fn reindex(&self, account: AccountId, touched: &[(MessageId, bool)]) {
        let built = lock(&self.indexes).is_ok_and(|map| map.contains_key(&account));
        if !built {
            return;
        }
        let docs: Vec<(MessageId, Option<IndexDocument>)> = touched
            .iter()
            .map(|(id, upserted)| {
                let doc = if *upserted {
                    self.blocking(|| self.store.message(account, *id)).ok().flatten().map(|m| self.index_document(account, &m))
                } else {
                    None
                };
                (*id, doc)
            })
            .collect();
        if let Ok(mut map) = lock(&self.indexes)
            && let Some(index) = map.get_mut(&account)
        {
            for (id, doc) in docs {
                match doc {
                    Some(d) if !d.mailboxes.is_empty() => index.upsert(&d),
                    _ => index.remove(id),
                }
            }
        }
    }

    fn local_search(&self, account: AccountId, query: &Query, mailbox: Option<MailboxId>) -> Result<Vec<MessageId>, ErrorCode> {
        let built = lock(&self.indexes)?.contains_key(&account);
        if !built {
            let mut index = SearchIndex::new();
            for m in self.all_messages(account)? {
                index.upsert(&self.index_document(account, &m));
            }
            lock(&self.indexes)?.insert(account, index);
        }
        Ok(lock(&self.indexes)?.get(&account).map(|i| i.search(query, mailbox)).unwrap_or_default())
    }

    pub(crate) fn query_search(&self, account: AccountId, input: &str, mailbox: Option<MailboxId>) -> Result<QueryResult, ErrorCode> {
        let query = self.parse(input);
        let mut messages = Vec::new();
        for id in self.local_search(account, &query, mailbox)? {
            if let Some(m) = self.blocking(|| self.store.message(account, id))? {
                messages.push(m);
            }
        }
        messages.sort_by_key(|m| std::cmp::Reverse(m.received_at));
        Ok(QueryResult::Messages { messages })
    }

    /// The same query on the server (`Email/query` / `IMAP SEARCH`), one page at a time,
    /// without the messages the local search already returns.
    pub(crate) async fn query_search_server(
        &self,
        account: AccountId,
        input: &str,
        mailbox: Option<MailboxId>,
        page: Page,
    ) -> Result<QueryResult, ErrorCode> {
        let query = self.parse(input);
        let local: HashSet<MessageId> = self.local_search(account, &query, mailbox)?.into_iter().collect();
        let server_mailbox = match mailbox {
            Some(id) => self.mailbox(account, id)?.server,
            None => None,
        };
        let search = ServerSearch { criteria: criteria(&query), mailbox: server_mailbox };
        let backend = self.backend(account)?;
        let result = backend.search(&search, page).await.inspect_err(|e| self.on_server_error(account, e))?;
        let mut hits = Vec::new();
        for hit in result.hits {
            let known = self.blocking(|| self.store.resolve_server_ref(account, &hit.server))?;
            if !known.is_some_and(|id| local.contains(&id)) {
                hits.push(hit);
            }
        }
        Ok(QueryResult::ServerHits { hits, total: result.total })
    }

    /// Opening a server hit downloads it into the local store.
    pub(crate) async fn cmd_open_server_hit(&self, account: AccountId, hit: RemoteMessage) -> Result<CommandResult, ErrorCode> {
        if let Some(id) = self.blocking(|| self.store.resolve_server_ref(account, &hit.server))? {
            if self.message(account, id)?.body.is_none() {
                self.cmd_load_body(account, id).await?;
            }
            return Ok(CommandResult::Message { message: id });
        }
        let mailboxes = self.mailboxes(account)?;
        let mut boxes: BTreeSet<MailboxId> = match &hit.server {
            ServerMessageRef::Imap { mailbox, .. } => BTreeSet::from([*mailbox]),
            _ => hit
                .mailboxes
                .iter()
                .filter_map(|r| mailboxes.iter().find(|m| m.server.as_ref() == Some(r)).map(|m| m.id))
                .collect(),
        };
        if boxes.is_empty() {
            return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Mailbox });
        }
        boxes.retain(|b| mailboxes.iter().any(|m| m.id == *b));
        let backend = self.backend(account)?;
        let raw = backend.fetch_raw(&hit.server).await.inspect_err(|e| self.on_server_error(account, e))?;
        let mut record = record_from_remote(&hit, boxes);
        attach_body(self, account, &mut record, &raw)?;
        let id = record.id;
        self.commit(account, vec![
            StoreMutation::UpsertMessage { message: record },
            StoreMutation::MapServerId { message: id, server: hit.server },
        ])?;
        Ok(CommandResult::Message { message: id })
    }
}

/// The readable text of a body: its `text/plain` part, else the visible text of its HTML part.
pub(crate) fn body_text(parsed: &ParsedMessage) -> Option<String> {
    parsed.text_body.clone().or_else(|| parsed.html_body.as_deref().map(vietmail_html_blocks::extract_plain_text))
}

/// Server criteria for a parsed query. Text goes as the user typed it (accents kept), so a
/// server that does not fold accents still finds what was typed with them.
pub(crate) fn criteria(query: &Query) -> Vec<SearchCriterion> {
    query.terms_with_raw().filter_map(|(t, raw)| criterion(t, raw)).collect()
}

fn criterion(term: &Term, raw: &str) -> Option<SearchCriterion> {
    let text = |field: Option<Field>| {
        let s = raw.to_owned();
        match field {
            Some(Field::Subject) => SearchCriterion::Subject(s),
            Some(Field::From) => SearchCriterion::From(s),
            Some(Field::To) => SearchCriterion::To(s),
            // No narrower key on every server: the whole text (more hits, never fewer).
            _ => SearchCriterion::Text(s),
        }
    };
    Some(match term {
        Term::Text(_) => text(None),
        Term::In(field, _) | Term::Phrase(Some(field), _) => text(Some(*field)),
        Term::Phrase(None, _) => text(None),
        Term::HasAttachment => SearchCriterion::HasAttachment,
        Term::Unread => SearchCriterion::Unread,
        Term::Read => SearchCriterion::Not(Box::new(SearchCriterion::Unread)),
        Term::Starred => SearchCriterion::Flagged,
        Term::After(t) => SearchCriterion::After(*t),
        Term::Before(t) => SearchCriterion::Before(*t),
        // A negated wider criterion (`-cc:x` sent as `NOT TEXT x`) finds fewer, never wrong ones.
        Term::Not(inner) => SearchCriterion::Not(Box::new(criterion(inner, raw)?)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_criteria_keep_accents_and_negations() {
        let q = vietmail_search_index::parse_query(
            r#"Hợp from:Lan subject:"Báo cáo" -quảng is:read is:starred has:attachment"#,
            0,
        );
        assert_eq!(
            criteria(&q),
            vec![
                SearchCriterion::Text("Hợp".into()),
                SearchCriterion::From("Lan".into()),
                SearchCriterion::Subject("Báo cáo".into()),
                SearchCriterion::Not(Box::new(SearchCriterion::Text("quảng".into()))),
                SearchCriterion::Not(Box::new(SearchCriterion::Unread)),
                SearchCriterion::Flagged,
                SearchCriterion::HasAttachment,
            ]
        );
    }

    #[test]
    fn only_files_whose_bytes_match_their_name_are_read() {
        assert_eq!(text_source("quyet_dinh.PDF", b"%PDF-1.7 ..."), Some(TextSource::Pdf));
        assert_eq!(text_source("bang.xlsx", b"PK\x03\x04...."), Some(TextSource::Xlsx));
        assert_eq!(text_source("ghi_chu.txt", "Lịch thi".as_bytes()), Some(TextSource::PlainText));
        assert_eq!(text_source("hoa_don.pdf", b"MZ\x90\x00"), None);
        assert_eq!(text_source("trang.txt", b"<html><script>x</script>"), None);
        assert_eq!(text_source("anh.png", b"\x89PNG\r\n\x1a\n"), None);
        assert_eq!(text_source("khong_duoi", b"text"), None);
        assert_eq!(text_source("lon.txt", &vec![b'a'; MAX_TEXT_ATTACHMENT_BYTES + 1]), None);
    }

    #[test]
    fn office_packages_with_macros_are_skipped() {
        let mut header = b"PK\x03\x04".to_vec();
        let name = b"word/vbaProject.bin";
        header.resize(26, 0);
        header.extend(u16::try_from(name.len()).unwrap_or_default().to_le_bytes());
        header.extend([0; 2]);
        header.extend(name);
        assert_eq!(text_source("macro.docx", &header), None);
    }
}
