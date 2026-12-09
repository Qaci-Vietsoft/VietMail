//! `vietmail-model` (layer L1): pure domain logic, no I/O.
//!
//! - [`thread`]: `ThreadIndex`, linear Union-Find conversation grouping (task 2.2).
//! - [`rules`]: the unified `RuleAst`, its Sieve compiler and the client-side executor (task 2.3).
//! - [`auth_results`]: tamper-resistant `Authentication-Results` reading (task 2.5).
//! - [`phishing`]: external senders, homograph domains, display-name addresses, link/`href` mismatches (task 2.5).
#![forbid(unsafe_code)]

pub mod auth_results;
pub mod labels;
pub mod phishing;
pub mod rules;
pub mod thread;

pub use auth_results::{AuthResult, AuthSummary, evaluate_authentication_results};
pub use labels::{LABEL_PREFIX, label_keyword};
pub use phishing::{
    KnownCorrespondents, OrganizationDomains, analyze_message, check_external_sender, check_link, check_links, check_sender,
};
pub use rules::{
    Action, ClientMessage, ClientRunOutcome, Condition, LabelTarget, MatchMode, RULE_BUDGET, RULES_SCRIPT_NAME, Rule,
    RuleField, SieveMailbox, TextOp, compile_sieve, run_client_rules, with_rules_include,
};
pub use thread::{
    MAX_MSG_ID_BYTES, MAX_REFERENCES, Thread, ThreadIndex, ThreadInput, normalize_subject, parse_msg_ids,
};
