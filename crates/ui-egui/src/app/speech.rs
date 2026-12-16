use std::time::{Duration, Instant};

use eframe::egui;
use vietmail_core_types::{
    AccountId, DictationEvent, DraftId, ErrorCode, ImmersiveReaderDocument, MessageId, ReadAloudStatus,
    RequiredCapability, SpeechLocale, SpeechRate,
};
use vietmail_engine::{Command, Query};

use super::{DesktopApp, Tag};
use crate::bridge::Done;
use crate::compose::DictationSession;
use crate::icons::{self, Icon};
use crate::texts;
use crate::theme::{self, Palette};
use crate::widgets;

const POLL_INTERVAL: Duration = Duration::from_millis(120);

#[derive(Default)]
pub(super) struct SpeechUi {
    pub(super) dictation: Option<DictationSession>,
    /// Windows said it has no recognizer for the dictation language (Vietnamese): the menu item
    /// is greyed out for the rest of the session.
    pub(super) no_recognizer: bool,
    reader: Option<Reader>,
    last_poll: Option<Instant>,
}

struct Reader {
    account: AccountId,
    message: MessageId,
    title: String,
    document: ImmersiveReaderDocument,
    rate: f64,
    status: ReadAloudStatus,
    pending: bool,
    closing: bool,
}

impl DesktopApp {
    pub(super) fn start_dictation(&mut self) {
        let Some(compose) = &self.compose else { return };
        let session = self.speech.dictation.get_or_insert_with(|| DictationSession::new(compose));
        if session.draft != compose.draft {
            return;
        }
        session.pending = true;
        self.command(Tag::DictationStarted(compose.draft), Command::StartDictation { locale: SpeechLocale::default() });
    }

    pub(super) fn pause_dictation(&mut self) {
        let Some(session) = &mut self.speech.dictation else { return };
        session.pending = true;
        let draft = session.draft;
        self.command(Tag::DictationPaused(draft), Command::PauseDictation);
    }

    pub(super) fn stop_dictation(&mut self) {
        let Some(session) = &mut self.speech.dictation else { return };
        session.pending = true;
        let draft = session.draft;
        self.command(Tag::DictationStopped(draft), Command::StopDictation);
    }

    pub(super) fn dictation_ready(&mut self, draft: DraftId, paused: bool) {
        if let Some(session) = self.speech.dictation.as_mut().filter(|s| s.draft == draft) {
            session.pending = false;
            session.paused = paused;
            session.preview = None;
        }
    }

    pub(super) fn dictation_ended(&mut self, draft: DraftId) {
        if self.speech.dictation.as_ref().is_some_and(|s| s.draft == draft) {
            self.speech.dictation = None;
        }
    }

    pub(super) fn dictation_error(&mut self, draft: DraftId, error: &ErrorCode) {
        self.dictation_ended(draft);
        if matches!(error, ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition }) {
            self.speech.no_recognizer = true;
        }
        self.toast(texts::error(error), true);
    }

    pub(super) fn dictation_events(&mut self, draft: DraftId, events: Vec<DictationEvent>) {
        let Some(session) = self.speech.dictation.as_mut().filter(|s| s.draft == draft) else { return };
        session.polling = false;
        let Some(compose) = self.compose.as_mut().filter(|c| c.draft == draft) else { return };
        if session.paused {
            return;
        }
        for event in events {
            match event {
                DictationEvent::Chunk { chunk } => {
                    if let Err(error) = session.apply(compose, &chunk) {
                        self.stop_dictation();
                        self.toast(texts::error(&error), true);
                        break;
                    }
                }
                DictationEvent::ClearInterim => session.preview = None,
                DictationEvent::Stopped => {
                    self.dictation_ended(draft);
                    break;
                }
                DictationEvent::Error { error } => {
                    self.dictation_error(draft, &error);
                    break;
                }
            }
        }
    }

    pub(super) fn open_immersive_reader(
        &mut self,
        account: AccountId,
        message: MessageId,
        document: ImmersiveReaderDocument,
    ) {
        if self.account != Some(account) || !self.open.contains(&message) || self.speech.reader.is_some() {
            return;
        }
        let title = self.records.get(&message).map(|r| r.subject.clone()).unwrap_or_default();
        self.speech.reader = Some(Reader {
            account,
            message,
            title,
            document,
            rate: SpeechRate::default().get(),
            status: ReadAloudStatus::Idle,
            pending: false,
            closing: false,
        });
    }

    pub(super) fn update_read_aloud(&mut self, status: ReadAloudStatus) {
        if let Some(reader) = &mut self.speech.reader {
            reader.status = status;
            reader.pending = false;
        }
    }

    pub(super) fn read_aloud_error(&mut self, error: &ErrorCode) {
        self.update_read_aloud(ReadAloudStatus::Idle);
        self.toast(texts::error(error), true);
    }

    pub(super) fn show_speech(&mut self, ctx: &egui::Context) {
        if self
            .speech
            .dictation
            .as_ref()
            .is_some_and(|s| !s.pending && !s.polling && self.compose.as_ref().is_none_or(|c| c.draft != s.draft))
        {
            self.stop_dictation();
        }
        if let Some(reader) = &mut self.speech.reader {
            let command = reader.show(ctx);
            if reader.closing && !reader.pending && reader.status == ReadAloudStatus::Idle {
                self.speech.reader = None;
            } else if let Some(command) = command {
                reader.pending = true;
                self.bridge.run(Tag::ReadAloud, move |host| async move {
                    let engine = host.engine();
                    engine.execute(command).await?;
                    engine.query(Query::ReadAloudStatus).await.map(Done::Query)
                });
            }
        }
        let live_dictation = self.speech.dictation.as_ref().is_some_and(|s| !s.paused && !s.pending);
        let live_playback = self.speech.reader.as_ref().is_some_and(|r| r.status == ReadAloudStatus::Speaking);
        if !live_dictation && !live_playback {
            return;
        }
        ctx.request_repaint_after(POLL_INTERVAL);
        if self.speech.last_poll.is_some_and(|last| last.elapsed() < POLL_INTERVAL) {
            return;
        }
        self.speech.last_poll = Some(Instant::now());
        if live_dictation
            && let Some(session) = &mut self.speech.dictation
            && !session.polling
        {
            session.polling = true;
            let draft = session.draft;
            self.command(Tag::DictationPoll(draft), Command::PollDictation);
        }
        if live_playback
            && let Some(reader) = &mut self.speech.reader
            && !reader.pending
        {
            reader.pending = true;
            self.query(Tag::ReadAloud, Query::ReadAloudStatus);
        }
    }
}

impl Reader {
    fn show(&mut self, ctx: &egui::Context) -> Option<Command> {
        if self.closing {
            return (!self.pending && self.status != ReadAloudStatus::Idle).then_some(Command::StopReadAloud);
        }
        let mut command = None;
        let response = egui::Modal::new(egui::Id::unique("immersive-reader")).show(ctx, |ui| {
            let viewport = ctx.content_rect();
            ui.set_width((viewport.width() - 48.0).clamp(240.0, 720.0));
            let p = Palette::get(ui);
            ui.horizontal(|ui| {
                icons::show(ui, Icon::BookOpen, 20.0, p.brand);
                ui.label(theme::bold("Đọc tập trung", 18.0).color(p.heading));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, "Đóng", 30.0).clicked() {
                        self.closing = true;
                    }
                });
            });
            if !self.title.is_empty() {
                ui.add(egui::Label::new(theme::bold(&self.title, theme::SIZE_BODY).color(p.fg)).wrap());
            }
            ui.add_space(4.0);
            let config = &mut self.document.config;
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::Slider::new(&mut config.font_scale_percent, 75..=250).suffix("%").text("Cỡ chữ"));
                ui.add(egui::Slider::new(&mut config.line_spacing_percent, 100..=220).suffix("%").text("Giãn dòng"));
            });
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!self.pending, |ui| {
                    ui.add_enabled(
                        self.status == ReadAloudStatus::Idle,
                        egui::Slider::new(&mut self.rate, SpeechRate::MIN..=SpeechRate::MAX)
                            .step_by(0.05)
                            .suffix("×")
                            .text("Tốc độ"),
                    );
                    let (label, control) = match self.status {
                        ReadAloudStatus::Idle => (
                            "Đọc to",
                            SpeechRate::new(self.rate).ok().map(|rate| Command::StartReadAloud {
                                account: self.account,
                                message: self.message,
                                locale: SpeechLocale::default(),
                                rate,
                            }),
                        ),
                        ReadAloudStatus::Speaking => ("Tạm dừng", Some(Command::PauseReadAloud)),
                        ReadAloudStatus::Paused => ("Tiếp tục", Some(Command::ResumeReadAloud)),
                    };
                    if ui.add_enabled(!self.document.text.is_empty(), egui::Button::new(label)).clicked() {
                        command = control;
                    }
                    if self.status != ReadAloudStatus::Idle && ui.button("Dừng").clicked() {
                        command = Some(Command::StopReadAloud);
                    }
                });
            });
            ui.separator();
            egui::ScrollArea::vertical().max_height((viewport.height() - 200.0).max(120.0)).show(ui, |ui| {
                let mut font_id = egui::TextStyle::Body.resolve(ui.style());
                font_id.size *= f32::from(config.font_scale_percent) / 100.0;
                let line_height = font_id.size * f32::from(config.line_spacing_percent) / 100.0;
                let mut job = egui::text::LayoutJob::default();
                job.append(
                    &self.document.text,
                    0.0,
                    egui::TextFormat {
                        font_id,
                        line_height: Some(line_height),
                        color: ui.visuals().text_color(),
                        ..Default::default()
                    },
                );
                ui.add(egui::Label::new(job).selectable(true).wrap());
            });
        });
        self.closing |= response.should_close();
        if self.closing {
            (!self.pending && self.status != ReadAloudStatus::Idle).then_some(Command::StopReadAloud)
        } else {
            command
        }
    }
}
