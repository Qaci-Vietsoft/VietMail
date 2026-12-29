//! An SMTP submission connection driving `proto-imap-smtp::smtp`.

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use vietmail_core_types::{AccountId, EmailAddress, ErrorCode, Protocol, RequiredCapability};
use vietmail_ports::{SubmitError, SubmitPhase};
use vietmail_proto_imap_smtp::sasl;
use vietmail_proto_imap_smtp::smtp::{
    AuthFailure, EhloCaps, Hold, Reply, ReplyReader, Step, Submission, classify_auth_failure, ehlo,
};

use crate::auth::Credentials;
use crate::stream::{Conn, Endpoint, Security};

const P: Protocol = Protocol::Smtp;
/// Name announced in `EHLO` (no host name leaks the user's machine).
const CLIENT_NAME: &str = "vietmail.localhost";
/// How long the server may take to answer once it has the whole message (it scans and stores it
/// first). RFC 5321 §4.5.3.2.6 asks for 10 minutes; giving up early leaves the user not knowing
/// whether the message was sent.
const ACCEPT_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// A connected submission session.
#[derive(Debug)]
pub struct SmtpClient {
    conn: Conn,
    reader: ReplyReader,
    caps: EhloCaps,
}

impl SmtpClient {
    /// Connects, greets and negotiates STARTTLS when required (never continues in clear text).
    ///
    /// # Errors
    /// `network_unavailable`, `tls_handshake_failed`, `starttls_refused`, `protocol_violation`.
    pub async fn connect(endpoint: &Endpoint, tls: Arc<ClientConfig>, timeout: Duration) -> Result<Self, ErrorCode> {
        let conn = Conn::connect(endpoint, tls.clone(), timeout).await?;
        let mut me = Self { conn, reader: ReplyReader::new(), caps: EhloCaps::default() };
        let greeting = me.read_reply().await?;
        if greeting.code != 220 {
            return Err(ErrorCode::ServerTemporarilyUnavailable { protocol: P });
        }
        let before_tls = endpoint.security == Security::StartTls;
        me.ehlo(before_tls).await?;
        if before_tls {
            if !me.caps.starttls {
                return Err(ErrorCode::StarttlsRefused);
            }
            me.conn.send_before_tls(b"STARTTLS\r\n").await?;
            if me.read_reply().await?.code != 220 {
                return Err(ErrorCode::StarttlsRefused);
            }
            if me.reader.buffered() != 0 {
                return Err(ErrorCode::ProtocolViolation { protocol: P });
            }
            me.conn.upgrade(tls, &endpoint.host).await?;
            me.ehlo(false).await?;
        }
        Ok(me)
    }

    async fn ehlo(&mut self, before_tls: bool) -> Result<(), ErrorCode> {
        let cmd = ehlo(CLIENT_NAME);
        if before_tls {
            self.conn.send_before_tls(&cmd).await?;
        } else {
            self.conn.send(&cmd).await?;
        }
        let reply = self.read_reply().await?;
        if reply.code != 250 {
            return Err(ErrorCode::ServerRejected { protocol: P });
        }
        self.caps = EhloCaps::from_reply(&reply);
        Ok(())
    }

    #[must_use]
    pub const fn capabilities(&self) -> &EhloCaps {
        &self.caps
    }

    async fn read_reply(&mut self) -> Result<Reply, ErrorCode> {
        self.read_reply_within(None).await
    }

    /// The next reply; `wait`: how long each read may take (`None`: the connection's timeout).
    async fn read_reply_within(&mut self, wait: Option<Duration>) -> Result<Reply, ErrorCode> {
        loop {
            if let Some(r) = self.reader.next_reply()? {
                return Ok(r);
            }
            let mut buf = [0_u8; 8192];
            let n = match wait {
                Some(wait) => self.conn.recv_within(&mut buf, wait).await?.ok_or(ErrorCode::NetworkUnavailable)?,
                None => self.conn.recv(&mut buf).await?,
            };
            self.reader.push(buf.get(..n).unwrap_or_default());
        }
    }

    /// `AUTH XOAUTH2` or `AUTH PLAIN`.
    ///
    /// # Errors
    /// `smtp_auth_disabled_by_tenant` (M365 `5.7.139`), `auth_required { account }`,
    /// `server_temporarily_unavailable`, `capability_missing { auth_mechanism }`.
    pub async fn authenticate(&mut self, creds: &Credentials, account: AccountId) -> Result<(), ErrorCode> {
        let cmd = match creds {
            Credentials::OAuth { user, tokens } => {
                if !self.caps.supports_auth("XOAUTH2") {
                    return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AuthMechanism });
                }
                let token = tokens.access_token().await?;
                zeroize::Zeroizing::new(format!("AUTH XOAUTH2 {}\r\n", sasl::xoauth2(user, &token)?.as_str()))
            }
            Credentials::Password { user, password } => {
                if !self.caps.supports_auth("PLAIN") {
                    return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AuthMechanism });
                }
                zeroize::Zeroizing::new(format!("AUTH PLAIN {}\r\n", sasl::plain(user, password)?.as_str()))
            }
        };
        self.conn.send(cmd.as_bytes()).await?;
        let mut reply = self.read_reply().await?;
        if reply.code == 334 {
            // XOAUTH2 error challenge: acknowledge to receive the final status.
            self.conn.send(b"\r\n").await?;
            reply = self.read_reply().await?;
        }
        if reply.code == 235 {
            return Ok(());
        }
        Err(match classify_auth_failure(&reply) {
            AuthFailure::TenantDisabled => ErrorCode::SmtpAuthDisabledByTenant,
            AuthFailure::InvalidCredentials => ErrorCode::AuthRequired { account },
            AuthFailure::Temporary => ErrorCode::ServerTemporarilyUnavailable { protocol: P },
        })
    }

    /// Submits one message. A refusing reply is `BeforeCommit`; a transport failure after the
    /// body was handed over is `AfterTransmissionStarted` (outbox → `UncertainNeedsReview`).
    ///
    /// # Errors
    /// [`SubmitError`] with the phase the failure happened in.
    pub async fn submit(
        &mut self,
        from: &EmailAddress,
        recipients: &[EmailAddress],
        raw: &[u8],
        hold: Option<Hold>,
    ) -> Result<(), SubmitError> {
        let before = |code| SubmitError { code, phase: SubmitPhase::BeforeCommit };
        let (mut machine, first) = Submission::start(from, recipients, raw, &self.caps, hold).map_err(before)?;
        self.conn.send(&first).await.map_err(before)?;
        loop {
            let has_message = machine.phase_if_disconnected() == SubmitPhase::AfterTransmissionStarted;
            let reply = match self.read_reply_within(has_message.then_some(ACCEPT_TIMEOUT)).await {
                Ok(r) => r,
                Err(code) => return Err(SubmitError { code, phase: machine.phase_if_disconnected() }),
            };
            match machine.on_reply(&reply) {
                Step::Send(bytes) => {
                    if let Err(code) = self.conn.send(&bytes).await {
                        return Err(SubmitError { code, phase: machine.phase_if_disconnected() });
                    }
                }
                Step::Accepted => return Ok(()),
                Step::Rejected(e) => {
                    let _ = self.conn.send(b"RSET\r\n").await;
                    let _ = self.read_reply().await;
                    return Err(e);
                }
            }
        }
    }

    /// Ends the session politely (errors ignored: the message outcome is already known).
    pub async fn quit(mut self) {
        if self.conn.send(b"QUIT\r\n").await.is_ok() {
            let _ = self.read_reply().await;
        }
    }
}
