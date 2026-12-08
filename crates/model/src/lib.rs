//! `vietmail-model` (layer L1): Mailbox model, ThreadIndex (Union-Find), RuleAst + Sieve compiler, Authentication-Results analysis (tasks 2.2, 2.3, 2.5).
//!
//! Scaffold only: the layer boundary exists so `cargo xtask layers` guards it from day one.
//! The implementation lands in the phase named in `openspec/changes/email-module-core/tasks.md`.
#![forbid(unsafe_code)]
