//! ManageSieve (RFC 5804): installs the rules script for IMAP accounts whose server runs Sieve.

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use vietmail_core_types::{AccountId, ErrorCode, Protocol, RequiredCapability};
use vietmail_model::with_rules_include;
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

/// Uploads `script` as [`RULES_SCRIPT`] and makes the active script include it, keeping that
/// script (e.g. vacation) active and otherwise unchanged.
///
/// # Errors
/// `starttls_refused`, `auth_required`, `capability_missing { sieve }` without `include`,
/// `server_rejected`, transport errors.
pub async fn install_rules(
    endpoint: &Endpoint,
    tls: Arc<ClientConfig>,
    timeout: Duration,
    creds: &Credentials,
    account: AccountId,
    script: &str,
) -> Result<(), ErrorCode> {
    let conn = Conn::connect(endpoint, tls.clone(), timeout).await?;
    let mut s = Session { conn, reader: FrameReader::new(P) };
    let mut caps = SieveCaps::from_lines(&s.until_ok().await?);
    if endpoint.security == Security::StartTls {
        if !caps.starttls {
            return Err(ErrorCode::StarttlsRefused);
        }
        s.conn.send_before_tls(&ms::starttls()).await?;
        s.until_ok().await.map_err(|_| ErrorCode::StarttlsRefused)?;
        if s.reader.buffered() != 0 {
            return Err(ErrorCode::ProtocolViolation { protocol: P });
        }
        s.conn.upgrade(tls, &endpoint.host).await?;
        // RFC 5804 §2.2: the server re-sends its capabilities after the handshake.
        caps = SieveCaps::from_lines(&s.until_ok().await?);
    }
    if !caps.supports_include() {
        return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Sieve });
    }
    let auth = match creds {
        Credentials::OAuth { user, tokens } => ms::authenticate("XOAUTH2", &sasl::xoauth2(user, &tokens.access_token().await?)?),
        Credentials::Password { user, password } => ms::authenticate("PLAIN", &sasl::plain(user, password)?),
    };
    s.call(&auth).await.map_err(|e| if e == ErrorCode::NetworkUnavailable { e } else { ErrorCode::AuthRequired { account } })?;

    let scripts = ms::scripts_from(&s.call(&ms::listscripts()).await?)?;
    s.call(&ms::putscript(RULES_SCRIPT, script)).await?;
    match scripts.iter().find(|(name, active)| *active && name != RULES_SCRIPT) {
        Some((active, _)) => {
            let current = ms::script_from(&s.call(&ms::getscript(active)).await?)?;
            let patched = with_rules_include(Some(&current));
            if patched != current {
                // Same name, still active: only the include line is added.
                s.call(&ms::putscript(active, &patched)).await?;
            }
        }
        None => {
            s.call(&ms::putscript(MAIN_SCRIPT, &with_rules_include(None))).await?;
            s.call(&ms::setactive(MAIN_SCRIPT)).await?;
        }
    }
    let _ = s.conn.send(&ms::logout()).await;
    Ok(())
}
