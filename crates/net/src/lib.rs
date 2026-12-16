//! `vietmail-net` (layer L3): network adapters — TLS transport, IMAP/SMTP/ManageSieve clients,
//! the JMAP and IMAP/SMTP [`vietmail_ports::MailBackend`]s, OAuth 2.0 PKCE, DNS SRV discovery and the
//! BYOK / local AI provider adapter ([`ai::HttpAiProvider`]).
//!
//! TLS is always rustls (ring) with the platform verifier; nothing is ever sent in clear text.
#![forbid(unsafe_code)]

pub mod ai;
pub mod auth;
pub mod http;
pub mod imap_backend;
pub mod imap_client;
pub mod jmap_backend;
pub mod oauth;
pub mod public_ip;
pub mod sieve_client;
pub mod smtp_client;
pub mod srv;
pub mod stream;
pub mod tls;
