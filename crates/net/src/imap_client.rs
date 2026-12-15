//! An IMAP connection driving the sans-IO codec of `proto-imap-smtp`.

use std::sync::Arc;
use std::time::Duration;

use rustls::ClientConfig;
use vietmail_core_types::{AccountId, ErrorCode, Protocol, RequiredCapability};
use vietmail_ports::PushSignal;
use vietmail_proto_imap_smtp::imap::{
    Capabilities, Code, Encoded, Encoder, FrameReader, Response, SelectInfo, Status, Untagged,
};
use vietmail_proto_imap_smtp::sasl;

use crate::auth::Credentials;
use crate::stream::{Conn, Endpoint, Security};

const P: Protocol = Protocol::Imap;

/// What a completed command produced.
#[derive(Debug, Default)]
pub struct Outcome {
    pub untagged: Vec<Untagged>,
    pub code: Option<Code>,
}

/// A connected (and, after [`ImapClient::authenticate`], signed-in) IMAP session.
#[derive(Debug)]
pub struct ImapClient {
    conn: Conn,
    reader: FrameReader,
    enc: Encoder,
    caps: Capabilities,
    selected: Option<String>,
}

impl ImapClient {
    /// Connects, negotiating STARTTLS when the endpoint requires it. Never continues in clear
    /// text: a server without STARTTLS, or refusing it, yields `starttls_refused`.
    ///
    /// # Errors
    /// `network_unavailable`, `tls_handshake_failed`, `starttls_refused`, `protocol_violation`.
    pub async fn connect(endpoint: &Endpoint, tls: Arc<ClientConfig>, timeout: Duration) -> Result<Self, ErrorCode> {
        let conn = Conn::connect(endpoint, tls.clone(), timeout).await?;
        let mut me = Self {
            conn,
            reader: FrameReader::new(P),
            enc: Encoder::new(),
            caps: Capabilities::default(),
            selected: None,
        };
        match me.read_response().await? {
            Response::Untagged(Untagged::Status { status: Status::Ok | Status::Preauth, code, .. }) => {
                if let Some(Code::Capability(c)) = code {
                    me.caps = Capabilities::new(c);
                }
            }
            Response::Untagged(Untagged::Status { status: Status::Bye, .. }) => {
                return Err(ErrorCode::ServerTemporarilyUnavailable { protocol: P });
            }
            _ => return Err(ErrorCode::ProtocolViolation { protocol: P }),
        }
        if endpoint.security == Security::StartTls {
            me.starttls(tls, &endpoint.host).await?;
        }
        me.refresh_capabilities().await?;
        Ok(me)
    }

    async fn starttls(&mut self, tls: Arc<ClientConfig>, host: &str) -> Result<(), ErrorCode> {
        let cmd = self.enc.capability();
        let out = self.exchange(cmd, true).await?;
        let caps = capability_of(&out).unwrap_or_default();
        if !caps.has("STARTTLS") {
            return Err(ErrorCode::StarttlsRefused);
        }
        let cmd = self.enc.starttls();
        let tag = cmd.tag.clone();
        for chunk in &cmd.chunks {
            self.conn.send_before_tls(chunk).await?;
        }
        loop {
            match self.read_response().await? {
                Response::Tagged { tag: t, status: Status::Ok, .. } if t == tag => break,
                Response::Tagged { tag: t, .. } if t == tag => return Err(ErrorCode::StarttlsRefused),
                Response::Untagged(_) => {}
                _ => return Err(ErrorCode::StarttlsRefused),
            }
        }
        // Bytes queued before the handshake would be plaintext injected by an attacker.
        if self.reader.buffered() != 0 {
            return Err(ErrorCode::ProtocolViolation { protocol: P });
        }
        self.conn.upgrade(tls, host).await
    }

    async fn refresh_capabilities(&mut self) -> Result<(), ErrorCode> {
        let cmd = self.enc.capability();
        let out = self.exchange(cmd, false).await?;
        if let Some(caps) = capability_of(&out) {
            self.caps = caps;
        }
        self.enc.set_literal_plus(self.caps.literal_plus());
        Ok(())
    }

    #[must_use]
    pub const fn capabilities(&self) -> &Capabilities {
        &self.caps
    }

    /// `ENABLE QRESYNC` when offered, so expunges arrive as `VANISHED` (RFC 7162).
    ///
    /// # Errors
    /// Transport errors.
    pub async fn enable_qresync(&mut self) -> Result<bool, ErrorCode> {
        if !self.caps.has("QRESYNC") {
            return Ok(false);
        }
        let cmd = self.enc.enable(&["QRESYNC"]);
        let out = self.ok(cmd).await?;
        Ok(out.untagged.iter().any(|u| matches!(u, Untagged::Enabled(e) if e.iter().any(|x| x == "QRESYNC"))))
    }

    /// Signs in with `XOAUTH2`, `PLAIN` or `LOGIN`, whichever the credentials and server allow.
    ///
    /// # Errors
    /// `auth_required { account }` when refused, `capability_missing { auth_mechanism }` when no
    /// usable mechanism exists.
    pub async fn authenticate(&mut self, creds: &Credentials, account: AccountId) -> Result<(), ErrorCode> {
        let cmd = match creds {
            Credentials::OAuth { user, tokens } => {
                if !self.caps.auth_mechanism("XOAUTH2") {
                    return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AuthMechanism });
                }
                let token = tokens.access_token().await?;
                let ir = sasl::xoauth2(user, &token)?;
                self.enc.authenticate("XOAUTH2", &ir)
            }
            Credentials::Password { user, password } => {
                if self.caps.auth_mechanism("PLAIN") {
                    let ir = sasl::plain(user, password)?;
                    self.enc.authenticate("PLAIN", &ir)
                } else if !self.caps.has("LOGINDISABLED") {
                    self.enc.login(user, password)
                } else {
                    return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AuthMechanism });
                }
            }
        };
        match self.run(cmd).await {
            Ok((out, Status::Ok)) => {
                if let Some(Code::Capability(c)) = out.code {
                    self.caps = Capabilities::new(c);
                    self.enc.set_literal_plus(self.caps.literal_plus());
                } else {
                    self.refresh_capabilities().await?;
                }
                Ok(())
            }
            Ok((out, _)) if matches!(out.code, Some(Code::Unavailable)) => {
                Err(ErrorCode::ServerTemporarilyUnavailable { protocol: P })
            }
            Ok(_) => Err(ErrorCode::AuthRequired { account }),
            Err(e) => Err(e),
        }
    }

    /// Runs a command; `NO`/`BAD` become errors.
    ///
    /// # Errors
    /// `server_rejected` / `server_temporarily_unavailable` on refusal, transport errors.
    pub async fn ok(&mut self, cmd: Encoded) -> Result<Outcome, ErrorCode> {
        let (out, status) = self.run(cmd).await?;
        match status {
            Status::Ok => Ok(out),
            _ if matches!(out.code, Some(Code::Unavailable)) => Err(ErrorCode::ServerTemporarilyUnavailable { protocol: P }),
            _ => Err(ErrorCode::ServerRejected { protocol: P }),
        }
    }

    /// Runs a command, returning its completion status as is.
    ///
    /// # Errors
    /// Transport and protocol errors only.
    pub async fn run(&mut self, cmd: Encoded) -> Result<(Outcome, Status), ErrorCode> {
        let tag = cmd.tag.clone();
        let mut out = Outcome::default();
        let mut chunks = cmd.chunks.iter();
        if let Some(first) = chunks.next() {
            self.conn.send(first).await?;
        }
        let mut pending: Vec<_> = chunks.collect();
        pending.reverse();
        loop {
            match self.read_response().await? {
                Response::Continuation(_) => match pending.pop() {
                    Some(chunk) => self.conn.send(chunk).await?,
                    // A SASL challenge (XOAUTH2 error details): answer empty to get the NO.
                    None => self.conn.send(b"\r\n").await?,
                },
                Response::Untagged(Untagged::Status { status: Status::Bye, .. }) => {
                    return Err(ErrorCode::NetworkUnavailable);
                }
                Response::Untagged(u) => out.untagged.push(u),
                Response::Tagged { tag: t, status, code, .. } if t == tag => {
                    out.code = code;
                    return Ok((out, status));
                }
                Response::Tagged { .. } => return Err(ErrorCode::ProtocolViolation { protocol: P }),
            }
        }
    }

    /// Runs a pre-TLS (`before_tls`) or regular command, requiring `OK`.
    async fn exchange(&mut self, cmd: Encoded, before_tls: bool) -> Result<Outcome, ErrorCode> {
        if before_tls {
            let tag = cmd.tag.clone();
            for chunk in &cmd.chunks {
                self.conn.send_before_tls(chunk).await?;
            }
            let mut out = Outcome::default();
            loop {
                match self.read_response().await? {
                    Response::Untagged(u) => out.untagged.push(u),
                    Response::Tagged { tag: t, status: Status::Ok, code, .. } if t == tag => {
                        out.code = code;
                        return Ok(out);
                    }
                    _ => return Err(ErrorCode::ProtocolViolation { protocol: P }),
                }
            }
        }
        self.ok(cmd).await
    }

    async fn read_response(&mut self) -> Result<Response, ErrorCode> {
        loop {
            if let Some(frame) = self.reader.next_frame()? {
                return Response::parse(&frame);
            }
            let mut buf = [0_u8; 16 * 1024];
            let n = self.conn.recv(&mut buf).await?;
            self.reader.push(buf.get(..n).unwrap_or_default());
        }
    }

    /// `SELECT`s `mailbox` (with CONDSTORE when available) unless already selected.
    ///
    /// # Errors
    /// `not_found { mailbox }` when the server says it does not exist; transport errors.
    pub async fn select(&mut self, mailbox: &str) -> Result<SelectInfo, ErrorCode> {
        let cmd = self.enc.select(mailbox, self.caps.condstore(), None);
        let (out, status) = self.run(cmd).await?;
        if status != Status::Ok {
            self.selected = None;
            return Err(ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Mailbox });
        }
        self.selected = Some(mailbox.to_owned());
        Ok(SelectInfo::from_responses(&out.untagged, out.code.as_ref()))
    }

    /// The command encoder (tags and literal mode follow this session).
    pub const fn encoder(&mut self) -> &mut Encoder {
        &mut self.enc
    }

    /// `IDLE` on the selected mailbox until the server reports a change or `timeout` passes.
    ///
    /// # Errors
    /// `capability_missing { push }` without IDLE; transport errors.
    pub async fn idle(&mut self, timeout: Duration) -> Result<PushSignal, ErrorCode> {
        let (_tx, mut stop) = tokio::sync::oneshot::channel();
        self.idle_until(timeout, &mut stop).await
    }

    pub(crate) async fn idle_until(
        &mut self,
        timeout: Duration,
        stop: &mut tokio::sync::oneshot::Receiver<()>,
    ) -> Result<PushSignal, ErrorCode> {
        if !self.caps.has("IDLE") {
            return Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::Push });
        }
        let cmd = self.enc.idle();
        let tag = cmd.tag.clone();
        for chunk in &cmd.chunks {
            self.conn.send(chunk).await?;
        }
        // The server may send queued changes even before the continuation or after DONE.
        let mut signal = PushSignal::Idle;
        loop {
            match self.read_response().await? {
                Response::Continuation(_) => break,
                Response::Untagged(u) if mailbox_changed(&u) => signal = PushSignal::Changed,
                Response::Untagged(_) => {}
                _ => return Err(ErrorCode::ServerRejected { protocol: P }),
            }
        }
        let deadline = tokio::time::Instant::now() + timeout;
        'wait: while signal == PushSignal::Idle {
            while let Some(frame) = self.reader.next_frame()? {
                match Response::parse(&frame)? {
                    Response::Untagged(u) if mailbox_changed(&u) => {
                        signal = PushSignal::Changed;
                        break 'wait;
                    }
                    Response::Untagged(_) => {}
                    // The server already ended IDLE. Sending DONE now would be a new command.
                    Response::Tagged { tag: t, status, .. } if t == tag => return idle_result(status, signal),
                    _ => return Err(ErrorCode::ProtocolViolation { protocol: P }),
                }
            }
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            if left.is_zero() {
                break;
            }
            let mut buf = [0_u8; 4096];
            let received = tokio::select! {
                _ = &mut *stop => break,
                result = self.conn.recv_within(&mut buf, left) => result?,
            };
            match received {
                Some(n) => self.reader.push(buf.get(..n).unwrap_or_default()),
                None => break,
            }
        }
        self.conn.send(Encoder::idle_done()).await?;
        loop {
            match self.read_response().await? {
                Response::Tagged { tag: t, status, .. } if t == tag => return idle_result(status, signal),
                Response::Untagged(u) if mailbox_changed(&u) => signal = PushSignal::Changed,
                Response::Untagged(_) => {}
                _ => return Err(ErrorCode::ProtocolViolation { protocol: P }),
            }
        }
    }
}

fn idle_result(status: Status, signal: PushSignal) -> Result<PushSignal, ErrorCode> {
    if status == Status::Ok { Ok(signal) } else { Err(ErrorCode::ServerRejected { protocol: P }) }
}

fn mailbox_changed(update: &Untagged) -> bool {
    matches!(update, Untagged::Exists(_) | Untagged::Expunge(_) | Untagged::Fetch(_) | Untagged::Vanished { .. })
}

fn capability_of(out: &Outcome) -> Option<Capabilities> {
    out.untagged
        .iter()
        .find_map(|u| if let Untagged::Capability(c) = u { Some(Capabilities::new(c.clone())) } else { None })
        .or_else(|| if let Some(Code::Capability(c)) = &out.code { Some(Capabilities::new(c.clone())) } else { None })
}
