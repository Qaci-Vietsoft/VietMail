//! suite-integrations › meeting invitations (iMIP / `.ics`) with the `VietCalendar` hand-off, and
//! the safe hand-off of office attachments to the VietSoft Suite applications, through the
//! engine facade.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use support::{Adapters, FakeServer, Flavor, HOUR_MS, Harness, T0};
use vietmail_core_types::{
    AccountId, AttachmentBlockReason, ErrorCode, ItipMethod, MailboxRole, MessageId, PartStat, RequiredCapability,
    RsvpResponse, SafeFileName, SuiteApp, UtcTimestamp,
};
use vietmail_engine::{
    CalendarSync, Command, CommandResult, InvitationApproval, InvitationView, MessageView, Query, QueryResult,
};
use vietmail_mime_codec::{ParseLimits, calendar_parts};
use vietmail_model::ical::parse_calendar;
use vietmail_ports::{AttachmentFileWriter, CalendarAction, CalendarBridge, CalendarHandoff, SuiteAppLauncher};

const ME: &str = "an@company.edu.vn";
const COLLEAGUE: &str = "binh@company.edu.vn";

#[derive(Default)]
struct RecordingBridge(Mutex<Vec<CalendarHandoff>>);

impl CalendarBridge for RecordingBridge {
    fn deliver(&self, handoff: &CalendarHandoff) -> Result<(), ErrorCode> {
        self.0.lock().unwrap().push(handoff.clone());
        Ok(())
    }
}

/// Writes into `dir` (created on demand) and records every call.
#[derive(Default)]
struct RecordingWriter(Mutex<Vec<(PathBuf, String)>>);

impl AttachmentFileWriter for RecordingWriter {
    fn write_attachment(&self, dir: &Path, name: &SafeFileName, bytes: &[u8]) -> Result<PathBuf, ErrorCode> {
        std::fs::create_dir_all(dir).unwrap();
        let path = dir.join(name.as_str());
        std::fs::write(&path, bytes).unwrap();
        self.0.lock().unwrap().push((dir.to_path_buf(), name.as_str().to_owned()));
        Ok(path)
    }
}

struct FakeLauncher {
    installed: Vec<SuiteApp>,
    opened: Mutex<Vec<(SuiteApp, PathBuf)>>,
}

impl SuiteAppLauncher for FakeLauncher {
    fn is_installed(&self, app: SuiteApp) -> bool {
        self.installed.contains(&app)
    }

    fn open(&self, app: SuiteApp, path: &Path) -> Result<(), ErrorCode> {
        self.opened.lock().unwrap().push((app, path.to_path_buf()));
        Ok(())
    }
}

fn at(ms: i64) -> UtcTimestamp {
    UtcTimestamp::from_millis(ms)
}

fn ics(method: &str, organizer: &str, uid: &str) -> String {
    format!(
        "BEGIN:VCALENDAR\r\nMETHOD:{method}\r\nPRODID:Microsoft Exchange Server 2010\r\nVERSION:2.0\r\n\
BEGIN:VTIMEZONE\r\nTZID:SE Asia Standard Time\r\nBEGIN:STANDARD\r\nDTSTART:16010101T000000\r\n\
TZOFFSETFROM:+0700\r\nTZOFFSETTO:+0700\r\nEND:STANDARD\r\nEND:VTIMEZONE\r\n\
BEGIN:VEVENT\r\nORGANIZER;CN=\"Người tổ chức\":mailto:{organizer}\r\n\
ATTENDEE;PARTSTAT=NEEDS-ACTION;RSVP=TRUE;CN=An:mailto:{ME}\r\n\
UID:{uid}\r\nSEQUENCE:0\r\nSUMMARY;LANGUAGE=vi-VN:Họp Sprint 12\r\nLOCATION:Phòng họp 3\r\n\
DTSTART;TZID=SE Asia Standard Time:20261210T140000\r\nDTEND;TZID=SE Asia Standard Time:20261210T150000\r\n\
END:VEVENT\r\nEND:VCALENDAR\r\n"
    )
}

/// An Outlook-style invitation: text, plus the calendar as an alternative.
fn invitation_mail(from: &str, subject: &str, calendar: &str, method: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{}@x>\r\n\
Date: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\n\
Content-Type: multipart/alternative; boundary=\"A\"\r\n\r\n\
--A\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nMời mọi người họp.\r\n\
--A\r\nContent-Type: text/calendar; charset=utf-8; method={method}\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{calendar}\r\n--A--\r\n",
        subject.replace(' ', "-")
    )
    .into_bytes()
}

/// A plain message with `.ics`-named attachments (base64).
fn mail_with_files(from: &str, subject: &str, files: &[(&str, &str, Vec<u8>)]) -> Vec<u8> {
    use base64::Engine as _;
    let mut out = format!(
        "From: {from}\r\nTo: {ME}\r\nSubject: {subject}\r\nMessage-ID: <{}@x>\r\n\
Date: Tue, 8 Dec 2026 08:00:00 +0700\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"M\"\r\n\r\n\
--M\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nGửi anh tài liệu.\r\n",
        subject.replace(' ', "-")
    );
    for (name, ctype, data) in files {
        out.push_str(&format!(
            "--M\r\nContent-Type: {ctype}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\
Content-Transfer-Encoding: base64\r\n\r\n{}\r\n",
            base64::engine::general_purpose::STANDARD.encode(data)
        ));
    }
    out.push_str("--M--\r\n");
    out.into_bytes()
}

/// A minimal stored ZIP with one entry (local header + central directory + end record).
fn zip_with(entry: &str) -> Vec<u8> {
    let name = entry.as_bytes();
    let n = u16::try_from(name.len()).unwrap().to_le_bytes();
    let mut z = Vec::new();
    z.extend_from_slice(b"PK\x03\x04\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    z.extend_from_slice(&[0; 12]);
    z.extend_from_slice(&n);
    z.extend_from_slice(&[0, 0]);
    z.extend_from_slice(name);
    let cd = z.len();
    z.extend_from_slice(b"PK\x01\x02\x14\x00\x14\x00\x00\x00\x00\x00\x00\x00\x00\x00");
    z.extend_from_slice(&[0; 12]);
    z.extend_from_slice(&n);
    z.extend_from_slice(&[0; 16]);
    z.extend_from_slice(name);
    let cd_len = u32::try_from(z.len() - cd).unwrap().to_le_bytes();
    z.extend_from_slice(b"PK\x05\x06\x00\x00\x00\x00\x01\x00\x01\x00");
    z.extend_from_slice(&cd_len);
    z.extend_from_slice(&u32::try_from(cd).unwrap().to_le_bytes());
    z.extend_from_slice(&[0, 0]);
    z
}

async fn account(h: &Harness) -> (Arc<FakeServer>, AccountId) {
    let server = FakeServer::new(Flavor::Jmap, ME);
    let a = h.add(ME, Flavor::Jmap.provider(), &server).await;
    (server, a)
}

async fn read(h: &Harness, account: AccountId, message: MessageId) -> MessageView {
    match h.exec(Command::ReadMessage { account, message }).await {
        CommandResult::Reading { view } => *view,
        other => panic!("{other:?}"),
    }
}

fn inbox_message(h: &Harness, a: AccountId, subject: &str) -> MessageId {
    h.by_subject(a, h.role(a, MailboxRole::Inbox), subject).id
}

async fn invitation(h: &Harness, a: AccountId, subject: &str) -> Option<InvitationView> {
    read(h, a, inbox_message(h, a, subject)).await.invitation
}

/// suite-integrations › Nhận lời mời họp từ đồng nghiệp và chấp nhận đồng bộ sang VietCalendar.
#[tokio::test(flavor = "multi_thread")]
async fn colleague_invitation_is_accepted_by_imip_reply_and_handed_to_vietcalendar() {
    let bridge = Arc::new(RecordingBridge::default());
    let h = Harness::with_adapters(Adapters { calendar_bridge: Some(bridge.clone()), ..Adapters::default() });
    let (server, a) = account(&h).await;
    let colleague = format!("Trần Bình <{COLLEAGUE}>");
    server.deliver(invitation_mail(&colleague, "Hop Sprint 12", &ics("REQUEST", COLLEAGUE, "sprint-12"), "REQUEST"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;

    let message = inbox_message(&h, a, "Hop Sprint 12");
    let view = read(&h, a, message).await;
    let inv = view.invitation.expect("invitation extracted");
    assert_eq!(inv.method, ItipMethod::Request);
    assert_eq!(inv.approval, InvitationApproval::Trusted, "a colleague inside the organisation");
    assert!(inv.can_respond);
    assert_eq!(inv.my_status, Some(PartStat::NeedsAction));
    assert_eq!(inv.answered, None);
    assert_eq!(inv.event.summary, "Họp Sprint 12");
    assert_eq!(inv.event.location.as_deref(), Some("Phòng họp 3"));
    // 14:00–15:00 ICT = 07:00–08:00 UTC on 2026-12-10.
    assert_eq!(inv.event.start.utc.map(UtcTimestamp::to_rfc3339).as_deref(), Some("2026-12-10T07:00:00Z"));
    assert_eq!(inv.event.end.and_then(|e| e.utc).map(UtcTimestamp::to_rfc3339).as_deref(), Some("2026-12-10T08:00:00Z"));
    assert!(bridge.0.lock().unwrap().is_empty(), "reading never puts anything on the calendar");

    let CommandResult::InvitationAnswered { item, calendar } =
        h.exec(Command::RespondToInvitation { account: a, message, response: RsvpResponse::Accepted }).await
    else {
        panic!()
    };
    assert_eq!(calendar, CalendarSync::Synced);
    assert_eq!(item.recipients.iter().map(|r| r.addr.as_str()).collect::<Vec<_>>(), [COLLEAGUE]);

    h.exec(Command::ProcessOutbox { account: a }).await;
    let submitted = server.st().submitted.clone();
    assert_eq!(submitted.len(), 1);
    let raw = &submitted[0].raw;
    let text = String::from_utf8_lossy(raw);
    assert!(text.contains("text/calendar; method=\"REPLY\""), "{text}");
    assert!(text.contains("multipart/alternative"), "{text}");
    let parts = calendar_parts(raw, &ParseLimits::default());
    let reply = parse_calendar(&parts[0]).unwrap();
    assert_eq!(reply.method, Some(ItipMethod::Reply));
    let event = &reply.events[0];
    assert_eq!(event.uid, "sprint-12");
    assert_eq!(event.organizer.as_ref().unwrap().addr, COLLEAGUE);
    assert_eq!(event.attendees.len(), 1);
    assert_eq!((event.attendees[0].address.addr.as_str(), event.attendees[0].partstat), (ME, PartStat::Accepted));

    let handed = bridge.0.lock().unwrap().clone();
    assert_eq!(handed.len(), 1);
    assert_eq!(handed[0].account, a);
    assert_eq!(handed[0].action, CalendarAction::Respond { response: RsvpResponse::Accepted });
    assert_eq!(handed[0].event.uid, "sprint-12");
    assert_eq!(handed[0].event.attendees[0].partstat, PartStat::Accepted);

    assert_eq!(read(&h, a, message).await.invitation.unwrap().answered, Some(RsvpResponse::Accepted));
}

/// suite-integrations › Chặn tự động thêm vào lịch đối với lời mời từ người lạ hoặc tệp .ics độc hại.
#[tokio::test(flavor = "multi_thread")]
async fn stranger_invitations_wait_for_approval_and_bad_ics_files_are_ignored() {
    let bridge = Arc::new(RecordingBridge::default());
    let h = Harness::with_adapters(Adapters { calendar_bridge: Some(bridge.clone()), ..Adapters::default() });
    let (server, a) = account(&h).await;
    let stranger = "stranger@unknown-events.example";
    server.deliver(invitation_mail(stranger, "Webinar mien phi", &ics("REQUEST", stranger, "w-1"), "REQUEST"), &["Inbox"], at(T0 - 3 * HOUR_MS));
    // A partner outside the organisation the user already wrote to is not a stranger.
    let partner = "lan@partner.example";
    server.deliver(
        support::mail(ME, partner, "Bao gia", "sent-1@company.edu.vn", "Gửi chị báo giá."),
        &["Sent"],
        at(T0 - 5 * HOUR_MS),
    );
    server.deliver(invitation_mail(partner, "Hop doi tac", &ics("REQUEST", partner, "p-1"), "REQUEST"), &["Inbox"], at(T0 - 2 * HOUR_MS));
    // An internal organiser, but the message itself fails the sender checks (external From).
    server.deliver(invitation_mail(stranger, "Hop gia mao", &ics("REQUEST", COLLEAGUE, "f-1"), "REQUEST"), &["Inbox"], at(T0 - 2 * HOUR_MS));
    let oversize = format!("{}X-PAD:{}\r\n", ics("REQUEST", stranger, "big").trim_end_matches("END:VCALENDAR\r\n"), "a".repeat(1024 * 1024));
    server.deliver(
        mail_with_files(stranger, "Lich lon", &[("lich.ics", "text/calendar", format!("{oversize}END:VCALENDAR\r\n").into_bytes())]),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    server.deliver(
        mail_with_files(stranger, "Lich hong", &[("hong.ics", "application/ics", b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:x\r\n".to_vec())]),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    h.sync(a).await;

    let inv = invitation(&h, a, "Webinar mien phi").await.expect("still shown");
    assert_eq!(inv.approval, InvitationApproval::PendingApproval);
    assert_eq!(invitation(&h, a, "Hop doi tac").await.unwrap().approval, InvitationApproval::Trusted);
    assert_eq!(invitation(&h, a, "Hop gia mao").await.unwrap().approval, InvitationApproval::PendingApproval);
    for subject in ["Lich lon", "Lich hong"] {
        let view = read(&h, a, inbox_message(&h, a, subject)).await;
        assert!(view.invitation.is_none(), "{subject}");
        assert!(!view.blocks.is_empty(), "{subject}: the message still displays");
    }
    assert!(bridge.0.lock().unwrap().is_empty(), "nothing reaches VietCalendar without an answer");

    // Declining is the user's explicit choice: the reply goes and the calendar is told.
    let message = inbox_message(&h, a, "Webinar mien phi");
    let CommandResult::InvitationAnswered { calendar, .. } =
        h.exec(Command::RespondToInvitation { account: a, message, response: RsvpResponse::Declined }).await
    else {
        panic!()
    };
    assert_eq!(calendar, CalendarSync::Synced);
    assert_eq!(bridge.0.lock().unwrap()[0].action, CalendarAction::Respond { response: RsvpResponse::Declined });
    // Not an invitation at all.
    assert_eq!(
        h.try_exec(Command::RespondToInvitation { account: a, message: inbox_message(&h, a, "Lich hong"), response: RsvpResponse::Accepted }).await,
        Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Calendar })
    );
}

/// Without `VietCalendar` the reply still goes; a cancellation is removed only through the bridge.
#[tokio::test(flavor = "multi_thread")]
async fn replies_go_without_vietcalendar_and_cancellations_need_the_bridge() {
    let h = Harness::new();
    let (server, a) = account(&h).await;
    server.deliver(invitation_mail(COLLEAGUE, "Hop A", &ics("REQUEST", COLLEAGUE, "a-1"), "REQUEST"), &["Inbox"], at(T0 - 2 * HOUR_MS));
    server.deliver(invitation_mail(COLLEAGUE, "Huy hop A", &ics("CANCEL", COLLEAGUE, "a-1"), "CANCEL"), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;

    let message = inbox_message(&h, a, "Hop A");
    let CommandResult::InvitationAnswered { calendar, .. } =
        h.exec(Command::RespondToInvitation { account: a, message, response: RsvpResponse::Tentative }).await
    else {
        panic!()
    };
    assert_eq!(calendar, CalendarSync::Missing);
    h.exec(Command::ProcessOutbox { account: a }).await;
    let parts = calendar_parts(&server.st().submitted[0].raw, &ParseLimits::default());
    assert_eq!(parse_calendar(&parts[0]).unwrap().events[0].attendees[0].partstat, PartStat::Tentative);

    let cancel = inbox_message(&h, a, "Huy hop A");
    let inv = invitation(&h, a, "Huy hop A").await.unwrap();
    assert_eq!((inv.method, inv.can_respond), (ItipMethod::Cancel, false));
    assert_eq!(
        h.try_exec(Command::RemoveCancelledEvent { account: a, message: cancel }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::CalendarBridge })
    );
    assert!(h.try_exec(Command::RespondToInvitation { account: a, message: cancel, response: RsvpResponse::Accepted }).await.is_err());

    let bridge = Arc::new(RecordingBridge::default());
    let h2 = Harness::with_adapters(Adapters { calendar_bridge: Some(bridge.clone()), ..Adapters::default() });
    let (server2, a2) = account(&h2).await;
    server2.deliver(invitation_mail(COLLEAGUE, "Huy hop A", &ics("CANCEL", COLLEAGUE, "a-1"), "CANCEL"), &["Inbox"], at(T0 - HOUR_MS));
    h2.sync(a2).await;
    h2.exec(Command::RemoveCancelledEvent { account: a2, message: inbox_message(&h2, a2, "Huy hop A") }).await;
    let handed = bridge.0.lock().unwrap().clone();
    assert_eq!((handed.len(), &handed[0].action, handed[0].event.uid.as_str()), (1, &CalendarAction::Cancel, "a-1"));
}

/// suite-integrations › Mở tệp báo cáo PDF và DOCX bằng VietPDF và VietWord kèm Mark-of-the-Web.
#[tokio::test(flavor = "multi_thread")]
async fn office_attachments_open_in_their_suite_app_after_the_safety_checks() {
    let writer = Arc::new(RecordingWriter::default());
    let launcher = Arc::new(FakeLauncher { installed: vec![SuiteApp::VietWord], opened: Mutex::default() });
    let h = Harness::with_adapters(Adapters {
        suite_launcher: Some(launcher.clone()),
        attachment_writer: Some(writer.clone()),
        ..Adapters::default()
    });
    let (server, a) = account(&h).await;
    let files = vec![
        ("hop_dong.docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", zip_with("word/document.xml")),
        ("huong_dan.pdf", "application/pdf", b"%PDF-1.7\n%...".to_vec()),
        ("bao_cao.docm", "application/octet-stream", zip_with("word/document.xml")),
        ("gia_mao.pdf", "application/pdf", zip_with("word/document.xml")),
        ("macro.docx", "application/octet-stream", zip_with("word/vbaProject.bin")),
        ("anh.png", "image/png", b"\x89PNG\r\n\x1A\n".to_vec()),
    ];
    server.deliver(mail_with_files(COLLEAGUE, "Tai lieu", &files), &["Inbox"], at(T0 - HOUR_MS));
    h.sync(a).await;
    let message = inbox_message(&h, a, "Tai lieu");
    read(&h, a, message).await;

    let QueryResult::Attachments { attachments } = h.query(Query::Attachments { account: a, message }).await else { panic!() };
    let summary: Vec<(&str, Option<SuiteApp>, Option<AttachmentBlockReason>)> =
        attachments.iter().map(|v| (v.name.as_str(), v.suite_app, v.blocked.clone())).collect();
    assert_eq!(
        summary,
        [
            ("hop_dong.docx", Some(SuiteApp::VietWord), None),
            ("huong_dan.pdf", Some(SuiteApp::VietPdf), None),
            ("bao_cao.docm", None, Some(AttachmentBlockReason::DangerousExtension { extension: "docm".into() })),
            ("gia_mao.pdf", None, Some(AttachmentBlockReason::ContentMismatch { extension: "pdf".into() })),
            ("macro.docx", None, Some(AttachmentBlockReason::MacroContent)),
            ("anh.png", None, None),
        ]
    );

    // The .docx: a MotW copy in the open folder, then VietWord.
    let CommandResult::OpenedFile { app, path } = h.exec(Command::OpenAttachment { account: a, message, index: 0 }).await else {
        panic!()
    };
    assert_eq!(app, SuiteApp::VietWord);
    let open_dir = h.dir.path().join("open");
    assert_eq!(path, open_dir.join("hop_dong.docx"));
    assert_eq!(std::fs::read(&path).unwrap(), files[0].2);
    assert_eq!(launcher.opened.lock().unwrap().clone(), [(SuiteApp::VietWord, path.clone())]);
    assert_eq!(writer.0.lock().unwrap().clone(), [(open_dir.clone(), "hop_dong.docx".to_owned())]);

    // VietPDF is not installed: a structured answer, nothing written, nothing started.
    assert_eq!(
        h.try_exec(Command::OpenAttachment { account: a, message, index: 1 }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteApp { app: SuiteApp::VietPdf } })
    );
    for (index, reason) in [
        (2, AttachmentBlockReason::DangerousExtension { extension: "docm".into() }),
        (3, AttachmentBlockReason::ContentMismatch { extension: "pdf".into() }),
        (4, AttachmentBlockReason::MacroContent),
    ] {
        assert_eq!(
            h.try_exec(Command::OpenAttachment { account: a, message, index }).await,
            Err(ErrorCode::DangerousAttachmentBlocked { reason })
        );
    }
    assert_eq!(
        h.try_exec(Command::OpenAttachment { account: a, message, index: 5 }).await,
        Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Attachment })
    );
    assert_eq!(
        h.try_exec(Command::OpenAttachment { account: a, message, index: 9 }).await,
        Err(ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Attachment })
    );
    assert_eq!(writer.0.lock().unwrap().len(), 1, "nothing else reached the disk");
    assert_eq!(launcher.opened.lock().unwrap().len(), 1);

    // Saving goes where the user chose, with the same writer (Mark-of-the-Web).
    let downloads = h.dir.path().join("Downloads");
    let CommandResult::SavedFile { path } =
        h.exec(Command::SaveAttachment { account: a, message, index: 1, dir: downloads.clone() }).await
    else {
        panic!()
    };
    assert_eq!(path, downloads.join("huong_dan.pdf"));

    // No launcher wired: opening is a missing capability.
    let bare = Harness::new();
    let (server2, a2) = account(&bare).await;
    server2.deliver(mail_with_files(COLLEAGUE, "Tai lieu", &files[..1]), &["Inbox"], at(T0 - HOUR_MS));
    bare.sync(a2).await;
    let m2 = inbox_message(&bare, a2, "Tai lieu");
    assert_eq!(
        bare.try_exec(Command::OpenAttachment { account: a2, message: m2, index: 0 }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::SuiteAppLauncher })
    );
    assert_eq!(
        bare.try_exec(Command::SaveAttachment { account: a2, message: m2, index: 0, dir: downloads }).await,
        Err(ErrorCode::CapabilityMissing { capability: RequiredCapability::AttachmentWriter })
    );
}

#[tokio::test]
async fn a_password_protected_archive_is_listed_but_never_written_or_launched() {
    let writer = Arc::new(RecordingWriter::default());
    let launcher = Arc::new(FakeLauncher { installed: vec![], opened: Mutex::default() });
    let h = Harness::with_adapters(Adapters {
        suite_launcher: Some(launcher.clone()),
        attachment_writer: Some(writer.clone()),
        ..Adapters::default()
    });
    let (server, account) = account(&h).await;
    let entry = "document.txt";
    let mut zip = zip_with(entry);
    const LOCAL_HEADER_LEN: usize = 30;
    zip[6] = 1;
    zip[LOCAL_HEADER_LEN + entry.len() + 8] = 1;
    server.deliver(
        mail_with_files(COLLEAGUE, "Locked archive", &[("tai_lieu.zip", "application/zip", zip)]),
        &["Inbox"],
        at(T0 - HOUR_MS),
    );
    h.sync(account).await;
    let message = inbox_message(&h, account, "Locked archive");
    read(&h, account, message).await;
    let QueryResult::Attachments { attachments } = h.query(Query::Attachments { account, message }).await else { panic!() };
    let reason = AttachmentBlockReason::PasswordProtectedArchive;
    assert_eq!(attachments.len(), 1);
    assert_eq!(attachments[0].blocked.as_ref(), Some(&reason));
    assert_eq!(
        h.try_exec(Command::OpenAttachment { account, message, index: 0 }).await,
        Err(ErrorCode::DangerousAttachmentBlocked { reason }),
    );
    assert!(writer.0.lock().unwrap().is_empty());
    assert!(launcher.opened.lock().unwrap().is_empty());
}
