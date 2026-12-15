//! The compose window: a draft's fields, the rich-text toolbar (format, link, table, picture,
//! emoji, spelling), signing / encryption, attachments, scheduled send, save / send / discard.
//! Toolbar entries carry line icons (no emoji in the chrome); the emoji picker only inserts
//! emoji into the message text.
//!
//! The window edits a copy of the draft's content; the engine sees it on save or send
//! ([`Command::UpdateDraft`]), so every rule (signature, missing-attachment reminder, outbox)
//! stays the engine's. Rich mode writes light markup ([`crate::rich`]) and sends its HTML.
//!
//! The account's signature is shown in its own field under the body: the engine appends it
//! after the `-- ` separator when the message is built. Leaving it untouched lets the engine
//! swap it for the new account's one when the sending account changes.

use std::time::{Duration, Instant};

use vietmail_core_types::{
    AccountId, DictationChunk, DictationTarget, DraftId, EmailAddress, ErrorCode, MessageId, UtcTimestamp,
};
use vietmail_engine::{
    Draft, DraftAttachment, DraftContent, SecureProtocol, SecurityOptions, SignatureBlock, insert_dictation,
};

use crate::icons::{self, Icon};
use crate::theme::{Palette, Tone};
use crate::widgets::{self, Kind};
use crate::{rich, texts};

/// Pause after the last edit before autosaving locally.
pub const AUTOSAVE_IDLE: Duration = Duration::from_secs(2);
/// Maximum continuous editing time before autosaving locally.
pub const AUTOSAVE_MAX_WAIT: Duration = Duration::from_secs(10);

/// Whether an autosave is due at `now`: the draft is dirty, no job is in flight, and either
/// typing stopped for at least [`AUTOSAVE_IDLE`] or continuous edits lasted at least
/// [`AUTOSAVE_MAX_WAIT`].
#[must_use]
pub fn autosave_due(
    now: Instant,
    first_dirty_at: Option<Instant>,
    last_edit_at: Option<Instant>,
    in_flight: bool,
) -> bool {
    if in_flight {
        return false;
    }
    let (Some(first), Some(last)) = (first_dirty_at, last_edit_at) else {
        return false;
    };
    now.saturating_duration_since(last) >= AUTOSAVE_IDLE || now.saturating_duration_since(first) >= AUTOSAVE_MAX_WAIT
}

/// Time remaining until [`autosave_due`] turns `true`, for `egui::Context::request_repaint_after`.
#[must_use]
pub fn autosave_wait(
    now: Instant,
    first_dirty_at: Option<Instant>,
    last_edit_at: Option<Instant>,
    in_flight: bool,
) -> Option<Duration> {
    if in_flight {
        return None;
    }
    let (Some(first), Some(last)) = (first_dirty_at, last_edit_at) else {
        return None;
    };
    let idle = AUTOSAVE_IDLE.saturating_sub(now.saturating_duration_since(last));
    let max = AUTOSAVE_MAX_WAIT.saturating_sub(now.saturating_duration_since(first));
    Some(idle.min(max))
}

/// What closing the compose window should do once pending work settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// Fresh draft still identical to when opened: silently discard it.
    Discard,
    /// Unsaved edits present: save with sync kick before closing.
    SaveAndClose,
    /// Already stored (or reopened untouched): close immediately.
    Close,
}

/// Pure decision for closing a draft window.
#[must_use]
pub const fn close_action(fresh: bool, untouched: bool, has_unsaved: bool) -> CloseAction {
    if fresh && untouched {
        CloseAction::Discard
    } else if has_unsaved {
        CloseAction::SaveAndClose
    } else {
        CloseAction::Close
    }
}

/// What the user asked of the compose window this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposeIntent {
    Save,
    /// `acknowledge`: send even though the text mentions a missing attachment.
    Send {
        acknowledge: bool,
    },
    /// Scheduled send.
    SendAt {
        at: UtcTimestamp,
    },
    Discard,
    /// Pick files (`images`: pictures only) and attach them.
    AttachFiles {
        images: bool,
    },
    CheckSalutation,
    SpellCheck,
    SaveTemplate,
    /// Large attachments to cloud links.
    ConvertToLinks,
    /// Send from another account.
    ChangeFrom {
        to: AccountId,
    },
    StartDictation,
    PauseDictation,
    StopDictation,
}

pub(crate) struct DictationSession {
    pub(crate) draft: DraftId,
    pub(crate) paused: bool,
    pub(crate) pending: bool,
    pub(crate) polling: bool,
    pub(crate) preview: Option<String>,
    target: DictationTarget,
    cursor: usize,
}

impl DictationSession {
    pub(crate) fn new(compose: &Compose) -> Self {
        let (target, cursor) = compose.caret.unwrap_or((DictationTarget::Body, compose.text.chars().count()));
        Self { draft: compose.draft, paused: false, pending: true, polling: false, preview: None, target, cursor }
    }

    pub(crate) fn apply(&mut self, compose: &mut Compose, chunk: &DictationChunk) -> Result<(), ErrorCode> {
        let original = match self.target {
            DictationTarget::Subject => &mut compose.subject,
            DictationTarget::Body => &mut compose.text,
        };
        let text = if self.target == DictationTarget::Subject {
            chunk.text.replace(['\r', '\n'], " ")
        } else {
            chunk.text.clone()
        };
        let (value, cursor) = insert_dictation(original, self.cursor, &text, chunk.is_final)?;
        if chunk.is_final {
            *original = value;
            self.cursor = cursor;
            compose.caret = Some((self.target, cursor));
            self.preview = None;
            compose.touch(Instant::now());
        } else {
            self.preview = Some(value);
        }
        Ok(())
    }
}

/// An open draft.
pub struct Compose {
    pub account: AccountId,
    pub draft: DraftId,
    /// The draft's row in Thư nháp, if created locally.
    pub(crate) message: Option<MessageId>,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub text: String,
    /// The signature's plain text, editable; empty sends no signature.
    pub signature: String,
    /// Kept as the engine made it (an untouched rich body keeps its HTML).
    base: DraftContent,
    pub attachments: Vec<DraftAttachment>,
    /// The engine's reminder, waiting for the user's answer.
    pub reminder: Option<String>,
    pub hint: Option<String>,
    pub busy: bool,
    pub by_agent: bool,
    /// Rich mode: the text is markup and an HTML body goes out.
    pub rich: bool,
    /// The last selection in the body (character range), for the toolbar.
    selection: Option<(usize, usize)>,
    caret: Option<(DictationTarget, usize)>,
    link_url: String,
    pub security: SecurityOptions,
    /// `dd/mm/yyyy hh:mm`, Vietnam time.
    send_at: String,
    /// "Trả lời trực tiếp tới" (`Reply-To`), comma separated.
    pub reply_to: String,
    pub read_receipt: bool,
    /// The content as the engine first gave it (includes auto signature and reply quote).
    opened: DraftContent,
    /// Whether this window created the draft (`new_draft`), rather than reopening an existing one.
    pub(crate) fresh: bool,
    /// The content the engine last stored: anything else is unsaved work to keep.
    saved: DraftContent,
    /// The content a pending job is storing; it becomes `saved` when the job succeeds.
    pub(crate) saving: Option<DraftContent>,
    /// A quiet local-only [`Command::AutosaveDraft`] is in flight (does not lock the UI).
    pub(crate) autosaving: bool,
    /// Last time the draft was persisted (autosave or explicit save).
    pub(crate) saved_at: Option<Instant>,
    /// Last background autosave failed with a non-`InvalidTransition` error.
    pub(crate) autosave_error: bool,
    /// An autosave stored changes locally without kicking sync; close/switch should kick.
    pub(crate) needs_sync_kick: bool,
    /// When the draft first became dirty since the last save attempt.
    first_dirty_at: Option<Instant>,
    /// When the user last edited a field.
    last_edit_at: Option<Instant>,
    /// A save-requiring intent pressed while `autosaving`; runs once `Tag::Autosaved` settles.
    pub(crate) queued_intent: Option<ComposeIntent>,
    /// The user closed the window while work was pending: it closes once that work is done
    /// and the edits are stored.
    pub(crate) closing: bool,
    /// Picked files still being stored by the engine ([`ComposeIntent::AttachFiles`]).
    pub(crate) uploads: usize,
    /// Forwarded original message attached on send (`draft.forwarded_message.is_some()`).
    pub(crate) forwarded: bool,
}

impl Compose {
    #[must_use]
    pub fn from_draft(draft: &Draft) -> Self {
        Self::from_draft_as(draft, false)
    }

    #[must_use]
    pub fn from_draft_as(draft: &Draft, fresh: bool) -> Self {
        let c = &draft.content;
        let mut compose = Self {
            account: draft.account,
            draft: draft.id,
            message: draft.message,
            from: draft.from.addr.clone(),
            to: join(&c.to),
            cc: join(&c.cc),
            bcc: join(&c.bcc),
            subject: c.subject.clone(),
            text: c.text.clone(),
            signature: c.signature.as_ref().map(|s| s.text.clone()).unwrap_or_default(),
            reply_to: join(&c.reply_to),
            read_receipt: c.request_read_receipt,
            base: c.clone(),
            attachments: c.attachments.clone(),
            reminder: None,
            hint: None,
            busy: false,
            by_agent: draft.created_by_agent,
            rich: c.html.is_some(),
            selection: None,
            caret: None,
            link_url: "https://".into(),
            security: c.security,
            send_at: String::new(),
            opened: DraftContent::default(),
            fresh,
            saved: DraftContent::default(),
            saving: None,
            autosaving: false,
            saved_at: None,
            autosave_error: false,
            needs_sync_kick: false,
            first_dirty_at: None,
            last_edit_at: None,
            queued_intent: None,
            closing: false,
            uploads: 0,
            forwarded: draft.forwarded_message.is_some(),
        };
        // As shown: the fields round-trip the stored content, so an untouched window is clean.
        let initial = compose.content();
        compose.opened = initial.clone();
        compose.saved = initial;
        compose
    }

    /// The fields still match what the engine gave when the window opened.
    #[must_use]
    pub fn is_untouched(&self) -> bool {
        self.content() == self.opened
    }

    /// The fields differ from what the engine last stored.
    #[must_use]
    pub fn has_unsaved_changes(&self) -> bool {
        self.content() != self.saved
    }

    /// A save, autosave, send or file upload is still running: the window may not close or give
    /// way to another draft yet.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.busy || self.autosaving || self.uploads > 0
    }

    /// Records an edit at `now` for the autosave debounce/max-wait timer.
    pub(crate) fn touch(&mut self, now: Instant) {
        if self.has_unsaved_changes() {
            self.first_dirty_at.get_or_insert(now);
            self.last_edit_at = Some(now);
            self.autosave_error = false;
        } else {
            self.first_dirty_at = None;
            self.last_edit_at = None;
        }
    }

    pub(crate) fn clear_dirty_timers(&mut self) {
        self.first_dirty_at = None;
        self.last_edit_at = None;
    }

    #[must_use]
    pub(crate) fn autosave_due(&self, now: Instant) -> bool {
        autosave_due(now, self.first_dirty_at, self.last_edit_at, self.pending())
    }

    #[must_use]
    pub(crate) fn autosave_wait(&self, now: Instant) -> Option<Duration> {
        autosave_wait(now, self.first_dirty_at, self.last_edit_at, self.pending())
    }

    /// Marks an [`Command::AutosaveDraft`] job as in flight.
    pub(crate) fn start_autosave(&mut self, content: DraftContent) {
        self.saving = Some(content);
        self.autosaving = true;
        self.autosave_error = false;
        self.first_dirty_at = None;
        self.last_edit_at = None;
    }

    /// The background autosave succeeded.
    pub(crate) fn autosave_stored(&mut self, now: Instant) {
        if let Some(content) = self.saving.take() {
            self.saved = content;
        }
        self.autosaving = false;
        self.saved_at = Some(now);
        self.autosave_error = false;
        self.needs_sync_kick = true;
        if self.has_unsaved_changes() {
            self.first_dirty_at.get_or_insert(now);
            self.last_edit_at.get_or_insert(now);
        } else {
            self.first_dirty_at = None;
            self.last_edit_at = None;
        }
    }

    /// The background autosave failed (`silent`: `InvalidTransition` when already in outbox).
    pub(crate) fn autosave_failed(&mut self, silent: bool) {
        self.saving = None;
        self.autosaving = false;
        self.autosave_error = !silent;
        self.first_dirty_at = None;
        self.last_edit_at = None;
    }

    /// The pending explicit save job stored `saving`.
    pub(crate) fn stored(&mut self) {
        if let Some(content) = self.saving.take() {
            self.saved = content;
        }
        self.busy = false;
        self.saved_at = Some(Instant::now());
        self.autosave_error = false;
        self.needs_sync_kick = false;
        if !self.has_unsaved_changes() {
            self.first_dirty_at = None;
            self.last_edit_at = None;
        }
    }

    /// The pending job failed: the edits stay in the window, which stays open.
    pub(crate) fn failed(&mut self) {
        self.saving = None;
        self.busy = false;
        self.closing = false;
        self.queued_intent = None;
    }

    /// The content to save: the fields edited here over what the engine gave.
    #[must_use]
    pub fn content(&self) -> DraftContent {
        let mut c = self.base.clone();
        c.to = split(&self.to);
        c.cc = split(&self.cc);
        c.bcc = split(&self.bcc);
        c.subject.clone_from(&self.subject);
        c.html = match (self.rich, &self.base.html) {
            // An untouched rich body (a forwarded message's HTML) is kept as the engine made it.
            (true, Some(html)) if self.text == self.base.text => Some(html.clone()),
            (true, _) => Some(rich::to_html(&self.text)),
            (false, _) => None,
        };
        c.text.clone_from(&self.text);
        c.attachments.clone_from(&self.attachments);
        c.security = self.security;
        c.reply_to = split(&self.reply_to);
        c.request_read_receipt = self.read_receipt;
        c.signature = self.signature_block();
        c
    }

    /// The signature as the engine gave it while untouched (keeping its HTML); the user's own
    /// text once edited, none when cleared.
    fn signature_block(&self) -> Option<SignatureBlock> {
        let original = self.base.signature.as_ref().map(|s| s.text.as_str()).unwrap_or_default();
        if self.signature == original {
            return self.base.signature.clone();
        }
        let text = self.signature.trim_end();
        (!text.trim().is_empty()).then(|| SignatureBlock { text: text.to_owned(), html: String::new() })
    }

    fn wrap(&mut self, before: &str, after: &str) {
        self.text = rich::wrap(&self.text, self.selection, before, after);
        self.rich = true;
    }

    fn toolbar(&mut self, ui: &mut eframe::egui::Ui, intent: &mut Option<ComposeIntent>) -> bool {
        use eframe::egui::{self, RichText};
        let mut edited = false;
        ui.horizontal_wrapped(|ui| {
            if ui.checkbox(&mut self.rich, "Định dạng").on_hover_text("Gửi kèm bản HTML có định dạng").changed() {
                edited = true;
            }
            if ui.button(RichText::new("B").strong()).on_hover_text("Đậm: **chữ**").clicked() {
                self.wrap("**", "**");
                edited = true;
            }
            if ui.button(RichText::new("I").italics()).on_hover_text("Nghiêng: *chữ*").clicked() {
                self.wrap("*", "*");
                edited = true;
            }
            if ui.button("• Danh sách").clicked() {
                self.text.push_str("\n- ");
                self.rich = true;
                edited = true;
            }
            sticky_menu(ui, (icons::atom(Icon::Link, 16.0), "Liên kết"), |ui| {
                let (_, enter) = popup_field(ui, egui::TextEdit::singleline(&mut self.link_url).desired_width(240.0));
                if ui.button("Chèn liên kết cho chữ đã chọn").clicked() || enter {
                    let url = format!("]({})", self.link_url.trim());
                    self.wrap("[", &url);
                    edited = true;
                    ui.close();
                }
            });
            if ui.button((icons::atom(Icon::Table, 16.0), "Bảng")).clicked() {
                self.text.push_str(rich::TABLE_TEMPLATE);
                self.rich = true;
                edited = true;
            }
            if ui.button((icons::atom(Icon::Image, 16.0), "Ảnh")).on_hover_text("Đính kèm ảnh").clicked() {
                *intent = Some(ComposeIntent::AttachFiles { images: true });
            }
            ui.menu_button((icons::atom(Icon::Smile, 16.0), "Biểu tượng"), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.set_max_width(200.0);
                    for e in rich::EMOJI {
                        if ui.button(e).clicked() {
                            self.text = rich::wrap(&self.text, self.selection.map(|(_, end)| (end, end)), e, "");
                            edited = true;
                            ui.close();
                        }
                    }
                });
            });
            if ui.button((icons::atom(Icon::Check, 16.0), "Chính tả")).clicked() {
                *intent = Some(ComposeIntent::SpellCheck);
            }
            ui.separator();
            sticky_menu(ui, (icons::atom(Icon::Lock, 16.0), "Bảo mật"), |ui| {
                edited |= ui.radio_value(&mut self.security.protocol, None, "Không").changed();
                edited |= ui.radio_value(&mut self.security.protocol, Some(SecureProtocol::Smime), "S/MIME").changed();
                edited |=
                    ui.radio_value(&mut self.security.protocol, Some(SecureProtocol::OpenPgp), "OpenPGP").changed();
                ui.add_enabled_ui(self.security.protocol.is_some(), |ui| {
                    edited |= ui.checkbox(&mut self.security.sign, "Ký số").changed();
                    edited |= ui.checkbox(&mut self.security.encrypt, "Mã hóa").changed();
                });
            });
            sticky_menu(ui, (icons::atom(Icon::Sliders, 16.0), "Tuỳ chọn"), |ui| {
                edited |= ui
                    .checkbox(&mut self.read_receipt, "Yêu cầu xác nhận đã đọc")
                    .on_hover_text("Người nhận được hỏi có gửi xác nhận hay không; nhiều người sẽ không gửi.")
                    .changed();
                ui.label("Trả lời trực tiếp tới");
                let field = egui::TextEdit::singleline(&mut self.reply_to)
                    .hint_text("trống: trả lời về địa chỉ gửi")
                    .desired_width(260.0);
                let (resp, enter) = popup_field(ui, field);
                edited |= resp.changed();
                if ui.button("Xong").clicked() || enter {
                    ui.close();
                }
            });
        });
        edited
    }

    /// Draws the window; returns what the user asked for. `accounts` are the accounts the draft
    /// may move to (id, address).
    pub fn show(
        &mut self,
        ctx: &eframe::egui::Context,
        open: &mut bool,
        accounts: &[(AccountId, String)],
    ) -> Option<ComposeIntent> {
        self.show_with_dictation(ctx, open, accounts, None)
    }

    pub(crate) fn show_with_dictation(
        &mut self,
        ctx: &eframe::egui::Context,
        open: &mut bool,
        accounts: &[(AccountId, String)],
        dictation: Option<&DictationSession>,
    ) -> Option<ComposeIntent> {
        use eframe::egui::{self, RichText, TextEdit};
        let mut intent = None;
        let mut edited = false;
        let locked = self.busy || self.queued_intent.is_some();
        // Never larger than the window (960×720 and up).
        let screen = ctx.content_rect();
        let size = [(screen.width() - 48.0).clamp(360.0, 680.0), (screen.height() - 96.0).clamp(320.0, 560.0)];
        egui::Window::new("Soạn thư").open(open).default_size(size).resizable(true).show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(session) = dictation {
                    ui.add_enabled_ui(!session.pending && !session.polling, |ui| {
                        if session.paused {
                            if ui.button((icons::atom(Icon::Mic, 16.0), "Tiếp tục đọc chính tả")).clicked() {
                                intent = Some(ComposeIntent::StartDictation);
                            }
                        } else if ui.button("Tạm dừng đọc chính tả").clicked() {
                            intent = Some(ComposeIntent::PauseDictation);
                        }
                        if ui.button("Dừng đọc chính tả").clicked() {
                            intent = Some(ComposeIntent::StopDictation);
                        }
                    });
                    if session.pending {
                        ui.spinner();
                    }
                } else if ui
                    .add_enabled(!locked, egui::Button::new((icons::atom(Icon::Mic, 16.0), "Đọc chính tả")))
                    .clicked()
                {
                    intent = Some(ComposeIntent::StartDictation);
                }
            });
            // Read-only while an explicit save or send is running, so nothing typed meanwhile is
            // lost when the window closes or the engine's copy replaces it. Background autosave
            // never locks typing.
            if dictation.is_some() || locked {
                ui.disable();
            }
            egui::Grid::new("compose-fields").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Từ");
                egui::ComboBox::from_id_salt("compose-from").selected_text(&self.from).show_ui(ui, |ui| {
                    for (id, addr) in accounts {
                        if ui.selectable_label(*id == self.account, addr).clicked() && *id != self.account {
                            intent = Some(ComposeIntent::ChangeFrom { to: *id });
                        }
                    }
                });
                ui.end_row();
                for (label, value) in [("Đến", &mut self.to), ("Cc", &mut self.cc), ("Bcc", &mut self.bcc)] {
                    ui.label(label);
                    edited |= ui
                        .add(
                            TextEdit::singleline(value)
                                .hint_text("địa chỉ, cách nhau bằng dấu phẩy")
                                .desired_width(f32::INFINITY),
                        )
                        .changed();
                    ui.end_row();
                }
                ui.label("Tiêu đề");
                let mut preview =
                    dictation.filter(|s| s.target == DictationTarget::Subject).and_then(|s| s.preview.clone());
                let output = TextEdit::singleline(preview.as_mut().unwrap_or(&mut self.subject))
                    .desired_width(f32::INFINITY)
                    .show(ui);
                if dictation.is_none() {
                    edited |= output.response.changed();
                    if output.response.has_focus()
                        && let Some(range) = output.cursor_range
                    {
                        self.caret = Some((DictationTarget::Subject, range.primary.index.0));
                    }
                }
                ui.end_row();
            });
            if self.by_agent {
                widgets::banner(ui, Tone::Wait, Some(Icon::Sparkles), |ui| {
                    ui.label("Bản nháp do trợ lý AI tạo: hãy đọc kỹ trước khi gửi.")
                });
            }
            if self.security.protocol.is_some() && (self.security.sign || self.security.encrypt) {
                let what = match (self.security.sign, self.security.encrypt) {
                    (true, true) => "ký số và mã hóa",
                    (true, false) => "ký số",
                    _ => "mã hóa",
                };
                widgets::banner(ui, Tone::Info, Some(Icon::Lock), |ui| {
                    ui.label(format!("Thư sẽ được {what} khi gửi."))
                });
            }
            ui.separator();
            edited |= self.toolbar(ui, &mut intent);
            ui.horizontal_wrapped(|ui| {
                if ui.button((icons::atom(Icon::Paperclip, 16.0), "Đính kèm tệp")).clicked() {
                    intent = Some(ComposeIntent::AttachFiles { images: false });
                }
                let mut remove = None;
                for (i, a) in self.attachments.iter().enumerate() {
                    if ui
                        .button((
                            icons::atom(Icon::Paperclip, 14.0),
                            a.filename.as_str(),
                            icons::atom(Icon::Close, 12.0),
                        ))
                        .on_hover_text("Bỏ tệp này")
                        .clicked()
                    {
                        remove = Some(i);
                    }
                }
                if let Some(i) = remove {
                    self.attachments.remove(i);
                    edited = true;
                }
                if !self.attachments.is_empty()
                    && ui
                        .small_button((icons::atom(Icon::Outbox, 14.0), "Tệp lớn thành liên kết"))
                        .on_hover_text("Tải tệp lớn lên lưu trữ đám mây của tổ chức")
                        .clicked()
                {
                    intent = Some(ComposeIntent::ConvertToLinks);
                }
            });
            for link in &self.base.cloud_links {
                ui.horizontal(|ui| {
                    let muted = ui.visuals().weak_text_color();
                    icons::show(ui, Icon::Link, 14.0, muted);
                    ui.label(RichText::new(format!("{} — {}", link.filename, link.url)).weak());
                });
            }
            ui.add_space(4.0);
            // Room below the body for the signature field, the reminder and the buttons.
            let body_height = (ui.available_height() - 170.0).max(120.0);
            egui::ScrollArea::vertical().max_height(body_height).show(ui, |ui| {
                let mut preview =
                    dictation.filter(|s| s.target == DictationTarget::Body).and_then(|s| s.preview.clone());
                let output = TextEdit::multiline(preview.as_mut().unwrap_or(&mut self.text))
                    .desired_width(f32::INFINITY)
                    .desired_rows(14)
                    .show(ui);
                if dictation.is_none() {
                    edited |= output.response.changed();
                    if output.response.has_focus()
                        && let Some(range) = output.cursor_range
                    {
                        let r = range.as_sorted_char_range();
                        self.selection = Some((r.start.0, r.end.0));
                        self.caret = Some((DictationTarget::Body, range.primary.index.0));
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label(RichText::new("Chữ ký").strong());
                ui.label(
                    RichText::new("(tự thêm sau dấu \"-- \" khi gửi; sửa ở đây chỉ áp dụng cho thư này)")
                        .weak()
                        .small(),
                );
            });
            edited |= ui
                .add(
                    TextEdit::multiline(&mut self.signature)
                        .hint_text("Chưa có chữ ký: đặt trong Cài đặt › Chữ ký")
                        .desired_width(f32::INFINITY)
                        .desired_rows(2),
                )
                .changed();
            if let Some(reminder) = self.reminder.clone() {
                widgets::banner(ui, Tone::Wait, Some(Icon::Paperclip), |ui| {
                    ui.label(RichText::new(reminder).strong());
                    ui.horizontal(|ui| {
                        if ui.button("Vẫn gửi không có tệp").clicked() {
                            intent = Some(ComposeIntent::Send { acknowledge: true });
                        }
                        if ui.button("Quay lại đính kèm").clicked() {
                            self.reminder = None;
                        }
                    });
                });
            }
            if let Some(hint) = &self.hint {
                ui.label(RichText::new(hint).italics());
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.add_enabled_ui(!locked, |ui| {
                    if widgets::button(ui, Kind::Primary, Some(Icon::Send), "Gửi", 32.0).clicked() {
                        intent = Some(ComposeIntent::Send { acknowledge: false });
                    }
                    sticky_menu(ui, (icons::atom(Icon::Clock, 16.0), "Hẹn giờ"), |ui| {
                        ui.label("Gửi lúc (giờ Việt Nam):");
                        let field =
                            TextEdit::singleline(&mut self.send_at).hint_text("dd/mm/yyyy hh:mm").desired_width(140.0);
                        let (_, enter) = popup_field(ui, field);
                        if ui.button("Hẹn gửi").clicked() || enter {
                            match texts::parse_local_time(&self.send_at) {
                                Some(at) => intent = Some(ComposeIntent::SendAt { at }),
                                None => self.hint = Some("Thời điểm chưa đúng dạng dd/mm/yyyy hh:mm.".into()),
                            }
                            ui.close();
                        }
                    });
                    if ui.button("Lưu làm mẫu").clicked() {
                        intent = Some(ComposeIntent::SaveTemplate);
                    }
                    if ui.button("Kiểm tra lời chào").clicked() {
                        intent = Some(ComposeIntent::CheckSalutation);
                    }
                    if widgets::icon_button(ui, Icon::Trash, texts::compose::DISCARD, 32.0).clicked() {
                        intent = Some(ComposeIntent::Discard);
                    }
                });
                if locked || self.uploads > 0 {
                    ui.spinner();
                }
                if self.closing {
                    ui.label(RichText::new(texts::compose::SAVING_BEFORE_CLOSE).weak());
                } else if self.autosaving {
                    ui.label(RichText::new(texts::compose::AUTOSAVING).weak().small());
                } else if self.autosave_error {
                    let danger = Palette::get(ui).danger;
                    ui.label(RichText::new(texts::compose::AUTOSAVE_FAILED).color(danger).small());
                } else if self.saved_at.is_some() && !self.has_unsaved_changes() {
                    ui.label(RichText::new(texts::compose::AUTOSAVED).weak().small());
                }
            });
        });
        if edited {
            self.touch(Instant::now());
        }
        intent
    }
}

/// A menu that stays open while the user clicks inside it (text fields, radio buttons,
/// checkboxes): only a click outside it or Esc closes it. egui's plain menus close on any
/// click, which dropped the focus of the fields inside them.
fn sticky_menu<'a, R>(
    ui: &mut eframe::egui::Ui,
    label: impl eframe::egui::IntoAtoms<'a>,
    add: impl FnOnce(&mut eframe::egui::Ui) -> R,
) {
    use eframe::egui::{
        PopupCloseBehavior,
        containers::menu::{MenuButton, MenuConfig},
    };
    MenuButton::new(label)
        .config(MenuConfig::new().close_behavior(PopupCloseBehavior::CloseOnClickOutside))
        .ui(ui, add);
}

/// A field of a popup: focused when the popup opens (nothing else has focus); returns the
/// response and whether Enter was pressed in it.
fn popup_field(ui: &mut eframe::egui::Ui, field: eframe::egui::TextEdit<'_>) -> (eframe::egui::Response, bool) {
    let response = ui.add(field);
    if !response.has_focus() && ui.memory(|m| m.focused().is_none()) {
        response.request_focus();
    }
    let enter = response.lost_focus() && ui.input(|i| i.key_pressed(eframe::egui::Key::Enter));
    (response, enter)
}

fn join(list: &[EmailAddress]) -> String {
    list.iter()
        .map(|a| match &a.name {
            Some(name) if !name.is_empty() => format!("{name} <{}>", a.addr),
            _ => a.addr.clone(),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `Tên <a@b>, c@d` → addresses (a name is kept when written as `Name <addr>`).
fn split(field: &str) -> Vec<EmailAddress> {
    field
        .split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| match s.rsplit_once('<') {
            Some((name, rest)) => {
                let mut a = EmailAddress::new(rest.trim_end_matches('>').trim());
                let name = name.trim().trim_matches('"').trim();
                if !name.is_empty() {
                    a.name = Some(name.to_owned());
                }
                a
            }
            None => EmailAddress::new(s),
        })
        .collect()
}

/// A content type from a file name, for attachments picked from disk.
#[must_use]
pub fn content_type_for(name: &str) -> &'static str {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    match ext.as_str() {
        "pdf" => "application/pdf",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn draft_with(signature: Option<SignatureBlock>) -> Draft {
        Draft {
            id: DraftId::new(),
            account: AccountId::new(),
            from: EmailAddress::new("an.nguyen@vietsoft.vn"),
            identity_id: None,
            content: DraftContent { signature, ..DraftContent::default() },
            signature_edited: false,
            is_reply: false,
            forwarded_message: None,
            in_reply_to: None,
            references: Vec::new(),
            origin: None,
            message_id: "m@vietsoft.vn".into(),
            message: None,
            outbox: None,
            conflict_copy: false,
            updated_at: UtcTimestamp::from_millis(0),
            created_by_agent: false,
            calendar_reply: None,
            read_receipt: None,
        }
    }

    #[test]
    fn a_blank_draft_shows_the_saved_signature_and_keeps_it_untouched() {
        let sig = SignatureBlock { text: "An Nguyễn\nPhòng Kinh doanh".into(), html: "<p>An Nguyễn</p>".into() };
        let mut c = Compose::from_draft(&draft_with(Some(sig.clone())));
        assert_eq!(c.signature, "An Nguyễn\nPhòng Kinh doanh", "visible in the window");
        c.text = "Chào chị,".into();
        assert_eq!(c.content().signature, Some(sig), "untouched: the engine's block, HTML included");

        c.signature = "An — gửi từ máy tính".into();
        assert_eq!(
            c.content().signature,
            Some(SignatureBlock { text: "An — gửi từ máy tính".into(), html: String::new() })
        );
        c.signature = "  \n".into();
        assert_eq!(c.content().signature, None, "cleared: no signature");

        let mut none = Compose::from_draft(&draft_with(None));
        assert_eq!(none.content().signature, None);
        none.signature = "Thân,".into();
        assert_eq!(none.content().signature.map(|s| s.text), Some("Thân,".into()));
    }

    #[test]
    fn only_edits_the_engine_has_not_stored_count_as_unsaved() {
        let mut draft = draft_with(None);
        draft.content.to = vec![EmailAddress::new("binh.tran@vietsoft.vn")];
        draft.content.cc = vec![EmailAddress::new("le.minh@vietsoft.vn")];
        let mut c = Compose::from_draft(&draft);
        assert!(!c.has_unsaved_changes(), "as opened");

        c.bcc = "kiem.toan@vietsoft.vn".into();
        assert!(c.has_unsaved_changes(), "Bcc");
        c.saving = Some(c.content());
        c.busy = true;
        assert!(c.pending());
        // A file stored while the save ran is not part of what was saved.
        c.attachments.push(DraftAttachment {
            filename: "Báo cáo.pdf".into(),
            content_type: "application/pdf".into(),
            blob: vietmail_ports::BlobRef::Inline { bytes: b"%PDF".to_vec() },
        });
        c.stored();
        assert!(!c.busy && c.has_unsaved_changes(), "the file is still to be saved");
        c.saving = Some(c.content());
        c.stored();
        assert!(!c.has_unsaved_changes());

        c.attachments.clear();
        assert!(c.has_unsaved_changes(), "a removed file");
        c.closing = true;
        c.busy = true;
        c.failed();
        assert!(!c.busy && !c.closing && c.has_unsaved_changes(), "a failure keeps the edits");
        c.uploads = 1;
        assert!(c.pending(), "a file still uploading");
    }

    #[test]
    fn recipient_fields_keep_names_and_skip_blanks() {
        let list = split("Trần Thị Bình <binh.tran@vietsoft.vn>; ; an@x.vn,\"Lê Minh\" <minh@y.vn>");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].name.as_deref(), Some("Trần Thị Bình"));
        assert_eq!(list[0].addr, "binh.tran@vietsoft.vn");
        assert_eq!(list[1].addr, "an@x.vn");
        assert_eq!(list[2].name.as_deref(), Some("Lê Minh"));
        assert_eq!(split(&join(&list)), list);
    }

    #[test]
    fn autosave_due_waits_for_idle_or_max_continuous_typing_and_respects_guards() {
        let t0 = Instant::now();
        // Clean draft never fires.
        assert!(!autosave_due(t0 + Duration::from_secs(30), None, None, false));
        assert_eq!(autosave_wait(t0, None, None, false), None);

        // Single edit: fires after 2s of idle, not before.
        assert!(!autosave_due(t0 + Duration::from_millis(1_999), Some(t0), Some(t0), false));
        assert_eq!(autosave_wait(t0 + Duration::from_millis(500), Some(t0), Some(t0), false), Some(Duration::from_millis(1_500)));
        assert!(autosave_due(t0 + AUTOSAVE_IDLE, Some(t0), Some(t0), false));

        // Continuous typing every 1s: still false at 9s, fires at 10s even though last edit was 1s ago.
        let t9 = t0 + Duration::from_secs(9);
        assert!(!autosave_due(t9, Some(t0), Some(t9 - Duration::from_secs(1)), false));
        assert_eq!(
            autosave_wait(t9, Some(t0), Some(t9 - Duration::from_secs(1)), false),
            Some(Duration::from_secs(1))
        );
        let t10 = t0 + AUTOSAVE_MAX_WAIT;
        assert!(autosave_due(t10, Some(t0), Some(t10 - Duration::from_secs(1)), false));

        // In-flight job suppresses autosave and wait.
        assert!(!autosave_due(t0 + Duration::from_secs(20), Some(t0), Some(t0), true));
        assert_eq!(autosave_wait(t0 + Duration::from_secs(20), Some(t0), Some(t0), true), None);
    }

    #[test]
    fn close_action_discards_only_untouched_fresh_drafts() {
        // Fresh draft untouched (with auto signature and reply quote) -> Discard.
        let mut reply = draft_with(Some(SignatureBlock { text: "An Nguyễn".into(), html: String::new() }));
        reply.is_reply = true;
        reply.content.to = vec![EmailAddress::new("binh.tran@vietsoft.vn")];
        reply.content.subject = "Re: Kế hoạch".into();
        reply.content.text = "\n\n> Nội dung gốc".into();

        let mut c = Compose::from_draft_as(&reply, true);
        assert!(c.is_untouched() && !c.has_unsaved_changes());
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::Discard);

        // Edit, autosave, then delete back to the original content -> still Discard.
        let t0 = Instant::now();
        c.text = "Chào chị,\n\n> Nội dung gốc".into();
        c.touch(t0);
        assert!(!c.is_untouched() && c.has_unsaved_changes());
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::SaveAndClose);
        let snap = c.content();
        c.start_autosave(snap);
        assert!(c.pending() && !c.busy && c.autosaving);
        c.autosave_stored(t0 + AUTOSAVE_IDLE);
        assert!(!c.has_unsaved_changes() && c.saved_at.is_some() && c.needs_sync_kick);
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::Close);

        c.text = "\n\n> Nội dung gốc".into();
        assert!(c.is_untouched() && c.has_unsaved_changes());
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::Discard);

        // Reopened draft from Thư nháp (`fresh = false`) never discards when untouched.
        let mut reopened = Compose::from_draft_as(&reply, false);
        assert_eq!(close_action(reopened.fresh, reopened.is_untouched(), reopened.has_unsaved_changes()), CloseAction::Close);
        reopened.subject = "Re: Kế hoạch cập nhật".into();
        assert_eq!(
            close_action(reopened.fresh, reopened.is_untouched(), reopened.has_unsaved_changes()),
            CloseAction::SaveAndClose
        );
    }

    #[test]
    fn autosave_failure_sets_error_only_when_not_silent_and_keeps_edits() {
        let mut c = Compose::from_draft_as(&draft_with(None), true);
        let t0 = Instant::now();
        c.text = "Đang soạn".into();
        c.touch(t0);
        let content = c.content();
        c.start_autosave(content.clone());
        c.autosave_failed(true);
        assert!(!c.autosaving && !c.autosave_error && c.has_unsaved_changes());

        c.touch(t0 + Duration::from_secs(1));
        c.start_autosave(content);
        c.autosave_failed(false);
        assert!(!c.autosaving && c.autosave_error && c.has_unsaved_changes());
        // No tight retry loop until the user edits again.
        assert!(!c.autosave_due(t0 + Duration::from_secs(30)));
        c.text.push('!');
        c.touch(t0 + Duration::from_secs(31));
        assert!(!c.autosave_error);
        assert!(c.autosave_due(t0 + Duration::from_secs(33)));
    }
}
