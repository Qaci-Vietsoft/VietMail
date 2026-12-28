//! Encrypted transport, STARTTLS, SMTP submission and IMAP sync against in-process servers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use support::{Pki, Transcript, listen, read_line, rule, serve_imap, write};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use vietmail_core_types::{
    AccountId, EmailAddress, ErrorCode, MailboxId, ProviderKind, ServerMailboxRef, ServerMessageRef, TlsFailureKind,
};
use vietmail_net::auth::{Credentials, TokenSource};
use vietmail_net::http::{Auth, HttpClient};
use vietmail_net::imap_backend::{ImapConfig, ImapSmtpBackend, MailboxDirectory};
use vietmail_net::imap_client::ImapClient;
use vietmail_net::smtp_client::SmtpClient;
use vietmail_net::stream::{Endpoint, Security};
use vietmail_net::tls::client_config;
use vietmail_ports::{
    ChangesOutcome, ChangesRequest, Clock, MailBackend, PushSignal, SubmitPhase, SubmitRequest, SyncCursor, SyncScope, SystemClock,
};
use zeroize::Zeroizing;

const T: Duration = Duration::from_secs(10);
const PASSWORD: &str = "s3cret-pass";

fn password() -> Credentials {
    Credentials::Password { user: "me@company.example".into(), password: Zeroizing::new(PASSWORD.into()) }
}

fn ep(port: u16, security: Security) -> Endpoint {
    Endpoint { host: "localhost".into(), port, security }
}

/// email-messaging › Máy chủ không hỗ trợ hoặc lỗi bắt tay TLS (invalid certificate).
#[tokio::test]
async fn invalid_certificate_aborts_with_a_structured_tls_error() {
    let server_pki = Pki::new();
    let other = Pki::new();
    let (listener, port) = listen().await;
    let acceptor = server_pki.acceptor(&[]);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let _ = acceptor.accept(tcp).await;
        }
    });
    let tls = client_config(&other.trust(), &[]).unwrap();
    let err = ImapClient::connect(&ep(port, Security::ImplicitTls), tls.clone(), T).await.unwrap_err();
    assert_eq!(err, ErrorCode::TlsHandshakeFailed { kind: TlsFailureKind::InvalidCertificate });
    let err = SmtpClient::connect(&ep(port, Security::ImplicitTls), tls, T).await.unwrap_err();
    assert_eq!(err, ErrorCode::TlsHandshakeFailed { kind: TlsFailureKind::InvalidCertificate });

    // JMAP/OAuth over HTTPS report the same structured error.
    let http = HttpClient::new(&other.trust(), T).unwrap();
    let err = http.get(&format!("https://localhost:{port}/.well-known/jmap"), &Auth::None, 1024).await.unwrap_err();
    assert_eq!(err, ErrorCode::TlsHandshakeFailed { kind: TlsFailureKind::InvalidCertificate });
}

#[tokio::test]
async fn http_refuses_plain_http_urls() {
    let http = HttpClient::new(&Pki::new().trust(), T).unwrap();
    assert!(http.get("http://localhost:1/", &Auth::None, 1024).await.is_err());
}

/// email-messaging › Máy chủ không hỗ trợ hoặc lỗi bắt tay TLS (STARTTLS refused): IMAP.
#[tokio::test]
async fn imap_without_starttls_is_refused_before_any_credential() {
    for capability in ["* CAPABILITY IMAP4rev1 AUTH=PLAIN\r\n", "* CAPABILITY IMAP4rev1 STARTTLS AUTH=PLAIN\r\n"] {
        let (listener, port) = listen().await;
        let transcript = Transcript::default();
        let t = transcript.clone();
        let server = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await.unwrap();
            write(&mut tcp, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n").await;
            // Advertises STARTTLS in the second round but then refuses it.
            serve_imap(&mut tcp, &[rule("CAPABILITY", capability, "OK done"), rule("STARTTLS", "", "NO not today")], &t).await;
        });
        let tls = client_config(&Pki::new().trust(), &[]).unwrap();
        let err = ImapClient::connect(&ep(port, Security::StartTls), tls, T).await.unwrap_err();
        assert_eq!(err, ErrorCode::StarttlsRefused);
        server.abort();
        let seen = transcript.text();
        assert!(!seen.contains(PASSWORD) && !seen.contains("AUTHENTICATE") && !seen.contains("LOGIN"), "{seen}");
    }
}

/// email-messaging › Máy chủ không hỗ trợ hoặc lỗi bắt tay TLS (STARTTLS refused): SMTP.
#[tokio::test]
async fn smtp_without_starttls_is_refused_before_any_credential() {
    let (listener, port) = listen().await;
    let transcript = Transcript::default();
    let t = transcript.clone();
    tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        write(&mut tcp, "220 mail.company.example ESMTP\r\n").await;
        while let Some(line) = read_line(&mut tcp, &t).await {
            if line.starts_with("EHLO") {
                write(&mut tcp, "250-mail.company.example\r\n250 AUTH PLAIN LOGIN\r\n").await;
            }
        }
    });
    let tls = client_config(&Pki::new().trust(), &[]).unwrap();
    let err = SmtpClient::connect(&ep(port, Security::StartTls), tls, T).await.unwrap_err();
    assert_eq!(err, ErrorCode::StarttlsRefused);
    let seen = transcript.text();
    assert!(!seen.contains("AUTH") && !seen.contains("MAIL FROM"), "{seen}");
}

/// Serves SMTP commands on an established stream until `QUIT`.
async fn serve_smtp<S: AsyncRead + AsyncWrite + Unpin>(s: &mut S, ehlo: &str, auth_reply: &str, t: &Transcript) -> Option<()> {
    loop {
        let line = read_line(s, t).await?;
        let upper = line.to_ascii_uppercase();
        let reply = if upper.starts_with("EHLO") {
            ehlo.to_owned()
        } else if upper.starts_with("AUTH") {
            auth_reply.to_owned()
        } else if upper.starts_with("MAIL FROM") || upper.starts_with("RCPT TO") || upper.starts_with("RSET") {
            "250 OK\r\n".to_owned()
        } else if upper == "DATA" {
            write(s, "354 go ahead\r\n").await;
            while read_line(s, t).await? != "." {}
            "250 2.0.0 queued as 42\r\n".to_owned()
        } else if upper == "QUIT" {
            write(s, "221 bye\r\n").await;
            return Some(());
        } else if upper == "STARTTLS" {
            write(s, "220 ready\r\n").await;
            return Some(());
        } else {
            "500 what\r\n".to_owned()
        };
        write(s, &reply).await;
    }
}

/// STARTTLS done right: credentials and the message travel only after the upgrade.
#[tokio::test]
async fn smtp_starttls_upgrades_before_auth_and_submission() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let plain = Transcript::default();
    let secure = Transcript::default();
    let (p, s) = (plain.clone(), secure.clone());
    let server = tokio::spawn(async move {
        let (mut tcp, _) = listener.accept().await.unwrap();
        write(&mut tcp, "220 mail.company.example ESMTP\r\n").await;
        serve_smtp(&mut tcp, "250-mail.company.example\r\n250 STARTTLS\r\n", "530 no\r\n", &p).await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        serve_smtp(&mut tls, "250-mail.company.example\r\n250-AUTH PLAIN\r\n250 SIZE 1000000\r\n", "235 2.7.0 ok\r\n", &s).await;
    });
    let tls = client_config(&pki.trust(), &[]).unwrap();
    let mut smtp = SmtpClient::connect(&ep(port, Security::StartTls), tls, T).await.unwrap();
    smtp.authenticate(&password(), AccountId::new()).await.unwrap();
    let from = EmailAddress { name: None, addr: "me@company.example".into() };
    let to = [EmailAddress { name: None, addr: "you@company.example".into() }];
    smtp.submit(&from, &to, b"Subject: hi\r\n\r\n.leading dot\r\n", None).await.unwrap();
    smtp.quit().await;
    server.await.unwrap();
    let (plain, secure) = (plain.text(), secure.text());
    assert!(!plain.contains("AUTH") && !plain.contains("MAIL FROM") && !plain.contains("Subject"), "{plain}");
    assert!(secure.contains("AUTH PLAIN") && secure.contains("..leading dot"), "{secure}");
}

/// A large message on a slow line: sending takes longer than the timeout, but data keeps moving.
#[tokio::test]
async fn a_large_message_outlasts_the_timeout_on_a_slow_line() {
    // Windows needs about two seconds to give up on `localhost` over IPv6.
    const TIMEOUT: Duration = Duration::from_secs(4);
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    // A small receive buffer, or the system would take the whole message at once.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.set_recv_buffer_size(32 * 1024).unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let listener = socket.listen(1).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "220 mail.company.example ESMTP\r\n").await;
        while read_line(&mut tls, &t).await.unwrap() != "DATA" {
            write(&mut tls, "250 OK\r\n").await;
        }
        write(&mut tls, "354 go ahead\r\n").await;
        let started = std::time::Instant::now();
        let (mut body, mut buf) = (Vec::new(), vec![0_u8; 16 * 1024]);
        while !body.ends_with(b"\r\n.\r\n") {
            let n = tls.read(&mut buf).await.unwrap();
            assert!(n > 0, "the client gave up after {} bytes", body.len());
            body.extend_from_slice(&buf[..n]);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        write(&mut tls, "250 2.0.0 queued\r\n").await;
        (body.len(), started.elapsed())
    });
    let tls = client_config(&pki.trust(), &[]).unwrap();
    let mut smtp = SmtpClient::connect(&ep(port, Security::ImplicitTls), tls, TIMEOUT).await.unwrap();
    let from = EmailAddress::new("me@company.example");
    let to = [EmailAddress::new("you@company.example")];
    let message = ["Subject: big\r\n\r\n".to_owned(), format!("{}\r\n", "A".repeat(76)).repeat(60_000)].concat();
    smtp.submit(&from, &to, message.as_bytes(), None).await.unwrap();
    let (received, took) = server.await.unwrap();
    assert!(received >= message.len());
    assert!(took > TIMEOUT, "the line was not slow enough to tell: {took:?}");
}

struct StaticToken;

#[async_trait]
impl TokenSource for StaticToken {
    async fn access_token(&self) -> Result<Zeroizing<String>, ErrorCode> {
        Ok(Zeroizing::new("ya29.token".into()))
    }
}

/// multi-account › Tenant Microsoft 365 tắt SMTP AUTH (`5.7.139` → `SmtpAuthDisabledByTenant`).
#[tokio::test]
async fn m365_tenant_with_smtp_auth_disabled_yields_a_structured_error() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let t = Transcript::default();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        write(&mut tls, "220 outlook.office365.com\r\n").await;
        let reply = "535 5.7.139 Authentication unsuccessful, SmtpClientAuthentication is disabled for the Tenant.\r\n";
        serve_smtp(&mut tls, "250-outlook.office365.com\r\n250 AUTH LOGIN XOAUTH2\r\n", reply, &t).await;
    });
    let tls = client_config(&pki.trust(), &[]).unwrap();
    let mut smtp = SmtpClient::connect(&ep(port, Security::ImplicitTls), tls, T).await.unwrap();
    let creds = Credentials::OAuth { user: "me@contoso.example".into(), tokens: Arc::new(StaticToken) };
    assert_eq!(smtp.authenticate(&creds, AccountId::new()).await, Err(ErrorCode::SmtpAuthDisabledByTenant));
}

/// A rejected submission happened before commit: the outbox may retry it safely.
#[tokio::test]
async fn rejected_recipient_is_a_before_commit_failure() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "220 hi\r\n").await;
        while let Some(line) = read_line(&mut tls, &t).await {
            let reply = match line.split(' ').next().unwrap_or_default() {
                "EHLO" => "250-hi\r\n250 AUTH PLAIN\r\n",
                "RCPT" => "550 5.1.1 no such user\r\n",
                _ => "250 OK\r\n",
            };
            write(&mut tls, reply).await;
        }
    });
    let tls = client_config(&pki.trust(), &[]).unwrap();
    let mut smtp = SmtpClient::connect(&ep(port, Security::ImplicitTls), tls, T).await.unwrap();
    let from = EmailAddress { name: None, addr: "me@company.example".into() };
    let to = [EmailAddress { name: None, addr: "ghost@company.example".into() }];
    let err = smtp.submit(&from, &to, b"Subject: x\r\n\r\nbody\r\n", None).await.unwrap_err();
    assert_eq!(err.phase, SubmitPhase::BeforeCommit);
}

#[tokio::test]
async fn idle_catches_changes_at_both_handshakes_and_reconnects_after_cancellation() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let waiting = Arc::new(tokio::sync::Notify::new());
    let ready = waiting.clone();
    let server = tokio::spawn(async move {
        for connection in 0..2 {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            let t = Transcript::default();
            write(&mut tls, "* OK ready\r\n").await;
            let mut round = 0;
            while let Some(line) = read_line(&mut tls, &t).await {
                let (tag, cmd) = line.split_once(' ').unwrap();
                if cmd == "IDLE" {
                    round += 1;
                    if round == 1 {
                        write(&mut tls, "* 2 EXISTS\r\n").await;
                    }
                    write(&mut tls, "+ idling\r\n").await;
                    if round == 3 {
                        write(&mut tls, &format!("{tag} OK idle ended\r\n")).await;
                        continue;
                    }
                    if round == 4 {
                        assert_eq!(read_line(&mut tls, &t).await.as_deref(), Some("DONE"));
                        ready.notify_one();
                        assert!(read_line(&mut tls, &t).await.is_none());
                        break;
                    }
                    assert_eq!(read_line(&mut tls, &t).await.as_deref(), Some("DONE"));
                    if round == 2 {
                        write(&mut tls, "* 1 FETCH (FLAGS (\\Seen))\r\n").await;
                    }
                } else if cmd == "CAPABILITY" {
                    write(&mut tls, "* CAPABILITY IMAP4rev1 AUTH=PLAIN SASL-IR IDLE\r\n").await;
                } else if cmd.starts_with("SELECT") {
                    write(&mut tls, "* 1 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n").await;
                } else {
                    assert!(cmd.starts_with("AUTHENTICATE PLAIN"));
                }
                write(&mut tls, &format!("{tag} OK done\r\n")).await;
                if connection == 1 && cmd.starts_with("SELECT") {
                    return;
                }
            }
        }
    });
    let b = backend(&pki, port, MailboxId::default());
    // A new SELECT requires a catch-up pass for changes since the previous sync.
    for _ in 0..3 {
        assert_eq!(b.wait_for_change(Duration::ZERO).await.unwrap(), PushSignal::Changed);
    }
    // Server-initiated completion leaves the connection ready for another IDLE without DONE.
    assert_eq!(b.wait_for_change(T).await.unwrap(), PushSignal::Idle);
    tokio::select! {
        result = b.wait_for_change(Duration::ZERO) => panic!("unexpected IDLE result {result:?}"),
        () = waiting.notified() => {}
    }
    assert_eq!(b.wait_for_change(Duration::ZERO).await.unwrap(), PushSignal::Changed);
    tokio::time::timeout(T, server).await.unwrap().unwrap();
}

struct OneInbox(MailboxId);

impl MailboxDirectory for OneInbox {
    fn name_of(&self, id: MailboxId) -> Option<String> {
        (id == self.0).then(|| "INBOX".to_owned())
    }
    fn id_of(&self, name: &str) -> Option<MailboxId> {
        name.eq_ignore_ascii_case("INBOX").then_some(self.0)
    }
}

/// An implicit-TLS IMAP stand-in answering one session with `select` and `extra` rules.
async fn imap_server(pki: &Pki, select: &str, extra: Vec<support::ImapRule>) -> u16 {
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let mut rules = vec![
        rule("CAPABILITY", "* CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS\r\n", "OK done"),
        rule("AUTHENTICATE PLAIN", "", "OK signed in"),
        rule("LIST", "* LIST (\\HasNoChildren) \"/\" INBOX\r\n", "OK listed"),
        rule("SELECT", select, "OK [READ-WRITE] selected"),
        rule("LOGOUT", "* BYE\r\n", "OK bye"),
    ];
    rules.extend(extra);
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n").await;
        serve_imap(&mut tls, &rules, &Transcript::default()).await;
    });
    port
}

fn backend(pki: &Pki, port: u16, inbox: MailboxId) -> ImapSmtpBackend {
    backend_with(pki, port, 1, inbox, ProviderKind::GenericImap)
}

fn backend_with(pki: &Pki, imap_port: u16, smtp_port: u16, inbox: MailboxId, provider: ProviderKind) -> ImapSmtpBackend {
    ImapSmtpBackend::new(ImapConfig {
        account: AccountId::new(),
        provider,
        address: EmailAddress { name: None, addr: "me@company.example".into() },
        imap: ep(imap_port, Security::ImplicitTls),
        smtp: ep(smtp_port, Security::ImplicitTls),
        managesieve: None,
        credentials: password(),
        tls: client_config(&pki.trust(), &[]).unwrap(),
        timeout: T,
        mailboxes: Arc::new(OneInbox(inbox)),
        clock: Arc::new(SystemClock::new()),
        shared_root: None,
    })
}

/// email-messaging › UIDVALIDITY reset: the mailbox mapping must be rebuilt.
#[tokio::test]
async fn uidvalidity_change_demands_a_resync_over_the_wire() {
    let pki = Pki::new();
    let port = imap_server(&pki, "* 3 EXISTS\r\n* OK [UIDVALIDITY 2] v\r\n* OK [UIDNEXT 4] n\r\n", vec![]).await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);
    let req = ChangesRequest {
        scope: SyncScope::Mailbox { id: inbox },
        since: Some(SyncCursor::Imap { uidvalidity: 1, uid_next: 4, highest_modseq: None }),
        window_start: None,
    };
    assert_eq!(b.fetch_changes(&req).await.unwrap(), ChangesOutcome::ResyncRequired);
}

#[tokio::test]
async fn first_sync_fetches_metadata_and_headers() {
    let pki = Pki::new();
    let h1 = "Subject: Xin chao\r\nFrom: a@b.example\r\n\r\n";
    let h2 = "Subject: Two\r\n\r\n";
    let fetch = format!(
        "* 1 FETCH (UID 1 FLAGS (\\Seen) RFC822.SIZE 120 INTERNALDATE \"17-Jul-2026 02:44:25 +0700\" BODY[HEADER] {{{}}}\r\n{h1})\r\n\
         * 2 FETCH (UID 2 FLAGS () RFC822.SIZE 80 INTERNALDATE \"18-Jul-2026 02:44:25 +0700\" BODY[HEADER] {{{}}}\r\n{h2})\r\n",
        h1.len(),
        h2.len()
    );
    let port = imap_server(
        &pki,
        "* 2 EXISTS\r\n* OK [UIDVALIDITY 7] v\r\n* OK [UIDNEXT 3] n\r\n",
        vec![rule("UID SEARCH", "* SEARCH 1 2\r\n", "OK searched"), ImapRuleOwned::fetch(fetch)],
    )
    .await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);
    let req = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: None, window_start: None };
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!("expected changes") };
    assert_eq!(changes.upserted.len(), 2);
    assert_eq!(changes.cursor, SyncCursor::Imap { uidvalidity: 7, uid_next: 3, highest_modseq: None });
    assert!(!changes.has_more);
    let first = &changes.upserted[0];
    assert_eq!(first.keywords.iter().map(|k| k.as_str()).collect::<Vec<_>>(), vec!["$seen"]);
    assert_eq!(first.headers.as_deref(), Some(h1.as_bytes()));
    assert_eq!(first.size, 120);
}

/// email-messaging › Two-Way Sync: the new messages of a synced batch are downloaded whole in
/// one request on their mailbox, not one locate-and-fetch round trip each.
#[tokio::test]
async fn new_messages_of_a_batch_download_in_one_request() {
    let pki = Pki::new();
    let h1 = "Subject: Xin chao\r\n\r\n";
    let h2 = "Subject: Two\r\n\r\n";
    let (m1, m2) = (format!("{h1}Noi dung 1\r\n"), format!("{h2}Noi dung 2\r\n"));
    let meta = format!(
        "* 1 FETCH (UID 1 FLAGS () RFC822.SIZE {} INTERNALDATE \"17-Jul-2026 02:44:25 +0700\" BODY[HEADER] {{{}}}\r\n{h1})\r\n\
         * 2 FETCH (UID 2 FLAGS () RFC822.SIZE {} INTERNALDATE \"18-Jul-2026 02:44:25 +0700\" BODY[HEADER] {{{}}}\r\n{h2})\r\n",
        m1.len(),
        h1.len(),
        m2.len(),
        h2.len()
    );
    let bodies = format!(
        "* 1 FETCH (UID 1 BODY[] {{{}}}\r\n{m1})\r\n* 2 FETCH (UID 2 BODY[] {{{}}}\r\n{m2})\r\n",
        m1.len(),
        m2.len()
    );
    let port = imap_server(
        &pki,
        "* 2 EXISTS\r\n* OK [UIDVALIDITY 7] v\r\n* OK [UIDNEXT 3] n\r\n",
        vec![
            rule("UID SEARCH", "* SEARCH 1 2\r\n", "OK searched"),
            // The single body request for both messages, matched before the metadata one.
            support::ImapRule { prefix: "UID FETCH 1:2 (UID BODY.PEEK[])", untagged: bodies, tagged: "OK fetched" },
            ImapRuleOwned::fetch(meta),
        ],
    )
    .await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);
    let req = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: None, window_start: None };
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!("expected changes") };
    let refs: Vec<ServerMessageRef> = changes.upserted.iter().map(|m| m.server.clone()).collect();
    assert_eq!(refs.len(), 2);
    let raws: Vec<Vec<u8>> = b.fetch_raw_many(&refs).await.into_iter().map(Result::unwrap).collect();
    assert_eq!(raws, vec![m1.into_bytes(), m2.into_bytes()]);
}

/// Tìm kiếm › server search for mail outside the sync window (what Gmail answers over IMAP):
/// Vietnamese terms go as a UTF-8 literal after `CHARSET UTF-8` in `INBOX`, hits come back
/// newest first with the server's total, and a page skips the newer ones.
#[tokio::test]
async fn server_search_sends_vietnamese_terms_as_a_utf8_literal_and_pages_newest_first() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let commands = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = commands.clone();
    let meta = |uid: u32, day: u32, subject: &str| {
        let h = format!("Subject: {subject}\r\nFrom: a@b.example\r\n\r\n");
        format!(
            "* {uid} FETCH (UID {uid} FLAGS (\\Seen) RFC822.SIZE 100 INTERNALDATE \"{day:02}-Mar-2025 09:00:00 +0700\" BODY[HEADER] {{{}}}\r\n{h})\r\n",
            h.len()
        )
    };
    let fetches = [(3_u32, meta(3, 1, "Hop dong 2025 ban dau")), (5, meta(5, 10, "Hop dong 2025 sua")), (9, meta(9, 20, "Hop dong 2025 ky"))];
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n").await;
        while let Some(line) = read_line(&mut tls, &t).await {
            let Some((tag, cmd)) = line.split_once(' ') else { continue };
            let mut cmd = cmd.to_owned();
            // A synchronising literal: say go on, then take its bytes and the rest of the line.
            if cmd.ends_with('}') {
                write(&mut tls, "+ go on\r\n").await;
                let rest = read_line(&mut tls, &t).await.unwrap();
                cmd = format!("{cmd}\r\n{rest}");
            }
            log.lock().unwrap().push(cmd.clone());
            let upper = cmd.to_ascii_uppercase();
            let (untagged, tagged) = if upper.starts_with("CAPABILITY") {
                ("* CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS\r\n".to_owned(), "OK done")
            } else if upper.starts_with("AUTHENTICATE") {
                (String::new(), "OK signed in")
            } else if upper.starts_with("LIST") {
                ("* LIST (\\HasNoChildren) \"/\" INBOX\r\n".to_owned(), "OK listed")
            } else if upper.starts_with("SELECT") {
                ("* 9 EXISTS\r\n* OK [UIDVALIDITY 7] v\r\n* OK [UIDNEXT 10] n\r\n".to_owned(), "OK [READ-WRITE] selected")
            } else if upper.starts_with("UID SEARCH") {
                ("* SEARCH 3 5 9\r\n".to_owned(), "OK searched")
            } else if upper.starts_with("UID FETCH") {
                let set = cmd.split(' ').nth(2).unwrap_or_default().to_owned();
                let wanted = |uid: u32| {
                    set.split(',').any(|part| match part.split_once(':') {
                        Some((a, b)) => (a.parse().unwrap_or(0)..=b.parse().unwrap_or(0)).contains(&uid),
                        None => part.parse() == Ok(uid),
                    })
                };
                (fetches.iter().filter(|(uid, _)| wanted(*uid)).map(|(_, f)| f.as_str()).collect(), "OK fetched")
            } else if upper.starts_with("LOGOUT") {
                ("* BYE\r\n".to_owned(), "OK bye")
            } else {
                (String::new(), "BAD unexpected")
            };
            write(&mut tls, &format!("{untagged}{tag} {tagged}\r\n")).await;
            if upper.starts_with("LOGOUT") {
                return;
            }
        }
    });
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);
    let search = vietmail_ports::ServerSearch {
        criteria: vec![vietmail_ports::SearchCriterion::Text("hợp đồng 2025".into())],
        mailbox: None,
    };

    let first = b.search(&search, vietmail_ports::Page { offset: 0, limit: 2 }).await.unwrap();
    assert_eq!(first.total, Some(3));
    let subjects = |page: &vietmail_ports::SearchPage| -> Vec<String> {
        page.hits.iter().map(|h| String::from_utf8_lossy(h.headers.as_deref().unwrap_or_default()).lines().next().unwrap_or_default().to_owned()).collect()
    };
    assert_eq!(subjects(&first), ["Subject: Hop dong 2025 ky", "Subject: Hop dong 2025 sua"], "newest first");
    let second = b.search(&search, vietmail_ports::Page { offset: 2, limit: 2 }).await.unwrap();
    assert_eq!(subjects(&second), ["Subject: Hop dong 2025 ban dau"]);

    let sent = commands.lock().unwrap().clone();
    let term = "hợp đồng 2025";
    let searches: Vec<&String> = sent.iter().filter(|c| c.to_ascii_uppercase().starts_with("UID SEARCH")).collect();
    assert_eq!(searches.len(), 2, "{sent:?}");
    assert!(
        searches.iter().all(|c| c.as_str() == format!("UID SEARCH CHARSET UTF-8 TEXT {{{}}}\r\n{term}", term.len())),
        "{searches:?}"
    );
    assert!(sent.iter().any(|c| c.starts_with("SELECT INBOX")), "searched in INBOX: {sent:?}");
}

/// Gmail: archived, sent and label-only mail lives only in All Mail, so a server search runs
/// there; an archived hit (no label at all) still says where it can be opened.
#[tokio::test]
async fn gmail_server_search_runs_in_all_mail_and_places_archived_hits_there() {
    struct GmailBoxes {
        inbox: MailboxId,
        all: MailboxId,
    }
    impl MailboxDirectory for GmailBoxes {
        fn name_of(&self, id: MailboxId) -> Option<String> {
            (id == self.inbox).then(|| "INBOX".to_owned()).or_else(|| (id == self.all).then(|| ALL_MAIL.to_owned()))
        }
        fn id_of(&self, name: &str) -> Option<MailboxId> {
            if name.eq_ignore_ascii_case("INBOX") {
                Some(self.inbox)
            } else {
                (name == ALL_MAIL).then_some(self.all)
            }
        }
    }
    const ALL_MAIL: &str = "[Gmail]/All Mail";
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let commands = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = commands.clone();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN X-GM-EXT-1] ready\r\n").await;
        let header = "Subject: Bao gia cu\r\nFrom: a@b.example\r\n\r\n";
        while let Some(line) = read_line(&mut tls, &t).await {
            let Some((tag, cmd)) = line.split_once(' ') else { continue };
            log.lock().unwrap().push(cmd.to_owned());
            let upper = cmd.to_ascii_uppercase();
            let (untagged, tagged) = if upper.starts_with("CAPABILITY") {
                ("* CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS X-GM-EXT-1\r\n".to_owned(), "OK done")
            } else if upper.starts_with("AUTHENTICATE") {
                (String::new(), "OK signed in")
            } else if upper.starts_with("LIST") {
                (
                    "* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\HasNoChildren \\All) \"/\" \"[Gmail]/All Mail\"\r\n"
                        .to_owned(),
                    "OK listed",
                )
            } else if upper.starts_with("SELECT") {
                ("* 4 EXISTS\r\n* OK [UIDVALIDITY 3] v\r\n* OK [UIDNEXT 5] n\r\n".to_owned(), "OK [READ-WRITE] selected")
            } else if upper.starts_with("UID SEARCH") {
                ("* SEARCH 4\r\n".to_owned(), "OK searched")
            } else if upper.starts_with("UID FETCH") {
                (
                    format!(
                        "* 4 FETCH (UID 4 X-GM-MSGID 1700 X-GM-THRID 1700 X-GM-LABELS () FLAGS (\\Seen) RFC822.SIZE 100 \
                         INTERNALDATE \"01-Mar-2024 09:00:00 +0700\" BODY[HEADER] {{{}}}\r\n{header})\r\n",
                        header.len()
                    ),
                    "OK fetched",
                )
            } else if upper.starts_with("LOGOUT") {
                ("* BYE\r\n".to_owned(), "OK bye")
            } else {
                (String::new(), "OK done")
            };
            write(&mut tls, &format!("{untagged}{tag} {tagged}\r\n")).await;
            if upper.starts_with("LOGOUT") {
                return;
            }
        }
    });
    let b = ImapSmtpBackend::new(ImapConfig {
        account: AccountId::new(),
        provider: ProviderKind::Gmail,
        address: EmailAddress { name: None, addr: "me@gmail.com".into() },
        imap: ep(port, Security::ImplicitTls),
        smtp: ep(1, Security::ImplicitTls),
        managesieve: None,
        credentials: password(),
        tls: client_config(&pki.trust(), &[]).unwrap(),
        timeout: T,
        mailboxes: Arc::new(GmailBoxes { inbox: MailboxId::new(), all: MailboxId::new() }),
        clock: Arc::new(SystemClock::new()),
        shared_root: None,
    });
    let search = vietmail_ports::ServerSearch {
        criteria: vec![vietmail_ports::SearchCriterion::Text("bao gia".into())],
        mailbox: None,
    };
    let page = b.search(&search, vietmail_ports::Page { offset: 0, limit: 10 }).await.unwrap();

    let sent = commands.lock().unwrap().clone();
    assert!(sent.iter().any(|c| c.starts_with("SELECT \"[Gmail]/All Mail\"")), "searched in All Mail: {sent:?}");
    assert!(!sent.iter().any(|c| c.starts_with("SELECT INBOX")), "{sent:?}");
    assert_eq!(page.total, Some(1));
    let hit = &page.hits[0];
    assert_eq!(hit.server, ServerMessageRef::Gmail { msgid: vietmail_core_types::GmailMsgId(1700) });
    assert_eq!(hit.mailboxes, [ServerMailboxRef::Imap { name: ALL_MAIL.into(), delimiter: Some('/') }]);
}

/// Gmail: the server search speaks Gmail's own syntax over `X-GM-RAW` (Vietnamese as a UTF-8
/// literal, negation and starred as Gmail writes them), so hits match Gmail's web search.
#[tokio::test]
async fn gmail_server_search_sends_the_query_as_x_gm_raw() {
    struct GmailBoxes {
        inbox: MailboxId,
        all: MailboxId,
    }
    impl MailboxDirectory for GmailBoxes {
        fn name_of(&self, id: MailboxId) -> Option<String> {
            (id == self.inbox).then(|| "INBOX".to_owned()).or_else(|| (id == self.all).then(|| ALL_MAIL.to_owned()))
        }
        fn id_of(&self, name: &str) -> Option<MailboxId> {
            if name.eq_ignore_ascii_case("INBOX") { Some(self.inbox) } else { (name == ALL_MAIL).then_some(self.all) }
        }
    }
    const ALL_MAIL: &str = "[Gmail]/All Mail";
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let commands = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let log = commands.clone();
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN X-GM-EXT-1] ready\r\n").await;
        let header = "Subject: Hop dong\r\nFrom: a@b.example\r\n\r\n";
        while let Some(line) = read_line(&mut tls, &t).await {
            let Some((tag, cmd)) = line.split_once(' ') else { continue };
            let mut cmd = cmd.to_owned();
            // A synchronising literal: say go on, then take its bytes and the rest of the line.
            if cmd.ends_with('}') {
                write(&mut tls, "+ go on\r\n").await;
                let rest = read_line(&mut tls, &t).await.unwrap();
                cmd = format!("{cmd}\r\n{rest}");
            }
            log.lock().unwrap().push(cmd.clone());
            let upper = cmd.to_ascii_uppercase();
            let (untagged, tagged) = if upper.starts_with("CAPABILITY") {
                ("* CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS X-GM-EXT-1\r\n".to_owned(), "OK done")
            } else if upper.starts_with("AUTHENTICATE") {
                (String::new(), "OK signed in")
            } else if upper.starts_with("LIST") {
                (
                    "* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\HasNoChildren \\All) \"/\" \"[Gmail]/All Mail\"\r\n"
                        .to_owned(),
                    "OK listed",
                )
            } else if upper.starts_with("SELECT") {
                (
                    "* 4 EXISTS\r\n* OK [UIDVALIDITY 3] v\r\n* OK [UIDNEXT 5] n\r\n".to_owned(),
                    "OK [READ-WRITE] selected",
                )
            } else if upper.starts_with("UID SEARCH") {
                ("* SEARCH 4\r\n".to_owned(), "OK searched")
            } else if upper.starts_with("UID FETCH") {
                (
                    format!(
                        "* 4 FETCH (UID 4 X-GM-MSGID 1700 X-GM-THRID 1700 X-GM-LABELS () FLAGS (\\Seen) RFC822.SIZE 100 \
                         INTERNALDATE \"01-Mar-2024 09:00:00 +0700\" BODY[HEADER] {{{}}}\r\n{header})\r\n",
                        header.len()
                    ),
                    "OK fetched",
                )
            } else if upper.starts_with("LOGOUT") {
                ("* BYE\r\n".to_owned(), "OK bye")
            } else {
                (String::new(), "OK done")
            };
            write(&mut tls, &format!("{untagged}{tag} {tagged}\r\n")).await;
            if upper.starts_with("LOGOUT") {
                return;
            }
        }
    });
    let b = ImapSmtpBackend::new(ImapConfig {
        account: AccountId::new(),
        provider: ProviderKind::Gmail,
        address: EmailAddress { name: None, addr: "me@gmail.com".into() },
        imap: ep(port, Security::ImplicitTls),
        smtp: ep(1, Security::ImplicitTls),
        managesieve: None,
        credentials: password(),
        tls: client_config(&pki.trust(), &[]).unwrap(),
        timeout: T,
        mailboxes: Arc::new(GmailBoxes { inbox: MailboxId::new(), all: MailboxId::new() }),
        clock: Arc::new(SystemClock::new()),
        shared_root: None,
    });
    use vietmail_ports::SearchCriterion as C;
    let search = vietmail_ports::ServerSearch {
        criteria: vec![C::Text("hợp đồng".into()), C::Not(Box::new(C::Text("quảng".into()))), C::Flagged],
        mailbox: None,
    };
    let page = b.search(&search, vietmail_ports::Page { offset: 0, limit: 10 }).await.unwrap();
    assert_eq!(page.total, Some(1));

    let sent = commands.lock().unwrap().clone();
    let raw = "\"hợp đồng\" -quảng is:starred";
    let searches: Vec<&String> = sent.iter().filter(|c| c.to_ascii_uppercase().starts_with("UID SEARCH")).collect();
    assert_eq!(searches, [&format!("UID SEARCH CHARSET UTF-8 X-GM-RAW {{{}}}\r\n{raw}", raw.len())], "{sent:?}");
    assert!(sent.iter().any(|c| c.starts_with("SELECT \"[Gmail]/All Mail\"")), "searched in All Mail: {sent:?}");
}

/// Owned-string variant of [`rule`] for generated responses.
struct ImapRuleOwned;

impl ImapRuleOwned {
    fn fetch(untagged: String) -> support::ImapRule {
        support::ImapRule { prefix: "UID FETCH", untagged, tagged: "OK fetched" }
    }
}


/// folders-labels-rules › moving a folder over IMAP renames it to its path under the new parent.
#[tokio::test]
async fn imap_folder_move_renames_into_the_new_parent_path() {
    let pki = Pki::new();
    let port = imap_server(
        &pki,
        "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] v\r\n",
        vec![rule("RENAME CLIENTS \"PROJECTS/CLIENTS 2026\"", "", "OK renamed")],
    )
    .await;
    let b = backend(&pki, port, MailboxId::new());
    let target = ServerMailboxRef::Imap { name: "Clients".into(), delimiter: Some('/') };
    let parent = ServerMailboxRef::Imap { name: "Projects".into(), delimiter: Some('/') };
    let moved = b.rename_mailbox(&target, "Clients 2026", Some(Some(&parent))).await.unwrap();
    assert_eq!(moved, ServerMailboxRef::Imap { name: "Projects/Clients 2026".into(), delimiter: Some('/') });
}

/// An implicit-TLS SMTP stand-in that accepts one submission.
async fn smtp_server(pki: &Pki) -> u16 {
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut tls = acceptor.accept(tcp).await.unwrap();
        write(&mut tls, "220 mail.company.example ESMTP\r\n").await;
        serve_smtp(&mut tls, "250-mail.company.example\r\n250 AUTH PLAIN\r\n", "235 2.7.0 ok\r\n", &Transcript::default()).await;
    });
    port
}

/// What the IMAP stand-in saw of an `APPEND`: the command line and the message bytes.
#[derive(Default)]
struct Appended {
    command: String,
    message: Vec<u8>,
}

/// An implicit-TLS IMAP stand-in whose `LIST` advertises a `\Sent` mailbox and which accepts
/// `APPEND` with a synchronizing literal. `connected` turns true when a client connects.
async fn imap_server_with_sent(pki: &Pki) -> (u16, Arc<std::sync::Mutex<Appended>>, Arc<std::sync::atomic::AtomicBool>) {
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let appended = Arc::new(std::sync::Mutex::new(Appended::default()));
    let connected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (seen, hit) = (appended.clone(), connected.clone());
    tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        hit.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut tls = acceptor.accept(tcp).await.unwrap();
        let t = Transcript::default();
        write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS] ready\r\n").await;
        while let Some(line) = read_line(&mut tls, &t).await {
            let Some((tag, cmd)) = line.split_once(' ') else { continue };
            let upper = cmd.to_ascii_uppercase();
            let reply = if upper.starts_with("APPEND") {
                let size: usize = cmd.rsplit_once('{').unwrap().1.trim_end_matches('}').parse().unwrap();
                write(&mut tls, "+ go ahead\r\n").await;
                let mut message = vec![0_u8; size];
                tls.read_exact(&mut message).await.unwrap();
                read_line(&mut tls, &t).await;
                *seen.lock().unwrap() = Appended { command: cmd.to_owned(), message };
                format!("{tag} OK [APPENDUID 9 1] appended\r\n")
            } else if upper.starts_with("CAPABILITY") {
                format!("* CAPABILITY IMAP4rev1 AUTH=PLAIN UIDPLUS SPECIAL-USE\r\n{tag} OK done\r\n")
            } else if upper.starts_with("LIST") {
                format!("* LIST (\\HasNoChildren) \"/\" INBOX\r\n* LIST (\\HasNoChildren \\Sent) \"/\" \"Sent Items\"\r\n{tag} OK listed\r\n")
            } else if upper.starts_with("LOGOUT") {
                format!("* BYE\r\n{tag} OK bye\r\n")
            } else {
                format!("{tag} OK done\r\n")
            };
            write(&mut tls, &reply).await;
        }
    });
    (port, appended, connected)
}

fn submission(raw: &[u8]) -> SubmitRequest {
    SubmitRequest {
        raw: raw.to_vec(),
        envelope_from: EmailAddress { name: None, addr: "me@company.example".into() },
        recipients: vec![EmailAddress { name: None, addr: "you@company.example".into() }],
        send_at: None,
        identity_id: None,
    }
}

/// email-messaging › Two-Way Synchronization: a plain IMAP server does not keep a copy of what
/// SMTP sent, so the backend stores it in the server's `\Sent` mailbox.
#[tokio::test]
async fn plain_imap_gets_a_seen_copy_of_the_sent_message_in_its_sent_mailbox() {
    let pki = Pki::new();
    let smtp = smtp_server(&pki).await;
    let (imap, appended, _) = imap_server_with_sent(&pki).await;
    let b = backend_with(&pki, imap, smtp, MailboxId::new(), ProviderKind::GenericImap);
    let raw = "Subject: Báo cáo tuần\r\n\r\nNội dung\r\n".as_bytes();
    let outcome = b.submit(&submission(raw)).await.unwrap();
    assert!(!outcome.scheduled_on_server);
    let appended = appended.lock().unwrap();
    assert!(appended.command.starts_with("APPEND \"Sent Items\" (\\Seen)"), "{}", appended.command);
    assert_eq!(appended.message, raw);
}

/// Gmail and Outlook save the sent copy on submission themselves: no second copy.
#[tokio::test]
async fn providers_that_save_sent_mail_themselves_get_no_appended_copy() {
    for provider in [ProviderKind::Gmail, ProviderKind::Outlook] {
        let pki = Pki::new();
        let smtp = smtp_server(&pki).await;
        let (imap, appended, connected) = imap_server_with_sent(&pki).await;
        let b = backend_with(&pki, imap, smtp, MailboxId::new(), provider);
        b.submit(&submission(b"Subject: x\r\n\r\nbody\r\n")).await.unwrap();
        assert!(!connected.load(std::sync::atomic::Ordering::SeqCst), "{provider:?} opened IMAP");
        assert!(appended.lock().unwrap().message.is_empty());
    }
}

/// shared-mailbox › Hộp thư dùng chung qua IMAP NAMESPACE + ACL: a separate tree per shared
/// root, read-only where the server grants only `lrs`, absent from the user's own folders.
#[tokio::test]
async fn imap_namespace_shares_become_their_own_read_only_accounts() {
    let pki = Pki::new();
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let rules = [
        rule("CAPABILITY", "* CAPABILITY IMAP4rev1 AUTH=PLAIN NAMESPACE ACL\r\n", "OK done"),
        rule("AUTHENTICATE PLAIN", "", "OK signed in"),
        rule(
            "LIST",
            "* LIST (\\HasNoChildren) \"/\" INBOX\r\n\
             * LIST (\\HasNoChildren \\Sent) \"/\" Sent\r\n\
             * LIST (\\Noselect \\HasChildren) \"/\" \"Other Users\"\r\n\
             * LIST (\\Noselect \\HasChildren) \"/\" \"Other Users/support\"\r\n\
             * LIST (\\HasNoChildren) \"/\" \"Other Users/support/INBOX\"\r\n\
             * LIST (\\HasNoChildren) \"/\" \"Other Users/support/Đã xử lý\"\r\n",
            "OK listed",
        ),
        rule("NAMESPACE", "* NAMESPACE ((\"\" \"/\")) ((\"Other Users/\" \"/\")) NIL\r\n", "OK ns"),
        rule("MYRIGHTS", "* MYRIGHTS \"Other Users/support/INBOX\" lrs\r\n", "OK rights"),
        rule("LOGOUT", "* BYE\r\n", "OK bye"),
    ];
    tokio::spawn(async move {
        // The user's session, then the shared tree's own session.
        for _ in 0..2 {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut tls = acceptor.accept(tcp).await.unwrap();
            write(&mut tls, "* OK [CAPABILITY IMAP4rev1 AUTH=PLAIN] ready\r\n").await;
            let rules = rules.iter().map(|r| rule(r.prefix, &r.untagged, r.tagged)).collect::<Vec<_>>();
            tokio::spawn(async move { serve_imap(&mut tls, &rules, &Transcript::default()).await });
        }
    });
    let (smtp_listener, smtp_port) = listen().await;
    let smtp_tls = pki.acceptor(&[]);
    let smtp_wire = Transcript::default();
    let log = smtp_wire.clone();
    let smtp_task = tokio::spawn(async move {
        // One capability probe, then one authenticated submission.
        for _ in 0..2 {
            let (tcp, _) = smtp_listener.accept().await.unwrap();
            let mut tls = smtp_tls.accept(tcp).await.unwrap();
            write(&mut tls, "220 stand-in ESMTP\r\n").await;
            serve_smtp(&mut tls, "250-smtp\r\n250-AUTH PLAIN\r\n250-SIZE 35882577\r\n250 FUTURERELEASE 86400 2099-01-01T00:00:00Z\r\n",
                "235 authenticated\r\n", &log).await.unwrap();
        }
    });
    let main = backend_with(&pki, port, smtp_port, MailboxId::new(), ProviderKind::Outlook);
    let caps = main.capabilities().await.unwrap();
    assert!(caps.sharing);
    assert_eq!(caps.delayed_send.unwrap().max_seconds, 86400);
    assert_eq!(caps.max_message_size, Some(35_882_577));
    let own: Vec<String> = main.list_mailboxes().await.unwrap().into_iter().map(|m| m.name).collect();
    assert_eq!(own, ["INBOX", "Sent"]);
    let shared = main.shared_accounts().await.unwrap();
    assert_eq!(shared.len(), 1);
    assert_eq!((shared[0].account_id.as_str(), shared[0].name.as_str(), shared[0].read_only), ("Other Users/support", "support", true));

    let support = main.open_shared(&shared[0]).unwrap();
    let boxes = support.list_mailboxes().await.unwrap();
    let shown: Vec<_> = boxes.iter().map(|m| (m.name.as_str(), m.role)).collect();
    assert_eq!(shown, [("INBOX", Some(vietmail_core_types::MailboxRole::Inbox)), ("Đã xử lý", None)]);
    assert!(boxes.iter().all(|m| !m.rights.may_remove_items && !m.rights.may_add_items && m.rights.may_read_items));
    let at = SystemClock::new().now_utc().saturating_add_millis(3_600_000);
    let sent = main.submit(&SubmitRequest {
        raw: b"Subject: later\r\n\r\nHold this message\r\n".to_vec(),
        envelope_from: EmailAddress::new("me@company.example"),
        recipients: vec![EmailAddress::new("you@company.example")],
        send_at: Some(at),
        identity_id: None,
    }).await.unwrap();
    assert!(sent.scheduled_on_server && sent.submission_id.is_none());
    smtp_task.await.unwrap();
    let smtp = smtp_wire.text();
    assert_eq!(smtp.matches("AUTH PLAIN").count(), 1, "{smtp}");
    assert!(smtp.contains(&format!("MAIL FROM:<me@company.example> SIZE=37 HOLDUNTIL={}\r\n", at.to_rfc3339())), "{smtp}");
    assert!(smtp.contains("Hold this message"));
}

#[derive(Default)]
struct ImapWireCounters {
    connections: AtomicUsize,
    authenticate: AtomicUsize,
    list: AtomicUsize,
    select: AtomicUsize,
    idle: AtomicUsize,
    done: AtomicUsize,
    uid_search: AtomicUsize,
    uid_fetch: AtomicUsize,
}

impl ImapWireCounters {
    fn reset(&self) {
        self.connections.store(0, Ordering::SeqCst);
        self.authenticate.store(0, Ordering::SeqCst);
        self.list.store(0, Ordering::SeqCst);
        self.select.store(0, Ordering::SeqCst);
        self.idle.store(0, Ordering::SeqCst);
        self.done.store(0, Ordering::SeqCst);
        self.uid_search.store(0, Ordering::SeqCst);
        self.uid_fetch.store(0, Ordering::SeqCst);
    }
}

/// Starts a multi-connection TLS IMAP stand-in that counts wire commands per fallback cycle.
async fn counting_imap_server(
    pki: &Pki,
    condstore: bool,
    modseq: Arc<AtomicU64>,
) -> (u16, Arc<ImapWireCounters>) {
    let acceptor = pki.acceptor(&[]);
    let (listener, port) = listen().await;
    let counters = Arc::new(ImapWireCounters::default());
    let c = counters.clone();
    let caps = if condstore {
        "IMAP4rev1 AUTH=PLAIN SASL-IR IDLE CONDSTORE UIDPLUS"
    } else {
        "IMAP4rev1 AUTH=PLAIN SASL-IR IDLE UIDPLUS"
    };
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            let c = c.clone();
            let modseq = modseq.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = acceptor.accept(tcp).await else { return };
                c.connections.fetch_add(1, Ordering::SeqCst);
                let t = Transcript::default();
                write(&mut tls, "* OK ready\r\n").await;
                let h1 = "Subject: One\r\nFrom: a@b.example\r\n\r\n";
                let h2 = "Subject: Two\r\nFrom: b@b.example\r\n\r\n";
                while let Some(line) = read_line(&mut tls, &t).await {
                    let Some((tag, cmd)) = line.split_once(' ') else { continue };
                    let upper = cmd.to_ascii_uppercase();
                    if upper == "IDLE" {
                        c.idle.fetch_add(1, Ordering::SeqCst);
                        write(&mut tls, "+ idling\r\n").await;
                        if read_line(&mut tls, &t).await.as_deref() == Some("DONE") {
                            c.done.fetch_add(1, Ordering::SeqCst);
                            write(&mut tls, &format!("{tag} OK idle done\r\n")).await;
                        } else {
                            return;
                        }
                    } else if upper == "CAPABILITY" {
                        write(&mut tls, &format!("* CAPABILITY {caps}\r\n{tag} OK done\r\n")).await;
                    } else if upper.starts_with("AUTHENTICATE") {
                        c.authenticate.fetch_add(1, Ordering::SeqCst);
                        write(&mut tls, &format!("{tag} OK [CAPABILITY {caps}] signed in\r\n")).await;
                    } else if upper.starts_with("LIST") {
                        c.list.fetch_add(1, Ordering::SeqCst);
                        write(&mut tls, &format!("* LIST (\\HasNoChildren) \"/\" INBOX\r\n{tag} OK listed\r\n")).await;
                    } else if upper.starts_with("SELECT") {
                        c.select.fetch_add(1, Ordering::SeqCst);
                        let m = modseq.load(Ordering::SeqCst);
                        let modseq_line = if condstore {
                            format!("* OK [HIGHESTMODSEQ {m}] m\r\n")
                        } else {
                            String::new()
                        };
                        write(
                            &mut tls,
                            &format!(
                                "* 2 EXISTS\r\n* OK [UIDVALIDITY 7] v\r\n* OK [UIDNEXT 3] n\r\n{modseq_line}{tag} OK [READ-WRITE] selected\r\n"
                            ),
                        )
                        .await;
                    } else if upper.starts_with("UID SEARCH") {
                        c.uid_search.fetch_add(1, Ordering::SeqCst);
                        write(&mut tls, &format!("* SEARCH 1 2\r\n{tag} OK searched\r\n")).await;
                    } else if upper.starts_with("UID FETCH") {
                        c.uid_fetch.fetch_add(1, Ordering::SeqCst);
                        let m = modseq.load(Ordering::SeqCst);
                        let untagged = if upper.contains("BODY.PEEK[HEADER]") {
                            let ms = if condstore { format!(" MODSEQ ({m})") } else { String::new() };
                            format!(
                                "* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 120 INTERNALDATE \"17-Jul-2026 02:44:25 +0700\"{ms} BODY[HEADER] {{{}}}\r\n{h1})\r\n\
                                 * 2 FETCH (UID 2 FLAGS () RFC822.SIZE 80 INTERNALDATE \"18-Jul-2026 02:44:25 +0700\"{ms} BODY[HEADER] {{{}}}\r\n{h2})\r\n",
                                h1.len(),
                                h2.len()
                            )
                        } else if upper.ends_with("(UID)") {
                            String::new()
                        } else if upper.contains("CHANGEDSINCE") {
                            if m > 42 {
                                format!(
                                    "* 1 FETCH (UID 1 FLAGS (\\Seen) RFC822.SIZE 120 INTERNALDATE \"17-Jul-2026 02:44:25 +0700\" MODSEQ ({m}))\r\n"
                                )
                            } else {
                                String::new()
                            }
                        } else {
                            "* 1 FETCH (UID 1 FLAGS () RFC822.SIZE 120 INTERNALDATE \"17-Jul-2026 02:44:25 +0700\")\r\n\
                             * 2 FETCH (UID 2 FLAGS () RFC822.SIZE 80 INTERNALDATE \"18-Jul-2026 02:44:25 +0700\")\r\n"
                                .to_owned()
                        };
                        write(&mut tls, &format!("{untagged}{tag} OK fetched\r\n")).await;
                    } else if upper == "LOGOUT" {
                        write(&mut tls, &format!("* BYE\r\n{tag} OK bye\r\n")).await;
                        return;
                    } else {
                        write(&mut tls, &format!("{tag} BAD unexpected\r\n")).await;
                    }
                }
            });
        }
    });
    (port, counters)
}

/// Measures steady-state wire work of silent fallback cycles on CONDSTORE IMAP (e.g. Gmail/Dovecot)
/// and verifies silent flag changes are still picked up once `HIGHESTMODSEQ` advances.
#[tokio::test]
async fn imap_condstore_silent_fallback_measures_idle_work_and_catches_silent_flag_change() {
    let pki = Pki::new();
    let modseq = Arc::new(AtomicU64::new(42));
    let (port, counters) = counting_imap_server(&pki, true, modseq.clone()).await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);

    // Warm-up: initial full sync + fresh IDLE session + catch-up pass.
    let initial = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: None, window_start: None };
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&initial).await.unwrap() else { panic!() };
    let mut req = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: Some(changes.cursor), window_start: None };
    assert_eq!(b.wait_for_change(Duration::from_millis(25)).await.unwrap(), PushSignal::Changed);
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
    req.since = Some(changes.cursor);
    assert_eq!(counters.connections.load(Ordering::SeqCst), 2, "one sync session + one IDLE session");

    // Measure 3 consecutive silent fallback cycles at steady state.
    counters.reset();
    for _ in 0..3 {
        assert_eq!(b.wait_for_change(Duration::from_millis(25)).await.unwrap(), PushSignal::Idle);
        let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
        assert!(changes.upserted.is_empty() && changes.destroyed.is_empty());
        req.since = Some(changes.cursor);
    }
    assert_eq!(counters.connections.load(Ordering::SeqCst), 0, "both TLS sessions reused");
    assert_eq!(counters.authenticate.load(Ordering::SeqCst), 0);
    assert_eq!(counters.list.load(Ordering::SeqCst), 0);
    assert_eq!(counters.idle.load(Ordering::SeqCst), 3, "1 IDLE per silent cycle");
    assert_eq!(counters.done.load(Ordering::SeqCst), 3, "1 DONE per silent cycle");
    assert_eq!(counters.select.load(Ordering::SeqCst), 3, "1 SELECT INBOX per silent cycle");
    assert_eq!(counters.uid_search.load(Ordering::SeqCst), 0);
    assert_eq!(counters.uid_fetch.load(Ordering::SeqCst), 0, "CONDSTORE UpToDate avoids UID FETCH");

    // Silent flag update without IDLE push: next fallback cycle catches it via CHANGEDSINCE.
    counters.reset();
    modseq.store(43, Ordering::SeqCst);
    assert_eq!(b.wait_for_change(Duration::from_millis(25)).await.unwrap(), PushSignal::Idle);
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
    assert_eq!(changes.upserted.len(), 1);
    assert_eq!(changes.upserted[0].keywords.iter().map(|k| k.as_str()).collect::<Vec<_>>(), vec!["$seen"]);
    assert_eq!(counters.select.load(Ordering::SeqCst), 1);
    assert_eq!(counters.uid_fetch.load(Ordering::SeqCst), 1, "only CHANGEDSINCE fetch");
}

/// Measures steady-state wire work of silent fallback cycles on plain IMAP without CONDSTORE:
/// every cycle, including the first incremental pass, still
/// rescans the full window flags (`SELECT` + `UID SEARCH` + `UID FETCH` + `IDLE`/`DONE`).
#[tokio::test]
async fn imap_without_condstore_silent_fallback_measures_window_flag_rescan_work() {
    let pki = Pki::new();
    let modseq = Arc::new(AtomicU64::new(0));
    let (port, counters) = counting_imap_server(&pki, false, modseq).await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);

    let initial = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: None, window_start: None };
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&initial).await.unwrap() else { panic!() };
    let mut req = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: Some(changes.cursor), window_start: None };
    assert_eq!(b.wait_for_change(Duration::from_millis(25)).await.unwrap(), PushSignal::Changed);

    // Full established the expunge baseline.
    counters.reset();
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
    assert!(changes.present.is_none(), "unchanged count skips expunge scan");
    assert_eq!(counters.select.load(Ordering::SeqCst), 1);
    assert_eq!(counters.uid_search.load(Ordering::SeqCst), 1, "only window search");
    assert_eq!(counters.uid_fetch.load(Ordering::SeqCst), 1, "only window flag fetch");
    req.since = Some(changes.cursor);

    // Measure 3 consecutive steady-state silent fallback cycles (`exists_after_sync` now seeded).
    counters.reset();
    for _ in 0..3 {
        assert_eq!(b.wait_for_change(Duration::from_millis(25)).await.unwrap(), PushSignal::Idle);
        let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
        assert_eq!(changes.upserted.len(), 2, "every idle pass re-fetches all window flags");
        assert!(changes.present.is_none(), "steady-state EXISTS match skips expunge scan");
        req.since = Some(changes.cursor);
    }
    assert_eq!(counters.connections.load(Ordering::SeqCst), 0, "both TLS sessions reused");
    assert_eq!(counters.list.load(Ordering::SeqCst), 0);
    assert_eq!(counters.idle.load(Ordering::SeqCst), 3, "1 IDLE per silent cycle");
    assert_eq!(counters.done.load(Ordering::SeqCst), 3, "1 DONE per silent cycle");
    assert_eq!(counters.select.load(Ordering::SeqCst), 3, "1 SELECT INBOX per silent cycle");
    assert_eq!(counters.uid_search.load(Ordering::SeqCst), 3, "1 window UID SEARCH per silent cycle");
    assert_eq!(counters.uid_fetch.load(Ordering::SeqCst), 3, "only window flags per cycle");
}

#[tokio::test]
async fn interrupts_during_connect_or_between_waits_do_not_end_the_next_idle() {
    let pki = Pki::new();
    let (port, counters) = counting_imap_server(&pki, false, Arc::new(AtomicU64::new(0))).await;
    let b = backend(&pki, port, MailboxId::new());
    let mut opening = b.wait_for_change(T);
    tokio::select! {
        biased;
        result = &mut opening => panic!("unexpected connect result {result:?}"),
        () = std::future::ready(()) => assert!(b.interrupt_idle()),
    }
    assert_eq!(opening.await.unwrap(), PushSignal::Changed);

    for round in 1..=2 {
        if round == 2 {
            assert!(!b.interrupt_idle(), "no active wait between IDLE commands");
        }
        let mut wait = b.wait_for_change(T);
        // Poll through transmission of IDLE. A stale interrupt would send DONE
        // as soon as the continuation arrived, without waiting for a new kick.
        let check = async {
            while counters.idle.load(Ordering::SeqCst) < round {
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        tokio::select! {
            result = &mut wait => panic!("stale interrupt ended IDLE: {result:?}"),
            () = check => {}
        }
        assert_eq!(counters.done.load(Ordering::SeqCst), round - 1);
        assert!(b.interrupt_idle());
        assert_eq!(wait.await.unwrap(), PushSignal::Idle);
    }
    assert_eq!(counters.done.load(Ordering::SeqCst), 2);
    assert_eq!(counters.connections.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn local_kicks_finish_idle_without_reauthenticating_and_initial_page_seeds_count() {
    let pki = Pki::new();
    let (port, counters) = counting_imap_server(&pki, false, Arc::new(AtomicU64::new(0))).await;
    let inbox = MailboxId::new();
    let b = backend(&pki, port, inbox);
    let mut req = ChangesRequest { scope: SyncScope::Mailbox { id: inbox }, since: None, window_start: None };
    let (ChangesOutcome::Changes { changes }, None) = b.initial_page(&req, None).await.unwrap() else { panic!() };
    req.since = Some(changes.cursor);
    assert_eq!(b.wait_for_change(T).await.unwrap(), PushSignal::Changed);
    counters.reset();
    for i in 1..=3 {
        let kick = async {
            while counters.idle.load(Ordering::SeqCst) < i {
                tokio::task::yield_now().await;
            }
            assert!(b.interrupt_idle());
        };
        let (signal, ()) = tokio::time::timeout(T, async { tokio::join!(b.wait_for_change(T), kick) }).await.unwrap();
        assert_eq!(signal.unwrap(), PushSignal::Idle);
        assert_eq!(counters.done.load(Ordering::SeqCst), i);
    }
    let ChangesOutcome::Changes { changes } = b.fetch_changes(&req).await.unwrap() else { panic!() };
    assert!(changes.present.is_none());
    assert_eq!(counters.connections.load(Ordering::SeqCst), 0);
    assert_eq!(counters.authenticate.load(Ordering::SeqCst), 0);
    assert_eq!(counters.select.load(Ordering::SeqCst), 1);
    assert_eq!(counters.uid_search.load(Ordering::SeqCst), 1);
    assert_eq!(counters.uid_fetch.load(Ordering::SeqCst), 1);
}
