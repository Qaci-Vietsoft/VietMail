//! `vietmail-model` (layer L1): pure domain logic, no I/O.
//!
//! - [`thread`]: `ThreadIndex`, linear Union-Find conversation grouping (task 2.2).
//! - [`rules`]: the unified `RuleAst`, its Sieve compiler and the client-side executor (task 2.3).
//! - [`auth_results`]: tamper-resistant `Authentication-Results` reading (task 2.5).
//! - [`phishing`]: external senders, homograph domains, display-name addresses, link/`href` mismatches (task 2.5).
//! - [`ical`]: iCalendar invitations and the RSVP reply writer (task 3.4).
//! - [`compose`]: forgotten-attachment reminder and salutation check on the new text (task 3.2).
//! - [`phrases`]: real Vietnamese words in the wrong place (`bao cáo`).
//! - [`student_templates`]: the built-in Vietnamese student template pack (task 3.2).
//! - [`einvoice`]: Vietnamese XML e-invoices (TT78 / NĐ123), read without any DTD, and the CSV table.
//! - [`triage`]: Sweep targets, Quick Step checks and the Focused / Other split.
#![forbid(unsafe_code)]

pub mod auth_results;
pub mod compose;
pub mod einvoice;
pub mod ical;
pub mod labels;
pub mod phishing;
pub mod phrases;
pub mod rules;
pub mod student_templates;
pub mod thread;
pub mod triage;

pub use auth_results::{AuthResult, AuthSummary, evaluate_authentication_results, sender_vouched};
pub use compose::{SalutationPart, attachment_mention, missing_salutation_parts, unquoted_text};
pub use einvoice::{MAX_EINVOICE_BYTES, einvoice_csv, parse_einvoice};
pub use labels::{LABEL_PREFIX, label_keyword};
pub use phishing::{
    KnownCorrespondents, OrganizationDomains, analyze_message, check_external_sender, check_link, check_links, check_sender,
};
pub use phrases::misused_words;
pub use rules::{
    Action, AutoReply, ClientMessage, ClientRunOutcome, Condition, LabelTarget, MatchMode, RULE_BUDGET, RULES_SCRIPT_NAME,
    Rule, RuleField, SieveMailbox, TextOp, VACATION_SCRIPT_NAME, compile_sieve, compile_vacation, disable_redirect,
    run_client_rules, sieve_redirects, with_include, with_rules_include,
};
pub use student_templates::{STUDENT_TEMPLATES, StudentTemplate, TemplateField, student_template, unfilled_placeholders};
pub use triage::{
    Focus, FocusSignals, MAX_QUICK_ACTIONS, MAX_QUICK_STEPS, QuickAction, QuickStep, SweepMode, classify, sweep_targets,
    validate_quick_steps,
};
pub use thread::{
    MAX_MSG_ID_BYTES, MAX_REFERENCES, Thread, ThreadIndex, ThreadInput, normalize_subject, parse_msg_ids,
};
