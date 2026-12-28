//! The JMAP Session resource (RFC 8620 §2): endpoints, accounts (own and shared, JMAP Sharing)
//! and the capability table each account exposes.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde_json::Value;
use vietmail_core_types::{AccountCapabilities, DelayedSendCapability, ErrorCode, LabelModel, PushMode};

use crate::{ERR, is_valid_id};

pub const CORE: &str = "urn:ietf:params:jmap:core";
pub const MAIL: &str = "urn:ietf:params:jmap:mail";
pub const SUBMISSION: &str = "urn:ietf:params:jmap:submission";
pub const SIEVE: &str = "urn:ietf:params:jmap:sieve";
pub const WEBSOCKET: &str = "urn:ietf:params:jmap:websocket";
pub const PRINCIPALS: &str = "urn:ietf:params:jmap:principals";

/// One account visible to the signed-in user.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountInfo {
    pub name: String,
    #[serde(default)]
    pub is_personal: bool,
    #[serde(default)]
    pub is_read_only: bool,
    #[serde(default)]
    pub account_capabilities: BTreeMap<String, Value>,
}

/// The parsed session.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub capabilities: BTreeMap<String, Value>,
    pub accounts: BTreeMap<String, AccountInfo>,
    #[serde(default)]
    pub primary_accounts: BTreeMap<String, String>,
    #[serde(default)]
    pub username: String,
    pub api_url: String,
    pub download_url: String,
    pub upload_url: String,
    #[serde(default)]
    pub event_source_url: String,
    #[serde(default)]
    pub state: String,
}

/// A mailbox owned by someone else that this user may open (shared-mailbox spec).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedAccount {
    pub account_id: String,
    pub name: String,
    pub read_only: bool,
}

/// Limits of the core capability that requests must respect.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreLimits {
    pub max_size_upload: u64,
    pub max_calls_in_request: usize,
    pub max_objects_in_get: usize,
    pub max_objects_in_set: usize,
}

impl Session {
    /// Parses and sanity-checks a session document.
    ///
    /// # Errors
    /// `protocol_violation { jmap }` when malformed, lacking core/mail, or naming an invalid id.
    pub fn parse(bytes: &[u8]) -> Result<Self, ErrorCode> {
        let s: Self = serde_json::from_slice(bytes).map_err(|_| ERR)?;
        if !s.capabilities.contains_key(CORE) || s.api_url.is_empty() || s.accounts.keys().any(|k| !is_valid_id(k)) {
            return Err(ERR);
        }
        if s.primary_accounts.values().any(|v| !s.accounts.contains_key(v)) {
            return Err(ERR);
        }
        Ok(s)
    }

    /// The user's own mail account.
    #[must_use]
    pub fn primary_mail_account(&self) -> Option<&str> {
        self.primary_accounts.get(MAIL).map(String::as_str)
    }

    /// Accounts other than the user's own that carry mail (JMAP Sharing).
    #[must_use]
    pub fn shared_accounts(&self) -> Vec<SharedAccount> {
        let primary = self.primary_mail_account();
        self.accounts
            .iter()
            .filter(|(id, a)| Some(id.as_str()) != primary && !a.is_personal && a.account_capabilities.contains_key(MAIL))
            .map(|(id, a)| SharedAccount { account_id: id.clone(), name: a.name.clone(), read_only: a.is_read_only })
            .collect()
    }

    #[must_use]
    pub fn core_limits(&self) -> CoreLimits {
        let core = self.capabilities.get(CORE);
        let num = |k: &str, d: u64| core.and_then(|c| c.get(k)).and_then(Value::as_u64).unwrap_or(d);
        let small = |k: &str, d: u64| usize::try_from(num(k, d).clamp(1, 10_000)).unwrap_or(16);
        CoreLimits {
            max_size_upload: num("maxSizeUpload", 50_000_000),
            max_calls_in_request: small("maxCallsInRequest", 16),
            max_objects_in_get: small("maxObjectsInGet", 500),
            max_objects_in_set: small("maxObjectsInSet", 500),
        }
    }

    /// The capability table of one account, as the frontend sees it.
    #[must_use]
    pub fn account_capabilities(&self, account_id: &str) -> AccountCapabilities {
        let caps = self.accounts.get(account_id).map(|a| &a.account_capabilities);
        let has = |urn: &str| caps.is_some_and(|c| c.contains_key(urn));
        let max_delay = caps
            .and_then(|c| c.get(SUBMISSION))
            .and_then(|s| s.get("maxDelayedSend"))
            .and_then(Value::as_u64)
            .filter(|&m| m > 0);
        let push_mode = if !self.event_source_url.is_empty() {
            PushMode::JmapEventSource
        } else if self.capabilities.get(WEBSOCKET).and_then(|w| w.get("supportsPush")).and_then(Value::as_bool) == Some(true) {
            PushMode::JmapWebSocket
        } else {
            PushMode::None
        };
        AccountCapabilities {
            sieve: has(SIEVE),
            delayed_send: max_delay.map(|max_seconds| DelayedSendCapability { max_seconds }),
            sharing: self.capabilities.contains_key(PRINCIPALS) || !self.shared_accounts().is_empty(),
            label_model: LabelModel::JmapMultiMailbox,
            server_threading: true,
            push_mode,
            // No JMAP capability announces organisation file storage yet.
            cloud_upload_limit: None,
            max_message_size: caps
                .and_then(|c| c.get(MAIL))
                .and_then(|m| m.get("maxSizeAttachmentsPerEmail"))
                .and_then(Value::as_u64)
                .filter(|&m| m > 0),
            vacation_sieve: caps
                .and_then(|c| c.get(SIEVE))
                .and_then(|s| s.get("sieveExtensions"))
                .and_then(Value::as_array)
                .is_some_and(|list| list.iter().any(|e| e.as_str().is_some_and(|e| e.eq_ignore_ascii_case("vacation")))),
        }
    }

    /// `downloadUrl` with its RFC 6570 variables expanded.
    #[must_use]
    pub fn download_url(&self, account_id: &str, blob_id: &str, name: &str, media_type: &str) -> String {
        self.download_url
            .replace("{accountId}", &encode(account_id))
            .replace("{blobId}", &encode(blob_id))
            .replace("{name}", &encode(name))
            .replace("{type}", &encode(media_type))
    }

    #[must_use]
    pub fn upload_url(&self, account_id: &str) -> String {
        self.upload_url.replace("{accountId}", &encode(account_id))
    }

    /// `eventSourceUrl` for `Email`/`Mailbox` state changes (pings every 60 s keep it alive).
    #[must_use]
    pub fn event_source_url(&self) -> Option<String> {
        if self.event_source_url.is_empty() {
            return None;
        }
        Some(
            self.event_source_url
                .replace("{types}", "Email,Mailbox,EmailSubmission")
                .replace("{closeafter}", "no")
                .replace("{ping}", "60"),
        )
    }
}

/// Percent-encodes everything outside RFC 3986 unreserved characters.
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A Stalwart-like session: alice's own account plus the shared `support@` account.
    pub(crate) const SESSION: &str = r#"{
      "capabilities": {
        "urn:ietf:params:jmap:core": {"maxSizeUpload": 50000000, "maxCallsInRequest": 32, "maxObjectsInGet": 500, "maxObjectsInSet": 500},
        "urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {}, "urn:ietf:params:jmap:sieve": {},
        "urn:ietf:params:jmap:principals": {},
        "urn:ietf:params:jmap:websocket": {"url": "wss://mail.company.example/jmap/ws", "supportsPush": true}
      },
      "accounts": {
        "a1": {"name": "alice@company.example", "isPersonal": true, "isReadOnly": false,
               "accountCapabilities": {"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:sieve": {},
                 "urn:ietf:params:jmap:submission": {"maxDelayedSend": 2592000, "submissionExtensions": {"FUTURERELEASE": []}}}},
        "s9": {"name": "support@company.example", "isPersonal": false, "isReadOnly": false,
               "accountCapabilities": {"urn:ietf:params:jmap:mail": {}, "urn:ietf:params:jmap:submission": {"maxDelayedSend": 0}}}
      },
      "primaryAccounts": {"urn:ietf:params:jmap:mail": "a1", "urn:ietf:params:jmap:submission": "a1"},
      "username": "alice@company.example",
      "apiUrl": "https://mail.company.example/jmap/",
      "downloadUrl": "https://mail.company.example/jmap/download/{accountId}/{blobId}/{name}?accept={type}",
      "uploadUrl": "https://mail.company.example/jmap/upload/{accountId}/",
      "eventSourceUrl": "https://mail.company.example/jmap/eventsource/?types={types}&closeafter={closeafter}&ping={ping}",
      "state": "s1"
    }"#;

    /// multi-account › capability discovery for a Stalwart account.
    #[test]
    fn capabilities_are_discovered_from_the_session() {
        let s = Session::parse(SESSION.as_bytes()).unwrap();
        assert_eq!(s.primary_mail_account(), Some("a1"));
        let caps = s.account_capabilities("a1");
        assert!(caps.sieve && caps.sharing && caps.server_threading);
        assert_eq!(caps.delayed_send, Some(DelayedSendCapability { max_seconds: 2_592_000 }));
        assert_eq!(caps.label_model, LabelModel::JmapMultiMailbox);
        assert_eq!(caps.push_mode, PushMode::JmapEventSource);
        let shared = s.account_capabilities("s9");
        assert!(!shared.sieve);
        assert_eq!(shared.delayed_send, None);
        assert_eq!(s.core_limits().max_calls_in_request, 32);
    }

    /// shared-mailbox › Hiển thị hộp thư dùng chung (discovery part).
    #[test]
    fn shared_accounts_are_listed_separately() {
        let s = Session::parse(SESSION.as_bytes()).unwrap();
        assert_eq!(
            s.shared_accounts(),
            vec![SharedAccount { account_id: "s9".into(), name: "support@company.example".into(), read_only: false }]
        );
    }

    #[test]
    fn url_templates_are_expanded_and_encoded() {
        let s = Session::parse(SESSION.as_bytes()).unwrap();
        assert_eq!(
            s.download_url("a1", "Gb1", "Báo giá.pdf", "application/pdf"),
            "https://mail.company.example/jmap/download/a1/Gb1/B%C3%A1o%20gi%C3%A1.pdf?accept=application%2Fpdf"
        );
        assert_eq!(s.upload_url("a1"), "https://mail.company.example/jmap/upload/a1/");
        assert!(s.event_source_url().unwrap().ends_with("types=Email,Mailbox,EmailSubmission&closeafter=no&ping=60"));
    }

    #[test]
    fn hostile_sessions_are_rejected() {
        assert!(Session::parse(b"{}").is_err());
        assert!(Session::parse(b"[]").is_err());
        let bad_id = SESSION.replace("\"s9\": {", "\"s9/../x\": {");
        assert!(Session::parse(bad_id.as_bytes()).is_err());
        let dangling = SESSION.replace("\"urn:ietf:params:jmap:submission\": \"a1\"", "\"urn:ietf:params:jmap:submission\": \"zz\"");
        assert!(Session::parse(dangling.as_bytes()).is_err());
    }
}
