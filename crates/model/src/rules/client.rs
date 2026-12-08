//! Client-side execution of `RuleAst` for accounts without Sieve.

use std::time::Duration;

use vietmail_core_types::{EmailAddress, Keyword, MailboxId, MessageId, RuleId, UtcTimestamp};
use vietmail_ports::{Clock, PendingOpKind};

use super::{Action, Condition, LabelTarget, MatchMode, Rule, RuleField, TextOp};

/// Evaluation budget per message.
pub const RULE_BUDGET: Duration = Duration::from_millis(200);

/// The facts a client rule reads about a new `Inbox` message.
#[derive(Debug, Clone, Copy)]
pub struct ClientMessage<'a> {
    pub id: MessageId,
    pub received_at: UtcTimestamp,
    pub from: &'a [EmailAddress],
    pub to: &'a [EmailAddress],
    pub cc: &'a [EmailAddress],
    pub subject: &'a str,
}

/// What running the rules on one message produced.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClientRunOutcome {
    /// Idempotent operations for the `pending-ops` queue, without duplicates.
    pub ops: Vec<PendingOpKind>,
    /// Rules that matched and were applied.
    pub applied: Vec<RuleId>,
    /// Rules left out because the message's budget ran out; the message stays where it is.
    pub over_budget: Vec<RuleId>,
    /// Rules whose `Forward` action was refused (forwarding is server-side only).
    pub forward_refused: Vec<RuleId>,
}

/// Runs `rules` on a message that just arrived in `inbox`.
///
/// Nothing happens for a message at or below `high_water` (already seen by a previous sync) or
/// older than the rule itself, so creating a rule never rewrites existing mail. A rule whose
/// evaluation ends past [`RULE_BUDGET`] is dropped for this message, as are the rules after it;
/// the message is never lost, it simply stays in `inbox`.
#[must_use]
pub fn run_client_rules(
    rules: &[Rule],
    message: &ClientMessage<'_>,
    inbox: MailboxId,
    high_water: UtcTimestamp,
    clock: &dyn Clock,
) -> ClientRunOutcome {
    let mut out = ClientRunOutcome::default();
    if message.received_at <= high_water {
        return out;
    }
    let started = clock.monotonic();
    let mut exhausted = false;
    for rule in rules.iter().filter(|r| r.enabled && message.received_at > r.created_at) {
        if exhausted {
            out.over_budget.push(rule.id);
            continue;
        }
        let matched = matches(rule, message);
        if clock.monotonic().saturating_sub(started) > RULE_BUDGET {
            exhausted = true;
            out.over_budget.push(rule.id);
            continue;
        }
        if !matched {
            continue;
        }
        out.applied.push(rule.id);
        for action in &rule.actions {
            let op = match action {
                Action::MoveTo { mailbox } if *mailbox != inbox => Some(PendingOpKind::PatchMailboxes {
                    message: message.id,
                    add: vec![*mailbox],
                    remove: vec![inbox],
                }),
                Action::MoveTo { .. } => None,
                Action::AddLabel { label: LabelTarget::Mailbox { mailbox } } => {
                    Some(PendingOpKind::PatchMailboxes { message: message.id, add: vec![*mailbox], remove: vec![] })
                }
                Action::AddLabel { label: LabelTarget::Keyword { keyword } } => {
                    Some(PendingOpKind::SetKeyword { message: message.id, keyword: keyword.clone() })
                }
                Action::MarkRead => set_system_keyword(message.id, Keyword::SEEN),
                Action::Flag => set_system_keyword(message.id, Keyword::FLAGGED),
                Action::Forward { .. } => {
                    out.forward_refused.push(rule.id);
                    None
                }
            };
            if let Some(op) = op
                && !out.ops.contains(&op)
            {
                out.ops.push(op);
            }
        }
    }
    out
}

fn set_system_keyword(message: MessageId, raw: &str) -> Option<PendingOpKind> {
    Keyword::new(raw).ok().map(|keyword| PendingOpKind::SetKeyword { message, keyword })
}

fn matches(rule: &Rule, m: &ClientMessage<'_>) -> bool {
    let mut results = rule.conditions.iter().map(|c| condition_matches(c, m));
    match rule.match_mode {
        MatchMode::All => results.all(|r| r),
        MatchMode::Any => rule.conditions.is_empty() || results.any(|r| r),
    }
}

fn condition_matches(c: &Condition, m: &ClientMessage<'_>) -> bool {
    let needle = c.value.to_lowercase();
    let test = |hay: &str| {
        let hay = hay.to_lowercase();
        match c.op {
            TextOp::Contains => hay.contains(&needle),
            TextOp::Is => hay == needle,
        }
    };
    match c.field {
        RuleField::Subject => test(m.subject),
        RuleField::From => m.from.iter().any(|a| test(a.addr.trim())),
        RuleField::To => m.to.iter().any(|a| test(a.addr.trim())),
        RuleField::Cc => m.cc.iter().any(|a| test(a.addr.trim())),
    }
}
