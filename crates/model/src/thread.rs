//! `ThreadIndex`: conversation grouping in `O(N α(N))` (email-threading spec, design §5).
//!
//! 1. A server thread id (JMAP `threadId`, Gmail `X-GM-THRID`) decides alone, per account.
//! 2. Otherwise two messages of one account join when they share the normalised subject **and**
//!    are linked through `Message-ID` / `In-Reply-To` / `References`. Linking goes through
//!    "id nodes", so a missing middle message (B in A ← B ← C) still joins A and C.
//!
//! Hostile headers are bounded: only the last 32 `References`, ids ≤ 998 bytes; self
//! references and cycles are harmless because Union-Find never walks the link graph.

use std::collections::{HashMap, VecDeque};

use vietmail_core_types::{AccountId, MessageId, ThreadId, UtcTimestamp};

/// `References` values read at most (the most recent ones).
pub const MAX_REFERENCES: usize = 32;
/// Longest message id accepted, in bytes (RFC 5322 line limit).
pub const MAX_MSG_ID_BYTES: usize = 998;

/// The threading-relevant facts of one message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadInput {
    pub id: MessageId,
    pub account: AccountId,
    /// JMAP `threadId` or Gmail `X-GM-THRID`, when the server provides one.
    pub server_thread_id: Option<String>,
    /// Raw header values.
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Option<String>,
    pub subject: String,
    pub received_at: UtcTimestamp,
}

/// One conversation: messages of one account, oldest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thread {
    /// Stable while the oldest message stays: derived from its id.
    pub id: ThreadId,
    pub account: AccountId,
    pub messages: Vec<MessageId>,
}

/// The conversations of a set of messages.
#[derive(Debug, Clone, Default)]
pub struct ThreadIndex {
    threads: Vec<Thread>,
    by_message: HashMap<MessageId, usize>,
}

/// What a Union-Find id node stands for (always scoped to one account).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Key {
    Server(String),
    /// A message id seen under one normalised subject.
    Header {
        subject: String,
        msg_id: String,
    },
}

impl ThreadIndex {
    /// Groups `messages` into conversations, newest activity first.
    #[must_use]
    pub fn build(messages: &[ThreadInput]) -> Self {
        let mut uf = UnionFind::new(messages.len());
        let mut nodes: HashMap<(AccountId, Key), usize> = HashMap::new();
        for (i, m) in messages.iter().enumerate() {
            let mut link = |key: Key| {
                let node = *nodes.entry((m.account, key)).or_insert_with(|| uf.push());
                uf.union(i, node);
            };
            if let Some(server) = m.server_thread_id.as_deref().filter(|s| !s.is_empty()) {
                link(Key::Server(server.to_owned()));
                continue;
            }
            let subject = normalize_subject(&m.subject);
            let own = m.message_id.as_deref().map(|v| parse_msg_ids(v, 1)).unwrap_or_default();
            let parents = m.in_reply_to.as_deref().map(|v| parse_msg_ids(v, 1)).unwrap_or_default();
            let refs = m.references.as_deref().map(|v| parse_msg_ids(v, MAX_REFERENCES)).unwrap_or_default();
            for msg_id in own.into_iter().chain(parents).chain(refs) {
                link(Key::Header { subject: subject.clone(), msg_id });
            }
        }

        let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
        for i in 0..messages.len() {
            groups.entry(uf.find(i)).or_default().push(i);
        }
        let mut threads: Vec<(UtcTimestamp, Thread)> = groups
            .into_values()
            .filter_map(|mut members| {
                members.sort_by_key(|&i| messages.get(i).map(|m| (m.received_at, m.id)));
                let ordered: Vec<&ThreadInput> = members.iter().filter_map(|&i| messages.get(i)).collect();
                let first = ordered.first()?;
                let last = ordered.last()?;
                let thread = Thread {
                    id: ThreadId::from_uuid(*first.id.as_uuid()),
                    account: first.account,
                    messages: ordered.iter().map(|m| m.id).collect(),
                };
                Some((last.received_at, thread))
            })
            .collect();
        threads.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));

        let threads: Vec<Thread> = threads.into_iter().map(|(_, t)| t).collect();
        let by_message =
            threads.iter().enumerate().flat_map(|(t, th)| th.messages.iter().map(move |m| (*m, t))).collect();
        Self { threads, by_message }
    }

    /// Every conversation, newest activity first.
    #[must_use]
    pub fn threads(&self) -> &[Thread] {
        &self.threads
    }

    /// The conversation holding `message`.
    #[must_use]
    pub fn thread_of(&self, message: MessageId) -> Option<&Thread> {
        self.by_message.get(&message).and_then(|&t| self.threads.get(t))
    }
}

/// The subject with reply/forward prefixes (`Re:`, `RE[2]:`, `Fwd:`, `Fw:`) and list tags
/// (`[Newsletter]`) removed, whitespace collapsed, lowercased.
#[must_use]
pub fn normalize_subject(subject: &str) -> String {
    let mut s = subject.trim();
    loop {
        let before = s.len();
        s = strip_prefix_tag(s).trim_start();
        if s.len() == before {
            break;
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

fn strip_prefix_tag(s: &str) -> &str {
    if let Some(rest) = s.strip_prefix('[') {
        return rest.split_once(']').map_or(s, |(_, after)| after);
    }
    let lower = s.chars().take(3).collect::<String>().to_ascii_lowercase();
    for prefix in ["fwd", "fw", "re"] {
        if !lower.starts_with(prefix) {
            continue;
        }
        let rest = strip_counter(s.get(prefix.len()..).unwrap_or_default());
        let rest = rest.trim_start();
        if let Some(after) = rest.strip_prefix(':').or_else(|| rest.strip_prefix('\u{FF1A}')) {
            return after;
        }
    }
    s
}

/// `[2]` / `(2)` after `Re`, as some clients number replies.
fn strip_counter(rest: &str) -> &str {
    let Some(inner) = rest.strip_prefix('[').or_else(|| rest.strip_prefix('(')) else { return rest };
    let digits = inner.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return rest;
    }
    let after = inner.get(digits..).unwrap_or_default();
    after.strip_prefix(']').or_else(|| after.strip_prefix(')')).unwrap_or(rest)
}

/// The `<id>` values of a header, at most the last `keep_last`, each ≤ 998 bytes (longer ones
/// are dropped). A value without angle brackets is taken whole.
#[must_use]
pub fn parse_msg_ids(raw: &str, keep_last: usize) -> Vec<String> {
    let mut kept: VecDeque<String> = VecDeque::with_capacity(keep_last.min(MAX_REFERENCES));
    let mut push = |id: &str| {
        let id = id.trim();
        if id.is_empty() || id.len() > MAX_MSG_ID_BYTES || keep_last == 0 {
            return;
        }
        if kept.len() == keep_last {
            kept.pop_front();
        }
        kept.push_back(id.to_owned());
    };
    let mut rest = raw;
    let mut found_bracket = false;
    while let Some(start) = rest.find('<') {
        let after = rest.get(start + 1..).unwrap_or_default();
        let Some(end) = after.find('>') else { break };
        found_bracket = true;
        push(after.get(..end).unwrap_or_default());
        rest = after.get(end + 1..).unwrap_or_default();
    }
    if !found_bracket && !raw.trim().contains(char::is_whitespace) {
        push(raw);
    }
    kept.into()
}

/// Disjoint sets with path halving and union by size: amortised `α(N)` per operation and no
/// recursion, so hostile link graphs cannot exhaust the stack.
struct UnionFind {
    parent: Vec<usize>,
    size: Vec<usize>,
}

impl UnionFind {
    fn new(n: usize) -> Self {
        Self { parent: (0..n).collect(), size: vec![1; n] }
    }

    fn push(&mut self) -> usize {
        self.parent.push(self.parent.len());
        self.size.push(1);
        self.parent.len() - 1
    }

    fn find(&mut self, mut x: usize) -> usize {
        while let Some(&p) = self.parent.get(x) {
            if p == x {
                break;
            }
            let grandparent = self.parent.get(p).copied().unwrap_or(p);
            if let Some(slot) = self.parent.get_mut(x) {
                *slot = grandparent;
            }
            x = grandparent;
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        let (sa, sb) = (self.size.get(ra).copied().unwrap_or(1), self.size.get(rb).copied().unwrap_or(1));
        let (big, small) = if sa >= sb { (ra, rb) } else { (rb, ra) };
        if let Some(slot) = self.parent.get_mut(small) {
            *slot = big;
        }
        if let Some(slot) = self.size.get_mut(big) {
            *slot = sa + sb;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn msg(account: AccountId, at: i64, subject: &str) -> ThreadInput {
        ThreadInput {
            id: MessageId::new(),
            account,
            server_thread_id: None,
            message_id: None,
            in_reply_to: None,
            references: None,
            subject: subject.into(),
            received_at: UtcTimestamp::from_millis(at),
        }
    }

    #[test]
    fn jmap_thread_id_groups_and_orders_by_time() {
        let acc = AccountId::new();
        let later = ThreadInput { server_thread_id: Some("T1".into()), ..msg(acc, 200, "Khác hẳn") };
        let earlier = ThreadInput { server_thread_id: Some("T1".into()), ..msg(acc, 100, "Kế hoạch") };
        let other = ThreadInput { server_thread_id: Some("T2".into()), ..msg(acc, 150, "Kế hoạch") };
        let ix = ThreadIndex::build(&[later.clone(), earlier.clone(), other.clone()]);
        let t = ix.thread_of(later.id).unwrap();
        assert_eq!(t.messages, vec![earlier.id, later.id]);
        assert_eq!(t.id, ThreadId::from_uuid(*earlier.id.as_uuid()));
        assert_eq!(ix.thread_of(other.id).unwrap().messages, vec![other.id]);
        assert_eq!(ix.threads().len(), 2);
    }

    #[test]
    fn same_server_thread_id_in_two_accounts_stays_apart() {
        let a = ThreadInput { server_thread_id: Some("T1".into()), ..msg(AccountId::new(), 1, "x") };
        let b = ThreadInput { server_thread_id: Some("T1".into()), ..msg(AccountId::new(), 2, "x") };
        assert_eq!(ThreadIndex::build(&[a, b]).threads().len(), 2);
    }

    #[test]
    fn reply_chain_joins_despite_missing_middle_message() {
        let acc = AccountId::new();
        let a = ThreadInput { message_id: Some("<a@ex>".into()), ..msg(acc, 1, "Kế hoạch Q4") };
        let c = ThreadInput {
            message_id: Some("<c@ex>".into()),
            in_reply_to: Some("<b@ex>".into()),
            references: Some("<a@ex> <b@ex>".into()),
            ..msg(acc, 3, "Re: Kế hoạch Q4")
        };
        let ix = ThreadIndex::build(&[c.clone(), a.clone()]);
        assert_eq!(ix.thread_of(c.id).unwrap().messages, vec![a.id, c.id]);
    }

    #[test]
    fn automated_mails_with_the_same_subject_stay_apart() {
        let acc = AccountId::new();
        let one =
            ThreadInput { message_id: Some("<inv-1@billing.example>".into()), ..msg(acc, 1, "Hóa đơn thanh toán") };
        let two =
            ThreadInput { message_id: Some("<inv-2@billing.example>".into()), ..msg(acc, 2, "Hóa đơn thanh toán") };
        assert_eq!(ThreadIndex::build(&[one, two]).threads().len(), 2);
    }

    #[test]
    fn a_reference_under_another_subject_does_not_join() {
        let acc = AccountId::new();
        let a = ThreadInput { message_id: Some("<a@ex>".into()), ..msg(acc, 1, "Kế hoạch Q4") };
        let b = ThreadInput { references: Some("<a@ex>".into()), ..msg(acc, 2, "Chuyện khác") };
        assert_eq!(ThreadIndex::build(&[a, b]).threads().len(), 2);
    }

    #[test]
    fn hostile_references_are_bounded_and_self_loops_are_safe() {
        let acc = AccountId::new();
        let refs: Vec<String> = (0..500).map(|i| format!("<r{i}@ex>")).collect();
        let long_id = format!("<{}@ex>", "x".repeat(MAX_MSG_ID_BYTES));
        let hostile = ThreadInput {
            message_id: Some("<self@ex>".into()),
            in_reply_to: Some("<self@ex>".into()),
            references: Some(format!("{} {long_id}", refs.join(" "))),
            ..msg(acc, 10, "Re: Báo cáo")
        };
        let parsed = parse_msg_ids(hostile.references.as_deref().unwrap(), MAX_REFERENCES);
        assert_eq!(parsed.len(), MAX_REFERENCES);
        assert_eq!(parsed.first().map(String::as_str), Some("r468@ex"));
        assert_eq!(parsed.last().map(String::as_str), Some("r499@ex"));

        let oldest = ThreadInput { message_id: Some("<r0@ex>".into()), ..msg(acc, 1, "Báo cáo") };
        let recent = ThreadInput { message_id: Some("<r499@ex>".into()), ..msg(acc, 2, "Báo cáo") };
        let ix = ThreadIndex::build(&[hostile.clone(), oldest.clone(), recent.clone()]);
        assert_eq!(ix.thread_of(hostile.id).unwrap().messages, vec![recent.id, hostile.id]);
        assert_eq!(ix.thread_of(oldest.id).unwrap().messages, vec![oldest.id]);
        assert!(parse_msg_ids(&long_id, 1).is_empty());
    }

    #[test]
    fn subjects_normalise() {
        assert_eq!(normalize_subject("Re: RE[2]: Fwd:  FW: [Dự án]  Kế   hoạch Q4 "), "kế hoạch q4");
        assert_eq!(normalize_subject("Re：Báo cáo"), "báo cáo");
        assert_eq!(normalize_subject("Rescue plan"), "rescue plan");
        assert_eq!(normalize_subject("Fwd"), "fwd");
        assert_eq!(normalize_subject("[unclosed"), "[unclosed");
    }

    proptest! {
        #[test]
        fn every_message_lands_in_exactly_one_thread(
            specs in proptest::collection::vec((0u8..4, 0u8..6, 0u8..6, any::<bool>()), 0..60)
        ) {
            let acc = AccountId::new();
            let inputs: Vec<ThreadInput> = specs.iter().enumerate().map(|(i, (subj, own, parent, has_parent))| ThreadInput {
                message_id: Some(format!("<m{own}@ex>")),
                in_reply_to: has_parent.then(|| format!("<m{parent}@ex>")),
                references: Some(format!("<m{parent}@ex> <m{own}@ex>")),
                ..msg(acc, i64::try_from(i).unwrap(), &format!("Re: chủ đề {subj}"))
            }).collect();
            let ix = ThreadIndex::build(&inputs);
            let total: usize = ix.threads().iter().map(|t| t.messages.len()).sum();
            prop_assert_eq!(total, inputs.len());
            for m in &inputs {
                let t = ix.thread_of(m.id).unwrap();
                prop_assert!(t.messages.contains(&m.id));
                // Grouped messages always share the normalised subject.
                for other in &t.messages {
                    let o = inputs.iter().find(|x| x.id == *other).unwrap();
                    prop_assert_eq!(normalize_subject(&o.subject), normalize_subject(&m.subject));
                }
            }
        }
    }
}
