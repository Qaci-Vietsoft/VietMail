//! The OS-native speech scenarios through the normal engine facade.
#![allow(clippy::indexing_slicing, clippy::panic, clippy::unwrap_used)]

mod support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use support::{Adapters, FakeServer, Flavor, Harness, T0};
use vietmail_core_types::{
    DictationChunk, DictationEvent, DictationTarget, ErrorCode, MailboxRole, ReadAloudStatus, RequiredCapability,
    SpeechLocale, SpeechRate, UtcTimestamp,
};
use vietmail_engine::{Command, CommandResult, DraftContent, DraftKind, Query, QueryResult};
use vietmail_ports::SpeechEngine;

const ME: &str = "an@company.edu.vn";

#[derive(Default)]
struct RecordingSpeech {
    recognition: Mutex<Recognition>,
    playback: Mutex<Playback>,
}

#[derive(Default)]
struct Recognition {
    locale: Option<SpeechLocale>,
    error: Option<ErrorCode>,
    events: Vec<DictationEvent>,
}

#[derive(Default)]
struct Playback {
    requested: Option<(String, SpeechLocale, SpeechRate)>,
    status: ReadAloudStatus,
}

impl SpeechEngine for RecordingSpeech {
    fn speak(&self, text: &str, locale: &SpeechLocale, rate: SpeechRate) -> Result<(), ErrorCode> {
        let mut playback = self.playback.lock().unwrap();
        playback.requested = Some((text.into(), locale.clone(), rate));
        playback.status = ReadAloudStatus::Speaking;
        Ok(())
    }

    fn pause_speaking(&self) -> Result<(), ErrorCode> {
        self.playback.lock().unwrap().status = ReadAloudStatus::Paused;
        Ok(())
    }

    fn resume_speaking(&self) -> Result<(), ErrorCode> {
        self.playback.lock().unwrap().status = ReadAloudStatus::Speaking;
        Ok(())
    }

    fn stop_speaking(&self) -> Result<(), ErrorCode> {
        self.playback.lock().unwrap().status = ReadAloudStatus::Idle;
        Ok(())
    }

    fn read_aloud_status(&self) -> Result<ReadAloudStatus, ErrorCode> {
        Ok(self.playback.lock().unwrap().status)
    }

    fn start_dictation(&self, locale: &SpeechLocale) -> Result<(), ErrorCode> {
        let mut recognition = self.recognition.lock().unwrap();
        if let Some(error) = &recognition.error {
            return Err(error.clone());
        }
        recognition.locale = Some(locale.clone());
        Ok(())
    }

    fn pause_dictation(&self) -> Result<(), ErrorCode> {
        Ok(())
    }

    fn stop_dictation(&self) -> Result<(), ErrorCode> {
        self.recognition.lock().unwrap().events.push(DictationEvent::Stopped);
        Ok(())
    }

    fn poll_dictation(&self) -> Result<Vec<DictationEvent>, ErrorCode> {
        Ok(std::mem::take(&mut self.recognition.lock().unwrap().events))
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn vietnamese_dictation_preserves_the_draft_and_reports_os_failures() {
    let speech = Arc::new(RecordingSpeech::default());
    let harness = Harness::with_adapters(Adapters { speech: Some(speech.clone()), ..Adapters::default() });
    let server = FakeServer::new(Flavor::Jmap, ME);
    let account = harness.add(ME, Flavor::Jmap.provider(), &server).await;
    harness.sync(account).await;
    let CommandResult::Draft { draft } = harness.exec(Command::CreateDraft { account, kind: DraftKind::New }).await
    else {
        panic!("expected a draft");
    };
    let draft = draft.id;
    let mut content = DraftContent { subject: "Thư cũ".into(), text: "Gửi anh".into(), ..DraftContent::default() };
    harness.exec(Command::UpdateDraft { account, draft, content: content.clone() }).await;

    let locale = SpeechLocale::default();
    assert_eq!(locale.0, "vi-VN");
    let start = Command::StartDictation { locale: locale.clone() };
    harness.exec(start.clone()).await;
    assert_eq!(speech.recognition.lock().unwrap().locale.as_ref(), Some(&locale));
    speech.recognition.lock().unwrap().events.extend([
        DictationEvent::Chunk { chunk: DictationChunk { text: "tô".into(), is_final: false } },
        DictationEvent::Chunk { chunk: DictationChunk { text: "tôi ".into(), is_final: true } },
    ]);
    let CommandResult::DictationEvents { events } = harness.exec(Command::PollDictation).await else {
        panic!("expected recognition events");
    };
    assert_eq!(events.len(), 2);
    for event in events {
        let DictationEvent::Chunk { chunk } = event else { panic!("expected recognition chunk") };
        let CommandResult::DictationApplied { text, cursor_char } = harness
            .exec(Command::ApplyDictation {
                account,
                draft,
                target: DictationTarget::Body,
                cursor_char: 4,
                text: chunk.text,
                is_final: chunk.is_final,
            })
            .await
        else {
            panic!("expected the dictation editor buffer");
        };
        if chunk.is_final {
            assert_eq!((text.as_str(), cursor_char), ("Gửi tôi anh", 8));
            content.text = text;
            harness.exec(Command::UpdateDraft { account, draft, content: content.clone() }).await;
        } else {
            assert_eq!((text.as_str(), cursor_char), ("Gửi tôanh", 4));
            let QueryResult::Draft { draft: Some(stored) } = harness.query(Query::Draft { account, draft }).await
            else {
                panic!("expected the unchanged draft");
            };
            assert_eq!(stored.content.text, "Gửi anh");
        }
    }

    assert_eq!(
        harness
            .exec(Command::ApplyDictation {
                account,
                draft,
                target: DictationTarget::Subject,
                cursor_char: 4,
                text: "mới và ".into(),
                is_final: true,
            })
            .await,
        CommandResult::DictationApplied { text: "Thư mới và cũ".into(), cursor_char: 11 },
    );
    let QueryResult::Draft { draft: Some(stored) } = harness.query(Query::Draft { account, draft }).await else {
        panic!("expected the finalized draft");
    };
    assert_eq!(stored.content.text, "Gửi tôi anh");
    harness.exec(Command::PauseDictation).await;
    harness.exec(Command::StopDictation).await;
    assert_eq!(
        harness.exec(Command::PollDictation).await,
        CommandResult::DictationEvents { events: vec![DictationEvent::Stopped] },
    );

    for error in [
        ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition },
        ErrorCode::MicrophonePermissionDenied,
    ] {
        speech.recognition.lock().unwrap().error = Some(error.clone());
        let result = tokio::time::timeout(Duration::from_secs(1), harness.try_exec(start.clone())).await.unwrap();
        assert_eq!(result, Err(error));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn read_aloud_receives_the_same_clean_vietnamese_text_as_the_immersive_reader() {
    let speech = Arc::new(RecordingSpeech::default());
    let harness = Harness::with_adapters(Adapters { speech: Some(speech.clone()), ..Adapters::default() });
    let server = FakeServer::new(Flavor::Jmap, ME);
    let account = harness.add(ME, Flavor::Jmap.provider(), &server).await;
    let raw = format!(
        "From: thanh@example.vn\r\nTo: {ME}\r\nSubject: Bao cao\r\nMessage-ID: <speech@example.vn>\r\n\
         MIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n\
         <script>hiddenScript()</script><style>.hidden-css{{color:red}}</style>\
         <p>Báo cáo <strong>tháng này</strong></p>\
         <p>Mời xem <a href=\"https://example.vn/private\">chi tiết</a>.</p>"
    );
    server.deliver(raw.into_bytes(), &["Inbox"], UtcTimestamp::from_millis(T0));
    harness.sync(account).await;
    let message = harness.by_subject(account, harness.role(account, MailboxRole::Inbox), "Bao cao").id;
    harness.exec(Command::LoadBody { account, message }).await;

    let QueryResult::ImmersiveReader { document } = harness.query(Query::ImmersiveReader { account, message }).await
    else {
        panic!("expected immersive reading");
    };
    assert_eq!(document.text, "Báo cáo tháng này\nMời xem chi tiết.");
    let rate = SpeechRate::new(1.25).unwrap();
    let locale = SpeechLocale::default();
    let command = Command::StartReadAloud { account, message, locale: locale.clone(), rate };
    let wire = serde_json::to_value(&command).unwrap();
    assert_eq!(wire.get("rate"), Some(&serde_json::json!(1.25)));
    assert!(
        serde_json::from_value::<Command>(serde_json::json!({
            "command": "start_read_aloud", "account": account, "message": message, "rate": 2.1,
        }))
        .is_err()
    );
    for (command, status) in [
        (command, ReadAloudStatus::Speaking),
        (Command::PauseReadAloud, ReadAloudStatus::Paused),
        (Command::ResumeReadAloud, ReadAloudStatus::Speaking),
        (Command::StopReadAloud, ReadAloudStatus::Idle),
    ] {
        let result = tokio::time::timeout(Duration::from_secs(1), harness.try_exec(command)).await.unwrap();
        assert_eq!(result, Ok(CommandResult::Done));
        assert_eq!(harness.query(Query::ReadAloudStatus).await, QueryResult::ReadAloudStatus { status });
    }
    assert_eq!(speech.playback.lock().unwrap().requested, Some((document.text, locale, rate)));
}
