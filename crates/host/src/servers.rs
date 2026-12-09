//! `servers.json`: where each account's server lives. Never holds a secret.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use vietmail_core_types::{AccountId, ErrorCode, InputField, ProviderKind};
use vietmail_net::stream::{Endpoint, Security};

/// How a connection is secured. There is no clear-text option.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    /// TLS from the first byte (IMAPS 993, submissions 465).
    Tls,
    /// Mandatory STARTTLS (IMAP 143, submission 587, ManageSieve 4190).
    Starttls,
}

/// One service of an IMAP/SMTP account.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointConfig {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
}

impl EndpointConfig {
    pub(crate) fn endpoint(&self) -> Endpoint {
        let security = match self.tls {
            TlsMode::Tls => Security::ImplicitTls,
            TlsMode::Starttls => Security::StartTls,
        };
        Endpoint { host: self.host.clone(), port: self.port, security }
    }

    fn valid(&self) -> bool {
        let host = self.host.trim();
        !host.is_empty() && host == self.host && !host.contains(['/', ' ', '@']) && self.port != 0
    }
}

/// An account's server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "protocol", rename_all = "snake_case")]
pub enum ServerConfig {
    /// Stalwart: the JMAP session URL (`https://host/.well-known/jmap`).
    Jmap { session_url: String, user: String },
    Imap { imap: EndpointConfig, smtp: EndpointConfig, managesieve: Option<EndpointConfig>, user: String },
}

impl ServerConfig {
    /// Refuses what can never work: JMAP for a non-Stalwart provider (and the reverse), a
    /// non-HTTPS session URL, an empty user or host.
    ///
    /// # Errors
    /// `invalid_input { server }`.
    pub fn validate(&self, provider: ProviderKind) -> Result<(), ErrorCode> {
        let bad = ErrorCode::InvalidInput { field: InputField::Server };
        let ok = match self {
            Self::Jmap { session_url, user } => {
                provider == ProviderKind::Stalwart
                    && session_url.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"))
                    && session_url.len() > 8
                    && !user.trim().is_empty()
            }
            Self::Imap { imap, smtp, managesieve, user } => {
                provider != ProviderKind::Stalwart
                    && imap.valid()
                    && smtp.valid()
                    && managesieve.as_ref().is_none_or(EndpointConfig::valid)
                    && !user.trim().is_empty()
            }
        };
        if ok { Ok(()) } else { Err(bad) }
    }
}

pub(crate) fn load(path: &Path) -> Result<BTreeMap<AccountId, ServerConfig>, ErrorCode> {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| ErrorCode::StorageCorrupted),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e.into()),
    }
}

/// Read, change, write to a temporary file, rename over: a crash leaves the old or the new file.
pub(crate) fn update(path: &Path, change: impl FnOnce(&mut BTreeMap<AccountId, ServerConfig>)) -> Result<(), ErrorCode> {
    let mut all = load(path)?;
    change(&mut all);
    let bytes = serde_json::to_vec_pretty(&all).map_err(|_| ErrorCode::InvalidInput { field: InputField::Server })?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}
