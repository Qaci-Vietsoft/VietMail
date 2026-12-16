//! Configured and missing VietCalendar handoffs through the real host and engine.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::{Duration, Instant};
use std::{fs, path::Path, sync::Arc};

use serde_json::{Value, json};
use vietmail_core_types::{ErrorCode, ItipMethod, MessageId, PartStat, RequiredCapability, RsvpResponse, UtcTimestamp};
use vietmail_engine::{CalendarSync, Command, CommandResult, Query, QueryResult, SecurityPolicy};
use vietmail_host::seed::{MemorySecrets, Seed, SeedMessage};
use vietmail_host::{CALENDAR_BRIDGE_FILE, CalendarBridgeConfig, CalendarTarget, Host, HostOptions};
use vietmail_model::ical::parse_calendar;
use vietmail_net::tls::TrustAnchors;

const ME: &str = "an@company.example";
const ORGANIZER: &str = "unknown@other.example";
const UID: &str = "../../not-a-filename";

async fn host(dir: &Path) -> Host {
    Host::open(HostOptions {
        data_dir: dir.to_owned(),
        secrets: Arc::new(MemorySecrets::default()),
        crypto: None,
        trust: TrustAnchors::Platform,
        background: false,
        spell_checker: None,
    })
    .await
    .unwrap()
}

fn seed_invites(dir: &Path) -> (vietmail_core_types::AccountId, MessageId, MessageId) {
    let seed = Seed::open(dir).unwrap();
    let (account, inbox) = seed.account(ME).unwrap();
    let store = |method, sequence| {
        let raw = format!(
            "From: {ORGANIZER}\r\nTo: {ME}\r\nSubject: {method}\r\nMessage-ID: <{sequence}@x>\r\n\
            MIME-Version: 1.0\r\nContent-Type: text/calendar; method={method}; charset=utf-8\r\n\
            Content-Transfer-Encoding: 8bit\r\n\r\n\
            BEGIN:VCALENDAR\r\nVERSION:2.0\r\nMETHOD:{method}\r\nBEGIN:VEVENT\r\n\
            UID:{UID}\r\nSEQUENCE:{sequence}\r\nORGANIZER:mailto:{ORGANIZER}\r\nATTENDEE:mailto:{ME}\r\n\
            DTSTART:20261210T140000Z\r\nDTEND:20261210T150000Z\r\nSUMMARY:Họp nhóm\r\n\
            LOCATION:Phòng 3\r\nEND:VEVENT\r\nEND:VCALENDAR\r\n"
        );
        seed.message(
            account,
            inbox,
            &SeedMessage {
                from: ORGANIZER,
                subject: method,
                raw: raw.as_bytes(),
                keywords: &[],
                received_at: UtcTimestamp::from_unix_seconds(1_796_688_000),
            },
        )
        .unwrap()
    };
    (account, store("REQUEST", 1), store("CANCEL", 2))
}

#[tokio::test(flavor = "multi_thread")]
async fn rsvp_and_cancellation_publish_complete_handoffs_for_approval() {
    let dir = tempfile::tempdir().unwrap();
    let drop_dir = dir.path().join("VietCalendar inbox");
    let (account, message, cancelled) = seed_invites(dir.path());
    fs::write(dir.path().join(CALENDAR_BRIDGE_FILE), json!({"drop_dir": drop_dir}).to_string()).unwrap();
    let host = host(dir.path()).await;
    let engine = host.engine();
    assert!(!drop_dir.exists(), "receiving invitations alone does not publish a handoff");

    let answer =
        engine.execute(Command::RespondToInvitation { account, message, response: RsvpResponse::Tentative }).await;
    assert!(
        matches!(answer, Ok(CommandResult::InvitationAnswered { calendar: CalendarSync::Synced, .. })),
        "{answer:?}"
    );
    let outbox = engine.query(Query::Outbox { account }).await.unwrap();
    assert!(matches!(outbox, QueryResult::Outbox { items } if items.len() == 1), "RSVP is queued independently");
    assert_eq!(
        engine.execute(Command::RemoveCancelledEvent { account, message: cancelled }).await,
        Ok(CommandResult::Done)
    );

    let mut actions = Vec::new();
    for entry in fs::read_dir(&drop_dir).unwrap() {
        let entry = entry.unwrap();
        assert!(entry.file_type().unwrap().is_dir());
        let name = entry.file_name().into_string().unwrap();
        assert!(name.strip_prefix("vietmail-").is_some_and(|id| uuid::Uuid::parse_str(id).is_ok()));
        assert_eq!(fs::read_dir(entry.path()).unwrap().count(), 2);
        let metadata: Value = serde_json::from_slice(&fs::read(entry.path().join("handoff.json")).unwrap()).unwrap();
        assert_eq!(metadata["pending_approval"], true);
        assert_eq!(metadata["ics_file"], "event.ics");
        assert_eq!(metadata["account"], account.to_string());
        let calendar = parse_calendar(&fs::read(entry.path().join("event.ics")).unwrap()).unwrap();
        assert_eq!(calendar.events.len(), 1);
        let event = &calendar.events[0];
        assert_eq!((&*event.uid, &*event.summary, event.location.as_deref()), (UID, "Họp nhóm", Some("Phòng 3")));
        match calendar.method {
            None => {
                assert_eq!(metadata["action"], "respond");
                assert_eq!(metadata["rsvp_response"], "tentative");
                assert_eq!(event.attendees[0].partstat, PartStat::Tentative);
            }
            Some(ItipMethod::Cancel) => {
                assert_eq!(metadata["action"], "cancel");
                assert!(metadata["rsvp_response"].is_null());
                assert_eq!(event.sequence, 2);
            }
            other => panic!("{other:?}"),
        }
        actions.push(metadata["action"].as_str().unwrap().to_owned());
    }
    actions.sort();
    assert_eq!(actions, ["cancel", "respond"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn missing_bridge_keeps_the_existing_engine_responses() {
    let dir = tempfile::tempdir().unwrap();
    let (account, message, cancelled) = seed_invites(dir.path());
    let host = host(dir.path()).await;
    let engine = host.engine();
    let answer =
        engine.execute(Command::RespondToInvitation { account, message, response: RsvpResponse::Declined }).await;
    assert!(
        matches!(answer, Ok(CommandResult::InvitationAnswered { calendar: CalendarSync::Missing, .. })),
        "{answer:?}"
    );
    assert_eq!(
        engine.execute(Command::RemoveCancelledEvent { account, message: cancelled }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::CalendarBridge }),
    );
}

#[test]
fn bridge_configuration_validates_the_transport_and_keeps_directory_configs() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(CALENDAR_BRIDGE_FILE);
    let write = |config: Value| fs::write(&path, config.to_string()).unwrap();
    for config in [json!({"drop_dir": dir.path()}), json!({"mode": "directory", "drop_dir": dir.path()})] {
        write(config);
        let config = CalendarBridgeConfig::load(&path).unwrap().unwrap();
        assert!(matches!(config.target(), CalendarTarget::Directory(target) if target == dir.path()));
    }
    for url in ["http://127.0.0.1:3000", "http://localhost:3000", "http://[::1]:3000", "https://calendar.example"] {
        write(json!({"mode": "http", "base_url": url}));
        assert!(CalendarBridgeConfig::load(&path).unwrap().is_some(), "{url}");
    }
    for url in [
        "http://calendar.example",
        "http://localhost.evil.example",
        "http://192.0.2.1",
        "ftp://127.0.0.1",
        "https://user:secret@calendar.example",
        "https://calendar.example?token=secret",
    ] {
        write(json!({"mode": "http", "base_url": url}));
        assert!(matches!(CalendarBridgeConfig::load(&path), Err(ErrorCode::StorageCorrupted)), "{url}");
    }
    for config in [
        json!({"mode": "http", "base_url": "https://calendar.example", "bearer_token": "token", "email": ME, "password": "test password"}),
        json!({"mode": "http", "base_url": "https://calendar.example", "email": ME}),
        json!({"mode": "http", "base_url": "https://calendar.example", "drop_dir": dir.path()}),
        json!({"mode": "http", "base_url": "https://calendar.example", "deep_link_scheme": "ms-settings"}),
        json!({"mode": "http", "base_url": "https://calendar.example", "desktop_executable": "relative.exe"}),
    ] {
        write(config);
        assert!(matches!(CalendarBridgeConfig::load(&path), Err(ErrorCode::StorageCorrupted)));
    }
}

struct Request {
    line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn read(stream: &TcpStream) -> Self {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut headers = Vec::new();
        loop {
            let mut header = String::new();
            assert!(reader.read_line(&mut header).unwrap() > 0, "truncated request headers");
            if header == "\r\n" {
                break;
            }
            let (name, value) = header.split_once(':').unwrap();
            headers.push((name.to_ascii_lowercase(), value.trim().to_owned()));
        }
        let mut request = Self { line: line.trim_end().to_owned(), headers, body: Vec::new() };
        let len = request.header("content-length").map_or(0, |len| len.parse().unwrap());
        request.body.resize(len, 0);
        reader.read_exact(&mut request.body).unwrap();
        request
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

fn stand_in(
    listener: TcpListener,
    replies: &'static [(&'static str, &'static str, &'static str)],
) -> thread::JoinHandle<Vec<Request>> {
    listener.set_nonblocking(true).unwrap();
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        replies.iter().map(|(status, headers, body)| {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("the bridge did not connect: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            stream.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
            let request = Request::read(&stream);
            write!(
                stream, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{headers}\r\n{body}",
                body.len()
            ).unwrap();
            request
        }).collect()
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn trusted_invitation_logs_in_discovers_the_primary_calendar_imports_and_sends_rsvp() {
    let dir = tempfile::tempdir().unwrap();
    let (account, message, _) = seed_invites(dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let calls = stand_in(
        listener,
        &[
            (
                "200 OK",
                "Set-Cookie: other=ignore\r\nSet-Cookie: vc_session=test-session; Path=/; HttpOnly\r\n",
                r#"{"name":"Calendar user"}"#,
            ),
            ("200 OK", "", r#"{"calendars":[{"id":"first"},{"id":"primary","primary":true}]}"#),
            ("200 OK", "", r#"{"eventId":"event-123"}"#),
            ("204 No Content", "", ""),
            ("200 OK", "", r#"{"accessToken":"new-test-session"}"#),
            ("200 OK", "", r#"{"data":[{"id":"primary"}]}"#),
            ("200 OK", "", r#"{"created":0,"skipped":1}"#),
            ("405 Method Not Allowed", "Allow: POST\r\n", ""),
            ("204 No Content", "", ""),
        ],
    );
    let config = json!({
        "mode": "http", "base_url": format!("http://localhost:{port}/calendar"),
        "email": ME, "password": "test password",
    });
    fs::write(dir.path().join(CALENDAR_BRIDGE_FILE), config.to_string()).unwrap();
    let host = host(dir.path()).await;
    let engine = host.engine();
    engine
        .execute(Command::SetSecurityPolicy {
            account,
            policy: SecurityPolicy { organization_domains: vec!["other.example".into()], ..SecurityPolicy::default() },
        })
        .await
        .unwrap();
    for response in [RsvpResponse::Tentative, RsvpResponse::Accepted] {
        let answer = engine.execute(Command::RespondToInvitation { account, message, response }).await;
        assert!(
            matches!(answer, Ok(CommandResult::InvitationAnswered { calendar: CalendarSync::Synced, .. })),
            "{answer:?}"
        );
    }
    let requests = calls.join().unwrap();
    assert_eq!(requests[0].line, "POST /calendar/api/v1/auth/login HTTP/1.1");
    let login: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(login, json!({"email": ME, "password": "test password"}));
    assert_eq!(requests[0].header("authorization"), None);
    assert_eq!(requests[1].line, "GET /calendar/api/v1/calendars HTTP/1.1");
    for downstream in &requests[1..4] {
        assert_eq!(downstream.header("authorization"), Some("Bearer test-session"));
    }
    assert_eq!(requests[2].line, "POST /calendar/api/v1/calendars/primary/import HTTP/1.1");
    assert_eq!(requests[2].header("content-type"), Some("text/calendar; charset=utf-8"));
    let event = parse_calendar(&requests[2].body).unwrap().events.remove(0);
    assert_eq!(event.uid, UID);
    assert_eq!(event.attendees[0].partstat, PartStat::Tentative);
    for (request, answer) in [(&requests[3], "maybe"), (&requests[7], "yes")] {
        assert_eq!(request.line, "PUT /calendar/api/v1/events/event-123/rsvp HTTP/1.1");
        assert_eq!(serde_json::from_slice::<Value>(&request.body).unwrap(), json!({"answer": answer}));
    }
    assert_eq!(requests[8].line, "POST /calendar/api/v1/events/event-123/rsvp HTTP/1.1");
    assert_eq!(requests[8].header("authorization"), Some("Bearer new-test-session"));
    assert_eq!(serde_json::from_slice::<Value>(&requests[8].body).unwrap(), json!({"status": "accepted"}));
    let links = fs::read_to_string(dir.path().join("calendar-links.json")).unwrap();
    assert!(links.contains(UID) && links.contains("event-123"));
    assert!(!links.contains("test-session") && !links.contains("test password"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_count_only_import_accepts_the_configured_bearer_and_does_not_guess_an_event_id() {
    let dir = tempfile::tempdir().unwrap();
    let (account, message, cancelled) = seed_invites(dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = stand_in(listener, &[("200 OK", "", r#"{"created":1,"skipped":0}"#)]);
    let config = json!({
        "mode": "http", "base_url": url, "calendar_id": "office", "bearer_token": "configured-test-session",
    });
    fs::write(dir.path().join(CALENDAR_BRIDGE_FILE), config.to_string()).unwrap();
    let host = host(dir.path()).await;
    let engine = host.engine();
    engine
        .execute(Command::SetSecurityPolicy {
            account,
            policy: SecurityPolicy { organization_domains: vec!["other.example".into()], ..SecurityPolicy::default() },
        })
        .await
        .unwrap();
    let answer =
        engine.execute(Command::RespondToInvitation { account, message, response: RsvpResponse::Accepted }).await;
    assert!(
        matches!(answer, Ok(CommandResult::InvitationAnswered { calendar: CalendarSync::Synced, .. })),
        "{answer:?}"
    );
    let requests = calls.join().unwrap();
    assert_eq!(requests[0].line, "POST /api/v1/calendars/office/import HTTP/1.1");
    assert_eq!(requests[0].header("authorization"), Some("Bearer configured-test-session"));
    assert!(!dir.path().join("calendar-links.json").exists());
    assert_eq!(
        engine.execute(Command::RemoveCancelledEvent { account, message: cancelled }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::CalendarBridge })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn pending_approval_keeps_rsvp_mail_but_makes_no_http_request() {
    let dir = tempfile::tempdir().unwrap();
    let (account, message, cancelled) = seed_invites(dir.path());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let config = json!({"mode": "http", "base_url": format!("http://{}", listener.local_addr().unwrap())});
    fs::write(dir.path().join(CALENDAR_BRIDGE_FILE), config.to_string()).unwrap();
    let host = host(dir.path()).await;
    let engine = host.engine();
    let answer =
        engine.execute(Command::RespondToInvitation { account, message, response: RsvpResponse::Declined }).await;
    assert!(matches!(
        answer,
        Ok(CommandResult::InvitationAnswered { calendar: CalendarSync::Failed {
            error: ErrorCode::InvalidTransition { from, .. },
        }, .. }) if from == "pending_approval"
    ));
    assert!(
        matches!(engine.query(Query::Outbox { account }).await.unwrap(), QueryResult::Outbox { items } if items.len() == 1)
    );
    assert!(matches!(
        engine.execute(Command::RemoveCancelledEvent { account, message: cancelled }).await,
        Err(ErrorCode::InvalidTransition { from, .. }) if from == "pending_approval"
    ));
    listener.set_nonblocking(true).unwrap();
    assert!(matches!(listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock));
    assert!(!dir.path().join("calendar-links.json").exists());
}
