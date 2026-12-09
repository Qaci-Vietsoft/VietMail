//! ManageSieve (RFC 5804) for IMAP accounts whose server runs Sieve: installs VietMail's
//! scripts (rules, vacation) by `include`, reads and rewrites scripts.

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use vietmail_core_types::{AccountId, ErrorCode, Protocol, RequiredCapability};
use vietmail_model::with_include;
use vietmail_ports::SieveScriptText;
use vietmail_proto_imap_smtp::imap::FrameReader;
use vietmail_proto_imap_smtp::imap::token::Value;
use vietmail_proto_imap_smtp::managesieve::{self as ms, SieveCaps, SieveResponse};
use vietmail_proto_imap_smtp::sasl;
use vietmail_proto_jmap::sieve::{MAIN_SCRIPT, RULES_SCRIPT};

use crate::auth::Credentials;
use crate::stream::{Conn, Endpoint, Security};

const P: Protocol = Protocol::ManageSieve;

struct Session {
    conn: Conn,
    reader: FrameReader,
}

impl Session {
    /// Reads data lines until the final `OK` (`NO`/`BYE` → error).
    async fn until_ok(&mut self) -> Result<Vec<Vec<Value>>, ErrorCode> {
        let mut data = Vec::new();
        loop {
            let frame = loop {
                if let Some(f) = self.reader.next_frame()? {
                    break f;
                }
                let mut buf = [0_u8; 8192];
                let n = self.conn.recv(&mut buf).await?;
                self.reader.push(buf.get(..n).unwrap_or_default());
            };
            match SieveResponse::parse(&frame)? {
                SieveResponse::Data(d) => data.push(d),
                SieveResponse::Ok { .. } => return Ok(data),
                SieveResponse::No { code, .. } if code.as_deref().is_some_and(|c| c.starts_with("QUOTA")) => {
                    return Err(ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::MessageSize });
                }
                SieveResponse::No { .. } => return Err(ErrorCode::ServerRejected { protocol: P }),
                SieveResponse::Bye { .. } => return Err(ErrorCode::NetworkUnavailable),
            }
        }
    }

    async fn call(&mut self, cmd: &[u8]) -> Result<Vec<Vec<Value>>, ErrorCode> {
        self.conn.send(cmd).await?;
        self.until_ok().await
    }
}

/// Where and as whom to reach the ManageSieve server.
pub struct SieveTarget<'a> {
    pub endpoint: &'a Endpoint,
    pub tls: Arc<ClientConfig>,
    pub timeout: Duration,
    pub creds: &'a Credentials,
    pub account: AccountId,
}

/// Connects, upgrades to TLS when asked and signs in.
async fn open(t: &SieveTarget<'_>) -> Result<(Session, SieveCaps), ErrorCode> {
    let conn = Conn::connect(t.endpoint, t.tls.clone(), t.timeout).await?;
    let mut s = Session { conn, reader: FrameReader::new(P) };
    let mut caps = SieveCaps::from_lines(&s.until_ok().await?);
    if t.endpoint.security == Security::StartTls {
        if !caps.starttls {
            return Err(ErrorCode::StarttlsRefused);
        }
        s.conn.send_before_tls(&ms::starttls()).await?;
        s.until_ok().await.map_err(|_| ErrorCode::StarttlsRefused)?;
        if s.reader.buffered() != 0 {
            return Err(ErrorCode::ProtocolViolation { protocol: P });
        }
        s.conn.upgrade(t.tls.clone(), &t.endpoint.host).await?;
        // RFC 5804 §2.2: the server re-sends its capabilities after the handshake.
        caps = SieveCaps::from_lines(&s.until_ok().await?);
    }
    let auth = match t.creds {
        Credentials::OAuth { user, tokens } => ms::authenticate("XOAUTH2", &sasl::xoauth2(user, &tokens.access_token().await?)?),
        Credentials::Password { user, password } => ms::authenticate("PLAIN", &sasl::plain(user, password)?),
    };
    let account = t.account;
    s.call(&auth).await.map_err(|e| if e == ErrorCode::NetworkUnavailable { e } else { ErrorCode::AuthRequired { account } })?;
    Ok((s, caps))
}

/// Uploads `script` as the personal script `name` and makes the active script include it,
/// keeping that script (e.g. vacation) active and otherwise unchanged.
///
/// # Errors
/// `starttls_refused`, `auth_required`, `capability_missing { sieve }` without `include`,
/// `server_rejected`, transport errors.
pub async fn install_included(t: &SieveTarget<'_>, name: &str, script: &str) -> Result<(), ErrorCode> {
    let (mut s, caps) = open(t).await?;
    if !caps.supports_include() {
        return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve });
    }
    let scripts = ms::scripts_from(&s.call(&ms::listscripts()).await?)?;
    s.call(&ms::putscript(name, script)).await?;
    match scripts.iter().find(|(n, active)| *active && n != name && n != RULES_SCRIPT) {
        Some((active, _)) => {
            let current = ms::script_from(&s.call(&ms::getscript(active)).await?)?;
            let patched = with_include(Some(&current), name);
            if patched != current {
                // Same name, still active: only the include line is added.
                s.call(&ms::putscript(active, &patched)).await?;
            }
        }
        None => {
            s.call(&ms::putscript(MAIN_SCRIPT, &with_include(None, name))).await?;
            s.call(&ms::setactive(MAIN_SCRIPT)).await?;
        }
    }
    let _ = s.conn.send(&ms::logout()).await;
    Ok(())
}

/// [`install_included`] for the rules script.
///
/// # Errors
/// As [`install_included`].
pub async fn install_rules(t: &SieveTarget<'_>, script: &str) -> Result<(), ErrorCode> {
    install_included(t, RULES_SCRIPT, script).await
}

/// Every script on the server with its content.
///
/// # Errors
/// Sign-in and transport errors, `server_rejected`.
pub async fn scripts(t: &SieveTarget<'_>) -> Result<Vec<SieveScriptText>, ErrorCode> {
    let (mut s, _) = open(t).await?;
    let mut out = Vec::new();
    for (name, active) in ms::scripts_from(&s.call(&ms::listscripts()).await?)? {
        let content = ms::script_from(&s.call(&ms::getscript(&name)).await?)?;
        out.push(SieveScriptText { name, active, content });
    }
    let _ = s.conn.send(&ms::logout()).await;
    Ok(out)
}

/// Replaces the content of script `name` (activation untouched).
///
/// # Errors
/// Sign-in and transport errors, `server_rejected` (e.g. a script that does not compile).
pub async fn put_script(t: &SieveTarget<'_>, name: &str, content: &str) -> Result<(), ErrorCode> {
    let (mut s, _) = open(t).await?;
    s.call(&ms::putscript(name, content)).await?;
    let _ = s.conn.send(&ms::logout()).await;
    Ok(())
}
