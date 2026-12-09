//! Offline search and server-side expansion (email-search spec).

use std::collections::{BTreeSet, HashSet};

use vietmail_core_types::{AccountId, ErrorCode, Keyword, MailboxId, MessageId, ServerMessageRef};
use vietmail_mime_codec::{ParseLimits, ParsedMessage};
use vietmail_ports::{MessageRecord, Page, RemoteMessage, SearchCriterion, ServerSearch, StoreMutation};
use vietmail_search_index::{Field, IndexDocument, Query, SearchIndex, Term, parse_query};

use crate::api::{CommandResult, QueryResult};
use crate::core::{Core, lock};
use crate::messages::{attach_body, record_from_remote};

impl Core {
    /// What the index learns about a message. Encrypted messages: headers only (never the
    /// decrypted text, which never reaches the disk either).
    fn index_document(&self, account: AccountId, m: &MessageRecord) -> IndexDocument {
        let mut body = None;
        let mut attachment_names = Vec::new();
        if let Some(parsed) = self.clear_body(account, m) {
            body = body_text(&parsed);
            attachment_names = parsed.attachments.into_iter().filter(|a| !a.inline).filter_map(|a| a.filename).collect();
        }
        let unread = Keyword::new(Keyword::SEEN).is_ok_and(|seen| !m.keywords.contains(&seen));
        IndexDocument {
            id: m.id,
            mailboxes: m.mailboxes.iter().copied().collect(),
            subject: m.subject.clone(),
            from: m.from.clone(),
            to: m.to.clone(),
            cc: m.cc.clone(),
            body,
            attachment_names,
            has_attachment: m.has_attachment,
            received_at: m.received_at,
            unread,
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
        let query = parse_query(input, self.config.utc_offset_minutes);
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
        let query = parse_query(input, self.config.utc_offset_minutes);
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

/// Server criteria for a parsed query (read-state filters the server cannot express are left
/// to the local result).
fn criteria(query: &Query) -> Vec<SearchCriterion> {
    query
        .terms
        .iter()
        .filter_map(|t| match t {
            Term::Text(words) => Some(SearchCriterion::Text(words.join(" "))),
            Term::In(Field::Subject, words) => Some(SearchCriterion::Subject(words.join(" "))),
            Term::In(Field::From, words) => Some(SearchCriterion::From(words.join(" "))),
            Term::In(Field::To, words) => Some(SearchCriterion::To(words.join(" "))),
            Term::In(_, words) => Some(SearchCriterion::Text(words.join(" "))),
            Term::HasAttachment => Some(SearchCriterion::HasAttachment),
            Term::Unread => Some(SearchCriterion::Unread),
            Term::Read => None,
            Term::After(t) => Some(SearchCriterion::After(*t)),
            Term::Before(t) => Some(SearchCriterion::Before(*t)),
        })
        .collect()
}
