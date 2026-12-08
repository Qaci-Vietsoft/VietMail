use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use vietmail_core_types::{
    EmailAddress, EntityKind, ErrorCode, InputField, Keyword, MailboxId, MessageId, RuleId, UtcTimestamp,
};
use vietmail_ports::{Clock, PendingOpKind};

use super::*;

/// A monotonic clock that advances by `step` on every reading.
struct SteppingClock {
    now: Mutex<Duration>,
    step: Duration,
}

impl SteppingClock {
    fn new(step: Duration) -> Self {
        Self { now: Mutex::new(Duration::ZERO), step }
    }
}

impl Clock for SteppingClock {
    fn now_utc(&self) -> UtcTimestamp {
        UtcTimestamp::from_millis(0)
    }

    fn monotonic(&self) -> Duration {
        let mut now = self.now.lock().unwrap();
        *now += self.step;
        *now
    }
}

fn rule(conditions: Vec<Condition>, actions: Vec<Action>) -> Rule {
    Rule {
        id: RuleId::new(),
        name: "Quy tắc".into(),
        enabled: true,
        created_at: UtcTimestamp::from_millis(1_000),
        match_mode: MatchMode::All,
        conditions,
        actions,
    }
}

fn cond(field: RuleField, value: &str) -> Condition {
    Condition { field, op: TextOp::Contains, value: value.into() }
}

// --- folders-labels-rules › Server-Side Sieve Filtering on Stalwart ---

#[test]
fn sieve_rule_uses_mailboxid_and_survives_rename() {
    let (hoa_don, tai_chinh) = (MailboxId::new(), MailboxId::new());
    let mut boxes = HashMap::from([
        (hoa_don, SieveMailbox { server_id: "Mb1".into(), name: "Hóa đơn".into() }),
        (tai_chinh, SieveMailbox { server_id: "Mb2".into(), name: "Tài chính".into() }),
    ]);
    let r = rule(
        vec![cond(RuleField::From, "billing@vendor.com")],
        vec![
            Action::MoveTo { mailbox: hoa_don },
            Action::AddLabel { label: LabelTarget::Mailbox { mailbox: tai_chinh } },
        ],
    );
    let script = compile_sieve(std::slice::from_ref(&r), &boxes).unwrap();
    assert!(script.contains("require [\"fileinto\", \"mailboxid\"];"), "{script}");
    assert!(script.contains("if address :all :contains \"from\" \"billing@vendor.com\" {"), "{script}");
    assert!(script.contains("fileinto :mailboxid \"Mb1\" \"Hóa đơn\";"), "{script}");
    assert!(script.contains("fileinto :mailboxid \"Mb2\" \"Tài chính\";"), "{script}");

    // Renaming the folder changes only the fallback name; the id still selects it.
    boxes.insert(hoa_don, SieveMailbox { server_id: "Mb1".into(), name: "Hóa đơn 2026".into() });
    let renamed = compile_sieve(&[r], &boxes).unwrap();
    assert!(renamed.contains("fileinto :mailboxid \"Mb1\" \"Hóa đơn 2026\";"));
}

#[test]
fn include_never_overwrites_the_vacation_script() {
    let vacation = "# kịch bản nghỉ phép\r\nrequire [\"vacation\"]; # tự động\r\nvacation :days 7 \"Tôi đang nghỉ phép; sẽ trả lời sau\";\r\n";
    let installed = with_rules_include(Some(vacation));
    let include = format!("require \"include\";\ninclude :personal \"{RULES_SCRIPT_NAME}\";\n");
    assert_eq!(installed.replacen(&include, "", 1), vacation, "the original script must be kept byte for byte");
    let require_end = installed.find("# tự động\r\n").unwrap();
    assert!(installed.find(&include).unwrap() > require_end, "include goes after the leading require");
    assert!(installed.find(&include).unwrap() < installed.find("vacation :days").unwrap());
    // Idempotent.
    assert_eq!(with_rules_include(Some(&installed)), installed);
    // No active script yet.
    assert_eq!(with_rules_include(None), include);
    // A script without require: the include goes first.
    assert_eq!(with_rules_include(Some("keep;\n")), format!("{include}keep;\n"));
}

#[test]
fn sieve_flags_keywords_and_forward() {
    let r = Rule {
        match_mode: MatchMode::Any,
        ..rule(
            vec![cond(RuleField::Subject, "Báo \"giá\""), cond(RuleField::Cc, "sep@x.example")],
            vec![
                Action::MarkRead,
                Action::Flag,
                Action::AddLabel {
                    label: LabelTarget::Keyword { keyword: Keyword::new("vm-label-tai-chinh").unwrap() },
                },
                Action::Forward { to: EmailAddress::new("tro-ly@x.example") },
            ],
        )
    };
    let script = compile_sieve(&[r], &HashMap::new()).unwrap();
    assert!(script.contains("require [\"copy\", \"imap4flags\"];"), "{script}");
    assert!(
        script.contains(
            "anyof (header :contains \"subject\" \"Báo \\\"giá\\\"\", address :all :contains \"cc\" \"sep@x.example\")"
        ),
        "{script}"
    );
    assert!(script.contains("addflag [\"\\\\Seen\", \"\\\\Flagged\", \"vm-label-tai-chinh\"];"), "{script}");
    assert!(script.contains("redirect :copy \"tro-ly@x.example\";"));
}

#[test]
fn sieve_refuses_unknown_mailboxes_and_control_characters() {
    let r = rule(vec![], vec![Action::MoveTo { mailbox: MailboxId::new() }]);
    assert_eq!(compile_sieve(&[r], &HashMap::new()), Err(ErrorCode::NotFound { entity: EntityKind::Mailbox }));
    let r = rule(vec![cond(RuleField::Subject, "a\r\nstop;")], vec![Action::MarkRead]);
    assert_eq!(compile_sieve(&[r], &HashMap::new()), Err(ErrorCode::InvalidInput { field: InputField::Rule }));
    let disabled = Rule { enabled: false, ..rule(vec![], vec![Action::MarkRead]) };
    assert!(!compile_sieve(&[disabled], &HashMap::new()).unwrap().contains("if "));
}

// --- folders-labels-rules › Client-Side Rules Fallback for External Accounts ---

fn newsletter_rule(doc_sau: MailboxId) -> Rule {
    rule(vec![cond(RuleField::Subject, "[Newsletter]")], vec![Action::MarkRead, Action::MoveTo { mailbox: doc_sau }])
}

fn message<'a>(at: i64, subject: &'a str, from: &'a [EmailAddress]) -> ClientMessage<'a> {
    ClientMessage { id: MessageId::new(), received_at: UtcTimestamp::from_millis(at), from, to: &[], cc: &[], subject }
}

#[test]
fn new_newsletter_is_marked_read_and_moved_through_pending_ops() {
    let (inbox, doc_sau) = (MailboxId::new(), MailboxId::new());
    let from = [EmailAddress::new("news@shop.example")];
    let m = message(5_000, "[Newsletter] Tuần 48", &from);
    let out = run_client_rules(
        &[newsletter_rule(doc_sau)],
        &m,
        inbox,
        UtcTimestamp::from_millis(4_000),
        &SteppingClock::new(Duration::from_millis(1)),
    );
    assert_eq!(
        out.ops,
        vec![
            PendingOpKind::SetKeyword { message: m.id, keyword: Keyword::new(Keyword::SEEN).unwrap() },
            PendingOpKind::PatchMailboxes { message: m.id, add: vec![doc_sau], remove: vec![inbox] },
        ]
    );
    assert!(out.over_budget.is_empty());
}

#[test]
fn old_messages_are_never_re_run() {
    let (inbox, doc_sau) = (MailboxId::new(), MailboxId::new());
    let clock = SteppingClock::new(Duration::ZERO);
    let r = newsletter_rule(doc_sau);
    // At or below the high-water mark: already synced before.
    let seen = message(4_000, "[Newsletter] Tuần 47", &[]);
    assert_eq!(
        run_client_rules(std::slice::from_ref(&r), &seen, inbox, UtcTimestamp::from_millis(4_000), &clock),
        ClientRunOutcome::default()
    );
    // Older than the rule itself.
    let before_rule = message(900, "[Newsletter] Tuần 1", &[]);
    assert_eq!(
        run_client_rules(&[r], &before_rule, inbox, UtcTimestamp::from_millis(0), &clock),
        ClientRunOutcome::default()
    );
}

#[test]
fn over_budget_rules_are_skipped_and_the_message_stays() {
    let (inbox, doc_sau) = (MailboxId::new(), MailboxId::new());
    let first = newsletter_rule(doc_sau);
    let second = rule(vec![], vec![Action::Flag]);
    let m = message(5_000, "[Newsletter] Tuần 48", &[]);
    let slow = SteppingClock::new(Duration::from_millis(250));
    let out = run_client_rules(&[first.clone(), second.clone()], &m, inbox, UtcTimestamp::from_millis(0), &slow);
    assert!(out.ops.is_empty(), "no operation: the message stays in Inbox");
    assert_eq!(out.over_budget, vec![first.id, second.id]);
    assert!(out.applied.is_empty());
}

#[test]
fn client_side_forward_is_refused_and_actions_are_deduplicated() {
    let (inbox, label) = (MailboxId::new(), MailboxId::new());
    let from = [EmailAddress::new("Sep@Company.Example")];
    let r = rule(
        vec![Condition { field: RuleField::From, op: TextOp::Is, value: "sep@company.example".into() }],
        vec![
            Action::Forward { to: EmailAddress::new("me@gmail.example") },
            Action::AddLabel { label: LabelTarget::Mailbox { mailbox: label } },
            Action::AddLabel { label: LabelTarget::Mailbox { mailbox: label } },
            Action::MoveTo { mailbox: inbox },
        ],
    );
    let m = message(5_000, "Họp", &from);
    let out = run_client_rules(
        std::slice::from_ref(&r),
        &m,
        inbox,
        UtcTimestamp::from_millis(0),
        &SteppingClock::new(Duration::ZERO),
    );
    assert_eq!(out.forward_refused, vec![r.id]);
    assert_eq!(out.ops, vec![PendingOpKind::PatchMailboxes { message: m.id, add: vec![label], remove: vec![] }]);
    // Display names are not matched: a sender cannot smuggle the boss's address into them.
    let spoof = [EmailAddress::with_name("sep@company.example", "x@evil.example")];
    let m = message(5_000, "Họp", &spoof);
    assert!(
        run_client_rules(&[r], &m, inbox, UtcTimestamp::from_millis(0), &SteppingClock::new(Duration::ZERO))
            .ops
            .is_empty()
    );
}

#[test]
fn rules_round_trip_through_json() {
    let r = newsletter_rule(MailboxId::new());
    let json = serde_json::to_string(&r).unwrap();
    assert_eq!(serde_json::from_str::<Rule>(&json).unwrap(), r);
}
