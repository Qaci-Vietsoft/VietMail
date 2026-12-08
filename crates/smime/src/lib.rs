//! `vietmail-smime` (layer L2): S/MIME CMS SignedData / EnvelopedData / AuthEnvelopedData over ports::KeyProvider (task 5.1).
//!
//! Scaffold only: the layer boundary exists so `cargo xtask layers` guards it from day one.
//! The implementation lands in the phase named in `openspec/changes/email-module-core/tasks.md`.
#![forbid(unsafe_code)]
