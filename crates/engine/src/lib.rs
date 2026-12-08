//! `vietmail-engine` (layer L4): EngineFacade: async Command/Query + DomainEvent stream, sync, outbox, shared mailbox (tasks 4.1-4.4).
//!
//! Scaffold only: the layer boundary exists so `cargo xtask layers` guards it from day one.
//! The implementation lands in the phase named in `openspec/changes/email-module-core/tasks.md`.
#![forbid(unsafe_code)]
