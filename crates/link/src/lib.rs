//! `vietmail-link` (layer L0): URL / Punycode (RFC 3492) normalisation and attachment checks
//! (task 2.5, spam-phishing-defense spec).
//!
//! - [`url_host`], [`shown_url_host`], [`domain_to_ascii`], [`domain_to_unicode`]: host names
//!   in one canonical form, so link and sender checks compare like with like.
//! - [`classify_attachment`]: the single decision on whether an attachment may be opened
//!   directly, from its name (unified dangerous-extension list, double extension), its magic
//!   bytes, for ZIP archives the names of the entries inside, and whether a ZIP, RAR or 7z
//!   archive is password-protected.
#![forbid(unsafe_code)]

mod archive;
mod attachment;
mod host;

pub use attachment::{ContentKind, classify_attachment, ensure_safe_to_open, sniff, suite_app_to_open};
pub use host::{domain_to_ascii, domain_to_unicode, same_site, shown_url_host, url_host};
