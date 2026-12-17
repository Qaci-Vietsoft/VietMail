//! Inbox triage: Sweep (clear one sender's mail), Quick Steps (a saved chain of actions run
//! with one click) and the local Focused / Other split of `Inbox`.
//!
//! Every change goes through the ordinary message commands, so it is applied locally at once
//! and queued in `pending-ops` like a change made by hand.

use std::collections::{HashMap, HashSet};

use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, InputField, Keyword, MailboxId, MailboxRole, MessageId, RuleId, UtcTimestamp,
};
use vietmail_model::{
    Action, Condition, Focus, FocusSignals, MatchMode, QuickAction, QuickStep, Rule, RuleField, SweepMode, TextOp, classify,
    sweep_targets, validate_quick_steps,
};
use vietmail_ports::MessageRecord;

use crate::api::{CommandResult, QueryResult};
use crate::core::{Core, put_setting};
use crate::sync::RULES;

const QUICK_STEPS: &str = "quick_steps";
/// Lowercase sender address → the tab the user chose for it.
const FOCUS_OVERRIDES: &str = "focus/overrides";

fn bad_input() -> ErrorCode {
    ErrorCode::InvalidInput { field: InputField::QuickStep }
}

fn keyword(k: &str) -> Result<Keyword, ErrorCode> {
    Keyword::new(k).map_err(|_| ErrorCode::InvalidInput { field: InputField::Keyword })
}

/// Most people [`Query::Correspondents`](crate::Query::Correspondents) returns.
pub(crate) const MAX_CORRESPONDENTS: usize = 500;

/// One person the user wrote to, as [`Core::scan_correspondents`] counts them.
struct Correspondent {
    address: EmailAddress,
    count: u32,
    last: UtcTimestamp,
}

/// Decides the tab of each inbox message for one query.
pub(crate) struct FocusContext {
    overrides: Vec<(String, Focus)>,
    correspondents: HashSet<String>,
}

impl FocusContext {
    pub(crate) fn focus_of(&self, m: &MessageRecord) -> Focus {
        let senders: Vec<String> = m.from.iter().map(|f| f.addr.trim().to_ascii_lowercase()).collect();
        let overridden = self.overrides.iter().find(|(a, _)| senders.contains(a)).map(|(_, f)| *f);
        let correspondent = senders.iter().any(|s| self.correspondents.contains(s));
        classify(FocusSignals { bulk: m.bulk, correspondent, overridden })
    }
}

impl Core {
    // ---- Sweep -------------------------------------------------------------------------

    /// The messages of `sender` in `mailbox` that a Sweep in `mode` moves now. With `to`, also
    /// checks the move is allowed (a real Sweep); without, only the folder and the request.
    pub(crate) fn sweep_plan(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        sender: &EmailAddress,
        mode: SweepMode,
        to: Option<MailboxId>,
    ) -> Result<Vec<MessageId>, ErrorCode> {
        let rec = self.record(account)?;
        let addr = sender.addr.trim().to_ascii_lowercase();
        if !addr.contains('@') || to == Some(mailbox) || matches!(mode, SweepMode::KeepRecent { days: 0 }) {
            return Err(bad_input());
        }
        self.mailbox(account, mailbox)?;
        if let Some(to) = to {
            self.mailbox(account, to)?;
            self.require(&rec, &[mailbox], |r| r.may_remove_items)?;
            self.require(&rec, &[to], |r| r.may_add_items)?;
        }
        let theirs: Vec<(MessageId, vietmail_core_types::UtcTimestamp)> = self
            .messages_in(account, mailbox)?
            .into_iter()
            .filter(|m| m.from.iter().any(|f| f.addr.trim().eq_ignore_ascii_case(&addr)))
            .map(|m| (m.id, m.received_at))
            .collect();
        Ok(sweep_targets(&theirs, mode, self.now()))
    }

    /// Moves `sender`'s mail out of `mailbox` into `to` as `mode` says; `move_all_and_future`
    /// also saves a rule for the mail still to come. Answers what moved and that rule, so the
    /// move can be taken back.
    pub(crate) async fn cmd_sweep(
        &self,
        account: AccountId,
        mailbox: MailboxId,
        sender: &EmailAddress,
        mode: SweepMode,
        to: MailboxId,
    ) -> Result<CommandResult, ErrorCode> {
        let targets = self.sweep_plan(account, mailbox, sender, mode, Some(to))?;
        for id in &targets {
            self.cmd_move(account, *id, mailbox, to)?;
        }
        let mut rule = None;
        if mode == SweepMode::MoveAllAndFuture {
            let addr = sender.addr.trim().to_ascii_lowercase();
            let mut rules: Vec<Rule> = self.setting(account, RULES)?.unwrap_or_default();
            let id = RuleId::new();
            rules.push(Rule {
                id,
                name: format!("Dọn thư từ {addr}"),
                enabled: true,
                created_at: self.now(),
                match_mode: MatchMode::All,
                conditions: vec![Condition { field: RuleField::From, op: TextOp::Is, value: addr }],
                actions: vec![Action::MoveTo { mailbox: to }],
            });
            self.cmd_save_rules(account, rules).await?;
            rule = Some(id);
        }
        Ok(CommandResult::Swept { moved: u32::try_from(targets.len()).unwrap_or(u32::MAX), messages: targets, rule })
    }

    // ---- Quick Steps -------------------------------------------------------------------

    pub(crate) fn cmd_save_quick_steps(&self, account: AccountId, steps: Vec<QuickStep>) -> Result<CommandResult, ErrorCode> {
        self.record(account)?;
        validate_quick_steps(&steps)?;
        let known: HashSet<MailboxId> = self.mailboxes(account)?.iter().map(|m| m.id).collect();
        let unknown = steps.iter().flat_map(|s| &s.actions).any(|a| matches!(a, QuickAction::MoveTo { mailbox } if !known.contains(mailbox)));
        if unknown {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        self.commit(account, vec![put_setting(QUICK_STEPS.into(), &steps, Vec::new())?])?;
        Ok(CommandResult::Done)
    }

    pub(crate) fn query_quick_steps(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        self.record(account)?;
        Ok(QueryResult::QuickSteps { steps: self.setting(account, QUICK_STEPS)?.unwrap_or_default() })
    }

    /// Runs the Quick Step called `name` on `message`, shown in `mailbox`, one action after the
    /// other. It stops at the first refused action; the earlier ones stay done.
    pub(crate) async fn cmd_run_quick_step(
        &self,
        account: AccountId,
        name: &str,
        message: MessageId,
        mailbox: MailboxId,
    ) -> Result<CommandResult, ErrorCode> {
        let steps: Vec<QuickStep> = self.setting(account, QUICK_STEPS)?.unwrap_or_default();
        let wanted = name.trim().to_lowercase();
        let step = steps.into_iter().find(|s| s.name.trim().to_lowercase() == wanted).ok_or_else(bad_input)?;
        if !self.message(account, message)?.mailboxes.contains(&mailbox) {
            return Err(ErrorCode::InvalidInput { field: InputField::Mailbox });
        }
        for action in step.actions {
            match action {
                QuickAction::AddLabel { label } => self.cmd_label(account, message, &label, true).await?,
                QuickAction::MarkRead => self.cmd_set_keyword(account, message, keyword(Keyword::SEEN)?, true)?,
                QuickAction::MarkUnread => self.cmd_set_keyword(account, message, keyword(Keyword::SEEN)?, false)?,
                QuickAction::Flag => self.cmd_set_keyword(account, message, keyword(Keyword::FLAGGED)?, true)?,
                QuickAction::Pin => self.cmd_set_pinned(account, message, true)?,
                QuickAction::MoveTo { mailbox: to } => self.cmd_move(account, message, mailbox, to)?,
                QuickAction::Archive => self.cmd_archive(account, message).await?,
                QuickAction::Delete => self.cmd_delete(account, message)?,
            };
        }
        Ok(CommandResult::Done)
    }

    // ---- Focused / Other ---------------------------------------------------------------

    /// What the split of this account rests on: the user's overrides, and everyone the user
    /// wrote to (the recipients of `Sent`, the senders of messages answered).
    pub(crate) fn focus_context(&self, account: AccountId) -> Result<FocusContext, ErrorCode> {
        let overrides: Vec<(String, Focus)> = self.setting(account, FOCUS_OVERRIDES)?.unwrap_or_default();
        let correspondents = self.scan_correspondents(account)?.into_iter().map(|c| c.address.key()).collect();
        Ok(FocusContext { overrides, correspondents })
    }

    /// Everyone the user wrote to: the `To`/`Cc` of `Sent` and the senders of answered `Inbox`
    /// messages, one entry per address ([`EmailAddress::key`]) with the latest display name seen,
    /// how many messages involved it and when the latest one was. Unranked.
    fn scan_correspondents(&self, account: AccountId) -> Result<Vec<Correspondent>, ErrorCode> {
        let mut people: HashMap<String, Correspondent> = HashMap::new();
        let mut note = |a: &EmailAddress, at: UtcTimestamp| {
            let key = a.key();
            if !key.contains('@') {
                return;
            }
            let entry = people
                .entry(key)
                .or_insert_with(|| Correspondent { address: EmailAddress::new(a.addr.trim()), count: 0, last: at });
            entry.count += 1;
            let name = a.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
            if (at >= entry.last || entry.address.name.is_none())
                && let Some(name) = name
            {
                entry.address.name = Some(name.to_owned());
            }
            entry.last = entry.last.max(at);
        };
        if let Ok(sent) = self.mailbox_by_role(account, MailboxRole::Sent) {
            for m in self.messages_in(account, sent.id)? {
                for a in m.to.iter().chain(&m.cc) {
                    note(a, m.received_at);
                }
            }
        }
        if let Ok(inbox) = self.mailbox_by_role(account, MailboxRole::Inbox) {
            for m in self.messages_in(account, inbox.id)?.iter().filter(|m| m.keywords.iter().any(|k| k.as_str() == Keyword::ANSWERED)) {
                for a in &m.from {
                    note(a, m.received_at);
                }
            }
        }
        Ok(people.into_values().collect())
    }

    /// [`Query::Correspondents`](crate::Query::Correspondents): the people the user wrote to,
    /// most frequent first, then most recent, own addresses left out, at most
    /// [`MAX_CORRESPONDENTS`].
    pub(crate) fn query_correspondents(&self, account: AccountId) -> Result<QueryResult, ErrorCode> {
        let own = self.record(account)?.address.key();
        let mut people = self.scan_correspondents(account)?;
        people.retain(|c| c.address.key() != own);
        people.sort_by(|a, b| b.count.cmp(&a.count).then(b.last.cmp(&a.last)).then_with(|| a.address.key().cmp(&b.address.key())));
        people.truncate(MAX_CORRESPONDENTS);
        Ok(QueryResult::Correspondents { people: people.into_iter().map(|c| c.address).collect() })
    }

    /// "Always move this sender to …"; `None` lets the classification decide again.
    pub(crate) fn cmd_set_focus_override(&self, account: AccountId, sender: &EmailAddress, focus: Option<Focus>) -> Result<CommandResult, ErrorCode> {
        self.record(account)?;
        let addr = sender.addr.trim().to_ascii_lowercase();
        if !addr.contains('@') {
            return Err(ErrorCode::InvalidInput { field: InputField::Address });
        }
        let mut overrides: Vec<(String, Focus)> = self.setting(account, FOCUS_OVERRIDES)?.unwrap_or_default();
        overrides.retain(|(a, _)| *a != addr);
        if let Some(f) = focus {
            overrides.push((addr, f));
        }
        self.commit(account, vec![put_setting(FOCUS_OVERRIDES.into(), &overrides, Vec::new())?])?;
        Ok(CommandResult::Done)
    }
}
