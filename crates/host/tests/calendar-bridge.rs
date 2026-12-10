//! Configured and missing VietCalendar handoffs through the real host and engine.
#![allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]

use std::{fs, path::Path, sync::Arc};

use serde_json::{Value, json};
use vietmail_core_types::{ErrorCode, ItipMethod, MessageId, PartStat, RequiredCapability, RsvpResponse, UtcTimestamp};
use vietmail_engine::{CalendarSync, Command, CommandResult, Query, QueryResult};
use vietmail_host::seed::{MemorySecrets, Seed, SeedMessage};
use vietmail_host::{CALENDAR_BRIDGE_FILE, Host, HostOptions};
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
