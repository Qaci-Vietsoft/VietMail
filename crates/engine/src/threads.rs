//! Conversation lists for a mailbox or an account-wide label, grouped by [`ThreadIndex`]
//! and optionally sorted with pinned conversations first.

use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, Keyword, LabelModel, MailboxId, MailboxRole, MessageId, UtcTimestamp,
};
use vietmail_model::labels::normalize_label_name;
use vietmail_model::thread::{Thread, ThreadIndex, ThreadInput, normalize_subject};
use vietmail_ports::{MessageRecord, Page};

use crate::api::{QueryResult, ThreadSort, ThreadView};
use crate::core::Core;
use crate::search::body_text;

/// Characters of the latest message shown under a conversation row.
const SNIPPET_CHARS: usize = 160;

impl Core {
    pub(crate) fn query_threads(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        sort: ThreadSort,
        pinned_first: bool,
        page: Page,
        focus: Option<vietmail_model::Focus>,
    ) -> Result<QueryResult, ErrorCode> {
        let mut messages = self.messages_in(account, mailbox)?;
        let inbox = self.is_inbox(account, mailbox);
        if inbox && let Some(tab) = focus {
            let ctx = self.focus_context(account)?;
            messages.retain(|m| ctx.focus_of(m) == tab);
        }
        let woken: HashMap<MessageId, UtcTimestamp> =
            if inbox { self.woken(account)?.into_iter().collect() } else { HashMap::new() };
        if inbox {
            // Snoozed mail is away until its wake time.
            messages.retain(|m| !crate::snooze::is_snoozed(m));
        }
        let mut rows = thread_rows(account, &messages, |_| true);
        // A message back from snooze sorts as if it had just arrived.
        for (view, _) in &mut rows {
            if let Some(at) = view.messages.iter().filter_map(|m| woken.get(m)).max() {
                view.latest_at = view.latest_at.max(*at);
            }
        }
        Ok(self.thread_page(account, rows, sort, pinned_first, page))
    }

    pub(crate) fn query_threads_by_label(
        &self,
        account: AccountId,
        label: &str,
        sort: ThreadSort,
        pinned_first: bool,
        page: Page,
    ) -> Result<QueryResult, ErrorCode> {
        let model = self.record(account)?.capabilities.label_model;
        let mailboxes = self.mailboxes(account)?;
        let excluded: HashSet<_> = mailboxes
            .iter()
            .filter(|m| matches!(m.role, Some(MailboxRole::Junk | MailboxRole::Trash)))
            .map(|m| m.id)
            .collect();
        let keyword = if model == LabelModel::ImapKeywords { vietmail_model::label_keyword(label).ok() } else { None };
        let label_mailboxes: HashSet<_> = if model == LabelModel::ImapKeywords {
            HashSet::new()
        } else {
            let name = normalize_label_name(label);
            mailboxes
                .iter()
                .filter(|m| m.role.is_none() && normalize_label_name(&m.name) == name)
                .map(|m| m.id)
                .collect()
        };
        if keyword.is_none() && label_mailboxes.is_empty() {
            return Ok(QueryResult::Threads { threads: Vec::new(), total: 0 });
        }

        let mut messages = self.all_messages(account)?;
        messages.retain(|m| {
            !m.mailboxes.iter().any(|id| excluded.contains(id)) && !m.keywords.iter().any(|k| k.as_str() == Keyword::JUNK)
        });
        let labelled: HashSet<_> = messages
            .iter()
            .filter(|m| {
                keyword.as_ref().is_some_and(|k| m.keywords.contains(k))
                    || m.mailboxes.iter().any(|id| label_mailboxes.contains(id))
            })
            .map(|m| m.id)
            .collect();
        if labelled.is_empty() {
            return Ok(QueryResult::Threads { threads: Vec::new(), total: 0 });
        }
        let rows = thread_rows(account, &messages, |thread| thread.messages.iter().any(|id| labelled.contains(id)));
        Ok(self.thread_page(account, rows, sort, pinned_first, page))
    }

    fn thread_page(
        &self,
        account: AccountId,
        mut rows: Vec<(ThreadView, &MessageRecord)>,
        sort: ThreadSort,
        pinned_first: bool,
        page: Page,
    ) -> QueryResult {
        rows.sort_by(|(a, la), (b, lb)| {
            let pinned = if pinned_first { b.pinned.cmp(&a.pinned) } else { Ordering::Equal };
            pinned.then_with(|| sort_order(sort, a, la, b, lb)).then_with(|| a.id.cmp(&b.id))
        });
        let total = u64::try_from(rows.len()).unwrap_or(u64::MAX);
        let threads = rows
            .into_iter()
            .skip(page.offset)
            .take(page.limit)
            .map(|(mut view, latest)| {
                view.snippet = self.snippet(account, latest);
                view
            })
            .collect();
        QueryResult::Threads { threads, total }
    }

    fn snippet(&self, account: AccountId, m: &MessageRecord) -> String {
        let Some(text) = self.clear_body(account, m).as_ref().and_then(body_text) else { return String::new() };
        text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(SNIPPET_CHARS).collect()
    }
}

fn thread_rows(
    account: AccountId,
    messages: &[MessageRecord],
    include: impl Fn(&Thread) -> bool,
) -> Vec<(ThreadView, &MessageRecord)> {
    let inputs: Vec<_> = messages.iter().map(|m| thread_input(account, m)).collect();
    let index = ThreadIndex::build(&inputs);
    let by_id: HashMap<_, _> = messages.iter().map(|m| (m.id, m)).collect();
    index.threads().iter().filter(|t| include(t)).filter_map(|t| thread_view(t, &by_id)).collect()
}

pub(crate) fn thread_input(account: AccountId, m: &MessageRecord) -> ThreadInput {
    let ids = |v: &[String]| (!v.is_empty()).then(|| v.iter().map(|id| format!("<{id}>")).collect::<Vec<_>>().join(" "));
    ThreadInput {
        id: m.id,
        account,
        server_thread_id: m.server_thread_id.clone(),
        message_id: m.rfc_message_id.as_ref().map(|id| format!("<{id}>")),
        in_reply_to: ids(&m.in_reply_to),
        references: ids(&m.references),
        subject: m.subject.clone(),
        received_at: m.received_at,
    }
}

/// The row of one conversation and its latest message.
fn thread_view<'a>(thread: &Thread, by_id: &HashMap<MessageId, &'a MessageRecord>) -> Option<(ThreadView, &'a MessageRecord)> {
    let members: Vec<&MessageRecord> = thread.messages.iter().filter_map(|id| by_id.get(id).copied()).collect();
    let latest = *members.last()?;
    let has = |name: &str| Keyword::new(name).is_ok_and(|k| members.iter().any(|m| m.keywords.contains(&k)));
    let unread = Keyword::new(Keyword::SEEN).map_or(0, |seen| members.iter().filter(|m| !m.keywords.contains(&seen)).count());
    let mut participants: Vec<EmailAddress> = Vec::new();
    for sender in members.iter().flat_map(|m| m.from.iter()) {
        if !participants.iter().any(|p| p.addr.eq_ignore_ascii_case(&sender.addr)) {
            participants.push(sender.clone());
        }
    }
    let view = ThreadView {
        id: thread.id,
        messages: members.iter().map(|m| m.id).collect(),
        total: u64::try_from(members.len()).unwrap_or(u64::MAX),
        unread: u64::try_from(unread).unwrap_or(u64::MAX),
        participants,
        pinned: has(Keyword::PINNED),
        flagged: has(Keyword::FLAGGED),
        important: has(Keyword::IMPORTANT),
        junk: has(Keyword::JUNK),
        subject: latest.subject.clone(),
        latest_at: latest.received_at,
        snippet: String::new(),
    };
    Some((view, latest))
}

fn sort_order(sort: ThreadSort, a: &ThreadView, la: &MessageRecord, b: &ThreadView, lb: &MessageRecord) -> Ordering {
    let newest: fn(&ThreadView) -> Reverse<UtcTimestamp> = |v| Reverse(v.latest_at);
    match sort {
        ThreadSort::DateDesc => newest(a).cmp(&newest(b)),
        ThreadSort::DateAsc => a.latest_at.cmp(&b.latest_at),
        ThreadSort::Sender => sender_key(la).cmp(&sender_key(lb)).then_with(|| newest(a).cmp(&newest(b))),
        ThreadSort::Subject => {
            normalize_subject(&a.subject).cmp(&normalize_subject(&b.subject)).then_with(|| newest(a).cmp(&newest(b)))
        }
    }
}

/// Sorting key for a sender: the display name, else the address, case-folded.
fn sender_key(m: &MessageRecord) -> String {
    m.from
        .first()
        .map(|f| f.name.as_deref().filter(|n| !n.trim().is_empty()).unwrap_or(&f.addr).trim().to_lowercase())
        .unwrap_or_default()
}
