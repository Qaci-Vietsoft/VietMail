//! `vietmail-net` (layer L3): tokio + rustls transport, DNS SRV, OAuth PKCE loopback; ports::MailBackend for JMAP and IMAP/SMTP (task 3.3).
//!
//! Scaffold only: the layer boundary exists so `cargo xtask layers` guards it from day one.
//! The implementation lands in the phase named in `openspec/changes/email-module-core/tasks.md`.
#![forbid(unsafe_code)]
