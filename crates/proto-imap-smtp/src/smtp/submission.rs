//! The submission conversation after authentication: `MAIL FROM` → `RCPT TO`… → `DATA` → body.
//!
//! The machine tracks the at-most-once boundary the outbox needs (compose-automation spec): a
//! reply refusing the message means it was *not* accepted (`BeforeCommit`, safe to retry or
//! report), whereas losing the connection once the body and its terminating dot were handed to
//! the transport leaves the outcome unknown (`AfterTransmissionStarted` →
//! `UncertainNeedsReview`, never resent automatically).

use vietmail_core_types::{EmailAddress, ErrorCode, InputField, Protocol, RequiredCapability, UtcTimestamp};
use vietmail_ports::{SubmitError, SubmitPhase};

use super::reply::Reply;

/// What `EHLO` advertised.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EhloCaps {
    pub starttls: bool,
    pub auth: Vec<String>,
    pub size: Option<u64>,
    pub smtputf8: bool,
    pub future_release: Option<FutureRelease>,
}

/// RFC 4865 limits: `FUTURERELEASE <max-interval> <max-datetime>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FutureRelease {
    pub max_interval_secs: u64,
    pub max_datetime: Option<UtcTimestamp>,
}

impl EhloCaps {
    /// Reads the keywords of an `EHLO` reply (the first line is the greeting).
    #[must_use]
    pub fn from_reply(reply: &Reply) -> Self {
        let mut caps = Self::default();
        for line in reply.lines.iter().skip(1) {
            let mut words = line.split_ascii_whitespace();
            let Some(keyword) = words.next() else { continue };
            match keyword.to_ascii_uppercase().as_str() {
                "STARTTLS" => caps.starttls = true,
                "AUTH" => caps.auth = words.map(str::to_ascii_uppercase).collect(),
                "SIZE" => caps.size = words.next().and_then(|s| s.parse().ok()),
                "SMTPUTF8" => caps.smtputf8 = true,
                "FUTURERELEASE" => {
                    caps.future_release = words.next().and_then(|s| s.parse().ok()).map(|max_interval_secs| {
                        FutureRelease { max_interval_secs, max_datetime: words.next().and_then(UtcTimestamp::parse_rfc3339) }
                    });
                }
                _ => {}
            }
        }
        caps
    }

    #[must_use]
    pub fn supports_auth(&self, mechanism: &str) -> bool {
        self.auth.iter().any(|m| m.eq_ignore_ascii_case(mechanism))
    }
}

/// `EHLO <domain>` (the domain is a fixed literal-free token chosen by the client).
#[must_use]
pub fn ehlo(client_name: &str) -> Vec<u8> {
    let safe: String = client_name.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':')).collect();
    format!("EHLO {}\r\n", if safe.is_empty() { "localhost" } else { &safe }).into_bytes()
}

/// How long the server should hold the message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    Until(UtcTimestamp),
}

/// Plans server-held delivery for `send_at`.
///
/// `Ok(None)`: due now, send immediately.
///
/// # Errors
/// `capability_missing { delayed_send }` when the server lacks FUTURERELEASE or the delay
/// exceeds its limits: the outbox then schedules locally (`scheduled_locally = true`).
pub fn plan_hold(now: UtcTimestamp, send_at: Option<UtcTimestamp>, caps: &EhloCaps) -> Result<Option<Hold>, ErrorCode> {
    let Some(at) = send_at.filter(|at| *at > now) else { return Ok(None) };
    let missing = ErrorCode::CapabilityMissing { capability: RequiredCapability::DelayedSend };
    let fr = caps.future_release.ok_or(missing.clone())?;
    let delay_secs = u64::try_from(at.as_unix_seconds() - now.as_unix_seconds()).unwrap_or(u64::MAX);
    if delay_secs > fr.max_interval_secs || fr.max_datetime.is_some_and(|max| at > max) {
        return Err(missing);
    }
    Ok(Some(Hold::Until(at)))
}

/// The SMTP envelope path of an address.
fn path(addr: &EmailAddress, smtputf8: bool) -> Result<String, ErrorCode> {
    let a = addr.addr.trim();
    let valid = !a.is_empty()
        && a.len() <= 320
        && a.contains('@')
        && a.chars().all(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '<' | '>'))
        && (smtputf8 || a.is_ascii());
    if valid { Ok(format!("<{a}>")) } else { Err(ErrorCode::InvalidInput { field: InputField::Address }) }
}

/// Normalises line ends to CRLF, dot-stuffs (RFC 5321 §4.5.2) and terminates with `.CRLF`.
#[must_use]
pub fn dot_stuff(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() + raw.len() / 64 + 5);
    let body = raw.strip_suffix(b"\n").unwrap_or(raw);
    let body = body.strip_suffix(b"\r").unwrap_or(body);
    if !body.is_empty() {
        for line in body.split(|&b| b == b'\n') {
            let line = line.strip_suffix(b"\r").unwrap_or(line);
            if line.first() == Some(&b'.') {
                out.push(b'.');
            }
            out.extend_from_slice(line);
            out.extend_from_slice(b"\r\n");
        }
    }
    out.extend_from_slice(b".\r\n");
    out
}

/// Why authentication failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthFailure {
    /// Microsoft 365 tenant disabled SMTP AUTH (`5.7.139`).
    TenantDisabled,
    /// Wrong, expired or revoked credentials.
    InvalidCredentials,
    /// Temporary server-side failure (4xx).
    Temporary,
}

/// Classifies a failed `AUTH` reply.
#[must_use]
pub fn classify_auth_failure(reply: &Reply) -> AuthFailure {
    let text = reply.text();
    let tenant = reply.enhanced.is_some_and(|e| e.class == 5 && e.subject == 7 && e.detail == 139)
        || text.contains("5.7.139")
        || text.to_ascii_lowercase().contains("smtpclientauthentication is disabled");
    if tenant {
        AuthFailure::TenantDisabled
    } else if reply.is_transient() {
        AuthFailure::Temporary
    } else {
        AuthFailure::InvalidCredentials
    }
}

/// The error code of a refusing reply.
#[must_use]
pub const fn reply_error(reply: &Reply) -> ErrorCode {
    if reply.is_transient() {
        ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Smtp }
    } else {
        ErrorCode::ServerRejected { protocol: Protocol::Smtp }
    }
}

/// What to do next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Write these bytes, then read the next reply.
    Send(Vec<u8>),
    /// The server accepted the message (`250` after the final dot).
    Accepted,
    /// The server refused it; nothing was accepted.
    Rejected(SubmitError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    MailFrom,
    Rcpt(usize),
    Data,
    Body,
    Finished,
}

/// One message submission.
#[derive(Debug)]
pub struct Submission {
    rcpts: Vec<String>,
    data: Vec<u8>,
    state: State,
}

impl Submission {
    /// Starts a submission; returns it with the `MAIL FROM` command to send first.
    ///
    /// # Errors
    /// `invalid_input { address }` for an unusable address, `limit_exceeded { message_size }`
    /// when the server's `SIZE` limit is exceeded.
    pub fn start(
        from: &EmailAddress,
        recipients: &[EmailAddress],
        raw: &[u8],
        caps: &EhloCaps,
        hold: Option<Hold>,
    ) -> Result<(Self, Vec<u8>), ErrorCode> {
        let utf8 = !from.addr.is_ascii() || recipients.iter().any(|r| !r.addr.is_ascii());
        if utf8 && !caps.smtputf8 {
            return Err(ErrorCode::InvalidInput { field: InputField::Address });
        }
        if recipients.is_empty() {
            return Err(ErrorCode::InvalidInput { field: InputField::Address });
        }
        if caps.size.is_some_and(|max| max > 0 && raw.len() as u64 > max) {
            return Err(ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::MessageSize });
        }
        let rcpts = recipients
            .iter()
            .map(|r| path(r, caps.smtputf8).map(|p| format!("RCPT TO:{p}\r\n").into_bytes()))
            .collect::<Result<Vec<_>, _>>()?;
        let mut mail = format!("MAIL FROM:{}", path(from, caps.smtputf8)?);
        if caps.size.is_some() {
            mail.push_str(&format!(" SIZE={}", raw.len()));
        }
        if utf8 {
            mail.push_str(" SMTPUTF8");
        }
        if let Some(Hold::Until(at)) = hold {
            mail.push_str(&format!(" HOLDUNTIL={}", at.to_rfc3339()));
        }
        mail.push_str("\r\n");
        let me = Self {
            rcpts: rcpts.into_iter().map(|r| String::from_utf8_lossy(&r).into_owned()).collect(),
            data: dot_stuff(raw),
            state: State::MailFrom,
        };
        Ok((me, mail.into_bytes()))
    }

    /// Feeds the reply to the last command sent.
    pub fn on_reply(&mut self, reply: &Reply) -> Step {
        let refuse = |me: &mut Self| {
            me.state = State::Finished;
            Step::Rejected(SubmitError { code: reply_error(reply), phase: SubmitPhase::BeforeCommit })
        };
        match self.state {
            State::MailFrom | State::Rcpt(_) if reply.code != 250 && reply.code != 251 => refuse(self),
            State::MailFrom => self.next_rcpt(0),
            State::Rcpt(i) => self.next_rcpt(i + 1),
            State::Data if reply.code != 354 => refuse(self),
            State::Data => {
                self.state = State::Body;
                Step::Send(std::mem::take(&mut self.data))
            }
            // A reply to the final dot is definitive either way: refused means not accepted.
            State::Body if reply.code == 250 => {
                self.state = State::Finished;
                Step::Accepted
            }
            State::Body => refuse(self),
            State::Finished => Step::Rejected(SubmitError {
                code: ErrorCode::ProtocolViolation { protocol: Protocol::Smtp },
                phase: SubmitPhase::BeforeCommit,
            }),
        }
    }

    fn next_rcpt(&mut self, i: usize) -> Step {
        if let Some(cmd) = self.rcpts.get(i) {
            self.state = State::Rcpt(i);
            Step::Send(cmd.clone().into_bytes())
        } else {
            self.state = State::Data;
            Step::Send(b"DATA\r\n".to_vec())
        }
    }

    /// The phase to report if the connection is lost now.
    #[must_use]
    pub const fn phase_if_disconnected(&self) -> SubmitPhase {
        match self.state {
            State::Body => SubmitPhase::AfterTransmissionStarted,
            _ => SubmitPhase::BeforeCommit,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::smtp::ReplyReader;

    fn reply(s: &str) -> Reply {
        let mut r = ReplyReader::new();
        r.push(s.as_bytes());
        r.next_reply().unwrap().unwrap()
    }

    fn caps() -> EhloCaps {
        EhloCaps::from_reply(&reply(
            "250-mx.example\r\n250-AUTH PLAIN XOAUTH2\r\n250-SIZE 1000\r\n250-STARTTLS\r\n250 FUTURERELEASE 86400 2027-01-01T00:00:00Z\r\n",
        ))
    }

    #[test]
    fn ehlo_capabilities() {
        let c = caps();
        assert!(c.starttls && c.supports_auth("xoauth2") && !c.smtputf8);
        assert_eq!(c.size, Some(1000));
        assert_eq!(
            c.future_release,
            Some(FutureRelease { max_interval_secs: 86_400, max_datetime: UtcTimestamp::parse_rfc3339("2027-01-01T00:00:00Z") })
        );
        assert_eq!(ehlo("vietmail\r\nRSET"), b"EHLO vietmailRSET\r\n");
    }

    /// multi-account › Tenant Microsoft 365 tắt SMTP AUTH (protocol part).
    #[test]
    fn tenant_with_smtp_auth_disabled_is_recognised() {
        let r = reply("535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Tenant.\r\n");
        assert_eq!(classify_auth_failure(&r), AuthFailure::TenantDisabled);
        assert_eq!(classify_auth_failure(&reply("535 5.7.8 Bad credentials\r\n")), AuthFailure::InvalidCredentials);
        assert_eq!(classify_auth_failure(&reply("454 4.7.0 Try later\r\n")), AuthFailure::Temporary);
    }

    /// compose-automation › Hẹn giờ gửi trên server (SMTP FUTURERELEASE part).
    #[test]
    fn future_release_holds_within_limits_and_refuses_beyond() {
        let now = UtcTimestamp::parse_rfc3339("2026-12-08T10:00:00Z").unwrap();
        let tomorrow_8 = UtcTimestamp::parse_rfc3339("2026-12-09T01:00:00Z").unwrap(); // 08:00 +07
        assert_eq!(plan_hold(now, Some(tomorrow_8), &caps()), Ok(Some(Hold::Until(tomorrow_8))));
        assert_eq!(plan_hold(now, Some(now), &caps()), Ok(None));
        let too_far = now.saturating_add_millis(2 * 86_400_000);
        let missing = Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::DelayedSend });
        assert_eq!(plan_hold(now, Some(too_far), &caps()), missing);
        assert_eq!(plan_hold(now, Some(tomorrow_8), &EhloCaps::default()), missing);

        let (_, mail) = Submission::start(
            &EmailAddress::new("me@x.example"),
            &[EmailAddress::new("you@y.example")],
            b"hi",
            &caps(),
            Some(Hold::Until(tomorrow_8)),
        )
        .unwrap();
        assert_eq!(mail, b"MAIL FROM:<me@x.example> SIZE=2 HOLDUNTIL=2026-12-09T01:00:00Z\r\n");
    }

    #[test]
    fn full_conversation_and_commit_boundary() {
        let (mut s, mail) = Submission::start(
            &EmailAddress::new("me@x.example"),
            &[EmailAddress::new("a@y.example"), EmailAddress::new("b@y.example")],
            b"Subject: t\n\n.hidden\nend",
            &caps(),
            None,
        )
        .unwrap();
        assert_eq!(mail, b"MAIL FROM:<me@x.example> SIZE=23\r\n");
        assert_eq!(s.on_reply(&reply("250 ok\r\n")), Step::Send(b"RCPT TO:<a@y.example>\r\n".to_vec()));
        assert_eq!(s.on_reply(&reply("250 ok\r\n")), Step::Send(b"RCPT TO:<b@y.example>\r\n".to_vec()));
        assert_eq!(s.on_reply(&reply("250 ok\r\n")), Step::Send(b"DATA\r\n".to_vec()));
        assert_eq!(s.phase_if_disconnected(), SubmitPhase::BeforeCommit);
        let Step::Send(body) = s.on_reply(&reply("354 go\r\n")) else { panic!() };
        assert_eq!(body, b"Subject: t\r\n\r\n..hidden\r\nend\r\n.\r\n");
        // Body handed to the transport: a lost connection is now an unknown outcome.
        assert_eq!(s.phase_if_disconnected(), SubmitPhase::AfterTransmissionStarted);
        assert_eq!(s.on_reply(&reply("250 2.0.0 queued\r\n")), Step::Accepted);
    }

    #[test]
    fn refusals_are_before_commit_and_classified() {
        let (mut s, _) =
            Submission::start(&EmailAddress::new("me@x.example"), &[EmailAddress::new("a@y.example")], b"x", &caps(), None)
                .unwrap();
        assert_eq!(
            s.on_reply(&reply("451 4.3.0 busy\r\n")),
            Step::Rejected(SubmitError {
                code: ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Smtp },
                phase: SubmitPhase::BeforeCommit
            })
        );
        let bad = Submission::start(&EmailAddress::new("me@x.example"), &[EmailAddress::new("a b@y")], b"x", &caps(), None);
        assert!(bad.is_err());
        let big = Submission::start(&EmailAddress::new("me@x.example"), &[EmailAddress::new("a@y.example")], &[b'x'; 2000], &caps(), None);
        assert!(big.is_err());
        let utf8 = Submission::start(&EmailAddress::new("tên@x.example"), &[EmailAddress::new("a@y.example")], b"x", &caps(), None);
        assert_eq!(utf8.err(), Some(ErrorCode::InvalidInput { field: InputField::Address }));
    }

    #[test]
    fn dot_stuffing_normalises_line_ends() {
        assert_eq!(dot_stuff(b""), b".\r\n");
        assert_eq!(dot_stuff(b"a\r\n"), b"a\r\n.\r\n");
        assert_eq!(dot_stuff(b".\n..x\r\ny"), b"..\r\n...x\r\ny\r\n.\r\n");
    }
}
