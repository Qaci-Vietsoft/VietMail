//! The compose window, Gmail style: a floating window at the bottom right (minimize, maximize
//! to a large dialog over a dimmed window, close), recipients as chips with suggestions from
//! the people the user wrote to, a body that shows bold / italic / underline live, the
//! signature under it and the quoted history behind "•••", and a footer with Gửi and its
//! send-later menu, files, "…" (spelling, salutation, dictation, table, emoji, templates,
//! security, options), the save status and the bin. Toolbar entries carry line icons (no emoji
//! in the chrome); the emoji picker only inserts emoji into the message text.
//!
//! The window edits a copy of the draft's content; the engine sees it on save or send
//! ([`Command::UpdateDraft`]), so every rule (signature, missing-attachment reminder, outbox)
//! stays the engine's. Gửi is checked here first (recipients, sizes, a forgotten file), since
//! the window closes as soon as the send starts. Rich mode writes light markup
//! ([`crate::rich`]) and sends its HTML.
//!
//! The account's signature is shown in its own field under the body: the engine puts it after
//! the `-- ` separator, above a reply's quoted history, when the message is built. Leaving it
//! untouched lets the engine swap it for the new account's one when the sending account changes.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Rect, Vec2};
use vietmail_core_types::{
    AccountId, DictationChunk, DictationTarget, DraftId, EmailAddress, ErrorCode, MessageId, UtcTimestamp,
};
use vietmail_engine::{
    CloudLink, Draft, DraftAttachment, DraftContent, DraftKind, SecureProtocol, SecurityOptions, SignatureBlock, insert_dictation,
};
use vietmail_ports::BlobRef;

use crate::icons::{self, Icon};
use crate::recipients::{self, Chip, RecipientField};
use crate::theme::{self, Palette, Tone};
use crate::widgets::{self, Kind};
use crate::{emoji, rich, send_later, texts};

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
    /// Replace the subject, text and files with a template's ("…" › Mẫu thư).
    UseTemplate {
        kind: DraftKind,
    },
    /// Move an inline reply into the floating compose window, keeping the exact same draft.
    Expand,
}

/// Which message an inline reply is anchored under, and whether it started as Reply All.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InlineTarget {
    pub account: AccountId,
    pub message: MessageId,
    pub all: bool,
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

/// How the compose window sits on the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WindowMode {
    /// 540×520, bottom-right, over the reading pane (Gmail's docked window).
    #[default]
    Normal,
    /// The title bar only, bottom-right.
    Minimized,
    /// A large dialog in the middle of a dimmed window.
    Maximized,
}

/// Size of the normal window.
pub const NORMAL_SIZE: Vec2 = Vec2::new(540.0, 520.0);
/// Height of the title bar (all of a minimized window).
pub const TITLE_HEIGHT: f32 = 40.0;
const MINIMIZED_WIDTH: f32 = 300.0;
/// Gap to the main window's edges.
const EDGE: f32 = 16.0;
const MAXIMIZED_MARGIN: Vec2 = Vec2::new(48.0, 32.0);
const MAXIMIZED_WIDTH: f32 = 1100.0;

/// Where the window of `mode` goes on `screen` (the main window's content area).
#[must_use]
pub fn frame_rect(mode: WindowMode, screen: Rect) -> Rect {
    let edge = if screen.width() < 560.0 || screen.height() < 500.0 { 8.0 } else { EDGE };
    let fit = |want: Vec2, margin: Vec2| {
        let max_w = (screen.width() - 2.0 * margin.x).max(0.0);
        let max_h = (screen.height() - 2.0 * margin.y).max(0.0);
        Vec2::new(want.x.min(max_w), want.y.min(max_h))
    };
    match mode {
        WindowMode::Normal => {
            let size = fit(NORMAL_SIZE, Vec2::splat(edge));
            Rect::from_min_size(screen.max - Vec2::splat(edge) - size, size)
        }
        WindowMode::Minimized => {
            let size = fit(Vec2::new(MINIMIZED_WIDTH, TITLE_HEIGHT), Vec2::splat(edge));
            Rect::from_min_size(screen.max - Vec2::splat(edge) - size, size)
        }
        WindowMode::Maximized => {
            let margin = Vec2::new(
                if screen.width() < 680.0 { 12.0 } else { MAXIMIZED_MARGIN.x },
                if screen.height() < 520.0 { 12.0 } else { MAXIMIZED_MARGIN.y },
            );
            let size = fit(Vec2::new(MAXIMIZED_WIDTH, f32::INFINITY), margin);
            Rect::from_center_size(screen.center(), size)
        }
    }
}

/// Largest message, as sent (files base64-encoded), when the account's server does not say.
pub const ATTACHMENT_LIMIT: u64 = 25 * 1024 * 1024;

/// Bytes `raw` bytes take inside the sent message: base64 in 76-character lines ending CRLF (as
/// the MIME builder writes them, about +37 %) plus the part's own headers.
#[must_use]
pub fn encoded_size(raw: u64) -> u64 {
    const PART_HEADERS: u64 = 300;
    let chars = raw.div_ceil(3).saturating_mul(4);
    chars.saturating_add(chars.div_ceil(76).saturating_mul(2)).saturating_add(PART_HEADERS)
}

/// A message too large to send: its size once encoded, and the files to leave out (name, size
/// on disk), largest first, until the rest fits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Oversize {
    pub encoded: u64,
    /// The most the server takes.
    pub limit: u64,
    pub leave_out: Vec<(String, u64)>,
}

/// Bytes of a stored file.
#[must_use]
pub fn blob_size(blob: &BlobRef) -> u64 {
    match blob {
        BlobRef::Inline { bytes } => u64::try_from(bytes.len()).unwrap_or(u64::MAX),
        BlobRef::Sha256 { size, .. } => *size,
    }
}

/// When the text (`text_bytes`) and files (name, bytes on disk) come to more than `limit` once
/// encoded for sending: the size and the files to leave out, largest first, until the rest fits.
#[must_use]
pub fn oversize(text_bytes: u64, files: &[(&str, u64)], limit: u64) -> Option<Oversize> {
    let encoded = files.iter().map(|(_, size)| encoded_size(*size)).fold(encoded_size(text_bytes), u64::saturating_add);
    if encoded <= limit {
        return None;
    }
    let mut by_size: Vec<&(&str, u64)> = files.iter().collect();
    by_size.sort_by_key(|f| std::cmp::Reverse(f.1));
    let mut total = encoded;
    let mut leave_out = Vec::new();
    for (name, size) in by_size {
        if total <= limit {
            break;
        }
        total = total.saturating_sub(encoded_size(*size));
        leave_out.push(((*name).to_owned(), *size));
    }
    Some(Oversize { encoded, limit, leave_out })
}

/// `1,5 MB`, `320 KB`.
#[must_use]
pub fn size_label(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    if bytes >= MB {
        let tenths = (bytes * 10 + MB / 2) / MB;
        format!("{},{} MB", tenths / 10, tenths % 10)
    } else {
        format!("{} KB", bytes.div_ceil(1024).max(1))
    }
}

/// The phrase of a forgotten-attachment reminder, if one is due: the subject or the new text
/// says a file is attached, none is, and the user has not said to send anyway.
#[must_use]
pub fn needs_attachment_prompt(subject: &str, text: &str, has_files: bool, acknowledged: bool) -> Option<String> {
    if has_files || acknowledged {
        return None;
    }
    vietmail_model::attachment_mention(subject, text)
}

/// What the compose window needs from the app each frame.
pub struct ComposeEnv<'a> {
    /// The accounts the draft may move to (id, address).
    pub accounts: &'a [(AccountId, String)],
    /// "Dùng mẫu": the templates offered, by name.
    pub templates: &'a [(String, DraftKind)],
    pub now: UtcTimestamp,
    pub(crate) dictation: Option<&'a DictationSession>,
    /// Windows answered that it has no recognizer for dictation: "Đọc chính tả" is greyed out.
    pub dictation_unavailable: bool,
    /// The account can send large files as download links.
    pub cloud_upload: bool,
    /// Files are being dragged over the window.
    pub dragging_files: bool,
}

/// The recipient field a suggestion list belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    To,
    Cc,
    Bcc,
}

/// The "Chọn ngày giờ…" calendar of the send-later menu (Vietnam time); "Tạm ẩn" uses it too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Picker {
    pub(crate) year: i64,
    pub(crate) month: u32,
    pub(crate) day: u32,
    pub(crate) hour: u32,
    pub(crate) minute: u32,
}

impl Picker {
    /// Tomorrow 8:00.
    pub(crate) fn starting(now: UtcTimestamp) -> Self {
        let t = send_later::local(crate::reading::SnoozeChoice::Tomorrow.wake_at(now));
        Self { year: t.year, month: t.month, day: t.day, hour: 8, minute: 0 }
    }
}

/// "Gửi bằng liên kết Google Drive…": the link the user gives for the first file too many.
#[derive(Debug, Default)]
struct FileLink {
    url: String,
    refused: bool,
}

/// An open draft.
pub struct Compose {
    pub account: AccountId,
    pub draft: DraftId,
    /// The draft's row in Thư nháp, if created locally.
    pub(crate) message: Option<MessageId>,
    pub from: String,
    pub to: RecipientField,
    pub cc: RecipientField,
    pub bcc: RecipientField,
    /// The Cc and Bcc rows are shown ("Cc Bcc" pressed, or the draft has some).
    pub show_cc: bool,
    pub subject: String,
    /// The text written for this message (above the signature).
    pub text: String,
    /// The quoted history of a reply or forward, below the signature (hidden behind "•••").
    pub history: String,
    show_history: bool,
    /// The signature's plain text, editable; empty sends no signature.
    pub signature: String,
    /// Kept as the engine made it (an untouched rich body keeps its HTML).
    base: DraftContent,
    pub attachments: Vec<DraftAttachment>,
    /// A reminder (forgotten attachment) waiting for the user's answer.
    pub reminder: Option<String>,
    /// What "Vẫn gửi" sends once the reminder is answered.
    pending_send: Option<ComposeIntent>,
    /// Student-template placeholders (`[Họ và tên]`…) still in the message when Gửi was pressed,
    /// waiting for "Vẫn gửi" or "Quay lại sửa"; `true` until the question has been drawn once.
    pub unfilled: Option<(Vec<String>, bool)>,
    /// "Vẫn gửi" was answered to the placeholder question: not asked again for this window.
    unfilled_ok: bool,
    /// Why Gửi did nothing (no recipient, a wrong address, files too large).
    pub blocked: Option<String>,
    pub hint: Option<String>,
    /// Spelling mistakes underlined in the message ("Kiểm tra chính tả").
    pub spelling: crate::spelling::Spelling,
    pub busy: bool,
    pub by_agent: bool,
    /// Rich mode: the text is markup and an HTML body goes out.
    pub rich: bool,
    /// The last selection in the body (character range), for the toolbar.
    selection: Option<(usize, usize)>,
    caret: Option<(DictationTarget, usize)>,
    link_url: String,
    /// The emoji picker's search text, and the egui pass it was last drawn in (it was just
    /// opened when that is not the pass before: the search box then takes the focus).
    emoji_query: String,
    emoji_pass: Option<u64>,
    pub security: SecurityOptions,
    /// "Trả lời trực tiếp tới" (`Reply-To`), comma separated.
    pub reply_to: String,
    pub read_receipt: bool,
    pub mode: WindowMode,
    /// When `Some`, this draft is docked inline under `message` in the reading pane instead of
    /// floating as a separate window.
    pub inline: Option<InlineTarget>,
    /// The people the user wrote to, ranked ([`vietmail_engine::Query::Correspondents`]).
    pub people: Vec<EmailAddress>,
    /// The field whose suggestions are shown, and the highlighted one.
    suggesting: Option<(Field, usize)>,
    /// Where the suggestion list was drawn last frame (a click on it must not commit the text).
    suggest_rect: Option<Rect>,
    picker: Option<Picker>,
    picker_error: Option<&'static str>,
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
    /// The longest delay the account's server holds a scheduled send, in seconds (`None`:
    /// VietMail holds it, so it goes only while VietMail is open, as with Gmail).
    pub server_schedule: Option<u64>,
    /// The largest message, as sent, the account's server takes.
    pub size_limit: u64,
    file_link: Option<FileLink>,
    /// "Viết lại bằng AI" (offered once the app gives the account's provider).
    pub rewrite: crate::ai::DraftRewrite,
    /// "Viết cùng AI" (Ctrl+J).
    pub assist: crate::ai_compose::ComposeAssist,
}

impl Compose {
    #[must_use]
    pub fn from_draft(draft: &Draft) -> Self {
        Self::from_draft_as(draft, false)
    }

    #[must_use]
    pub fn from_draft_as(draft: &Draft, fresh: bool) -> Self {
        let c = &draft.content;
        // The blank lines above the quote go with it, so the editor starts on the first line.
        let cut = vietmail_model::compose::history_start(&c.text)
            .map(|at| c.text.get(..at).unwrap_or_default().trim_end().len());
        let (text, history) = match cut {
            Some(at) => (c.text.get(..at).unwrap_or_default(), c.text.get(at..).unwrap_or_default()),
            None => (c.text.as_str(), ""),
        };
        let mut compose = Self {
            account: draft.account,
            draft: draft.id,
            message: draft.message,
            from: draft.from.addr.clone(),
            to: RecipientField::from_list(&c.to),
            cc: RecipientField::from_list(&c.cc),
            bcc: RecipientField::from_list(&c.bcc),
            show_cc: !c.cc.is_empty() || !c.bcc.is_empty(),
            subject: c.subject.clone(),
            text: text.to_owned(),
            history: history.to_owned(),
            show_history: false,
            signature: c.signature.as_ref().map(|s| s.text.clone()).unwrap_or_default(),
            reply_to: c.reply_to.iter().map(recipients::display).collect::<Vec<_>>().join(", "),
            read_receipt: c.request_read_receipt,
            base: c.clone(),
            attachments: c.attachments.clone(),
            reminder: None,
            unfilled: None,
            unfilled_ok: false,
            pending_send: None,
            blocked: None,
            hint: None,
            spelling: crate::spelling::Spelling::default(),
            busy: false,
            by_agent: draft.created_by_agent,
            rich: c.html.is_some(),
            selection: None,
            caret: None,
            link_url: "https://".into(),
            emoji_query: String::new(),
            emoji_pass: None,
            security: c.security,
            mode: WindowMode::Normal,
            inline: None,
            people: Vec::new(),
            suggesting: None,
            suggest_rect: None,
            picker: None,
            picker_error: None,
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
            server_schedule: None,
            size_limit: ATTACHMENT_LIMIT,
            file_link: None,
            rewrite: crate::ai::DraftRewrite::default(),
            assist: crate::ai_compose::ComposeAssist::default(),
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

    /// "Viết lại": the banner. `true` when the text changed (undone).
    fn rewrite_tools(&mut self, ui: &mut egui::Ui) -> bool {
        self.rewrite.banner(ui, &mut self.text)
    }

    /// "Viết cùng AI": Ctrl+J opens the box, which writes into the text. `true` when the user's
    /// action in the box changed the text (undo, retry).
    fn assist_tools(&mut self, ui: &mut egui::Ui) -> bool {
        let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::J);
        if ui.input_mut(|i| i.consume_shortcut(&shortcut)) {
            self.assist.open();
        }
        let env = crate::ai_compose::AssistEnv {
            account: self.account,
            draft: self.draft,
            encrypted: self.security.encrypt,
            replying: !self.history.trim().is_empty(),
        };
        let changed = self.assist.ui(ui, &mut self.text, self.selection, &env);
        if changed {
            self.selection = None;
        }
        changed
    }

    /// "Viết cùng AI" answered `request` with the text to put in place, or failed with `error`.
    /// The draft itself was not changed by the engine: autosave stores what the window keeps.
    pub fn assist_done(&mut self, request: u64, outcome: Result<String, String>) {
        if let Some(text) = self.assist.settle(request, &self.text, outcome) {
            self.text = text;
            self.selection = None;
            self.touch(Instant::now());
        }
    }

    /// The engine answered the rewrite `request` ([`crate::ai::RewriteJob`]) with the draft it
    /// stored, or failed with `error`. The engine stored the rewritten text: whatever this
    /// window keeps (the rewrite, or the user's own text) is saved again by autosave.
    pub fn rewrite_done(&mut self, request: u64, outcome: Result<&Draft, String>) {
        let draft = match outcome {
            Ok(draft) => draft,
            Err(error) => {
                self.rewrite.fail(request, error);
                return;
            }
        };
        if draft.id != self.draft {
            return;
        }
        // What the engine stored now: anything else shown here is unsaved.
        self.saved = draft.content.clone();
        let rewritten = crate::ai::rewritten_part(&draft.content.text, &self.history);
        if let crate::ai::RewriteSettle::Apply(text) = self.rewrite.settle(request, &self.text, &rewritten) {
            self.text = text;
            self.selection = None;
        }
        self.touch(Instant::now());
    }

    /// The whole body text: what was written, then the quoted history.
    #[must_use]
    pub fn body_text(&self) -> String {
        if self.history.is_empty()
            || self.text.is_empty()
            || self.text.ends_with('\n')
            || self.history.starts_with(['\r', '\n'])
        {
            format!("{}{}", self.text, self.history)
        } else {
            format!("{}\n\n{}", self.text, self.history)
        }
    }

    /// The content to save: the fields edited here over what the engine gave.
    #[must_use]
    pub fn content(&self) -> DraftContent {
        let mut c = self.base.clone();
        c.to = self.to.addresses();
        c.cc = self.cc.addresses();
        c.bcc = self.bcc.addresses();
        c.subject.clone_from(&self.subject);
        let text = self.body_text();
        c.html = match (self.rich, &self.base.html) {
            // An untouched rich body (a forwarded message's HTML) is kept as the engine made it.
            (true, Some(html)) if text == self.base.text => Some(html.clone()),
            (true, _) => Some(rich::to_html(&text)),
            (false, _) => None,
        };
        c.text = text;
        c.attachments.clone_from(&self.attachments);
        c.security = self.security;
        c.reply_to = recipients::split_entries(&self.reply_to);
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

    /// "Dùng mẫu": the template's subject (when it has one), text and files replace the ones
    /// written; recipients it names are added; the quoted history and the signature stay.
    pub fn use_template(&mut self, template: &DraftContent) {
        if !template.subject.trim().is_empty() {
            self.subject.clone_from(&template.subject);
        }
        self.text.clone_from(&template.text);
        self.rich |= template.html.is_some();
        for (field, list) in [(&mut self.to, &template.to), (&mut self.cc, &template.cc)] {
            for a in list {
                field.push(a.clone());
            }
        }
        self.show_cc |= !template.cc.is_empty();
        self.attachments.extend(template.attachments.iter().cloned());
        self.selection = None;
    }

    /// The text still typed in the recipient fields becomes chips.
    fn commit_recipients(&mut self) -> bool {
        let to = self.to.commit();
        let cc = self.cc.commit();
        let bcc = self.bcc.commit();
        to || cc || bcc
    }

    /// The message is over the server's limit once encoded: by how much, and which files to
    /// leave out.
    #[must_use]
    pub fn oversize(&self) -> Option<Oversize> {
        let files: Vec<(&str, u64)> = self.attachments.iter().map(|a| (a.filename.as_str(), blob_size(&a.blob))).collect();
        let text = u64::try_from(self.text.len().saturating_add(self.subject.len())).unwrap_or(u64::MAX);
        oversize(text, &files, self.size_limit)
    }

    /// The file `filename` of `size` bytes goes as the link `url` the user gave; `false`, and
    /// nothing changes, when that is not a web link or the file is not there.
    fn send_as_link(&mut self, filename: &str, size: u64, url: &str) -> bool {
        let url = url.trim();
        let host = url.strip_prefix("https://").and_then(|rest| rest.split(['/', '?', '#']).next()).unwrap_or_default();
        let safe = host.contains('.') && !host.contains('@') && !url.contains(|c: char| c.is_whitespace() || c.is_control());
        let file = self.attachments.iter().position(|a| a.filename == filename && blob_size(&a.blob) == size);
        let Some(at) = file.filter(|_| safe) else { return false };
        self.attachments.remove(at);
        self.base.cloud_links.push(CloudLink { filename: filename.to_owned(), size, url: url.to_owned(), expires_at: None });
        true
    }

    /// The message is too large: its size once encoded, what to leave out, and how the large
    /// files can go as links: uploaded by VietMail when the account can (`upload`), else by the
    /// user, one file at a time. Red once Gửi was refused.
    fn oversize_banner(
        &mut self,
        ui: &mut egui::Ui,
        over: &Oversize,
        upload: bool,
        intent: &mut Option<ComposeIntent>,
        edited: &mut bool,
    ) {
        let tone = if self.blocked.is_some() { Tone::Bad } else { Tone::Wait };
        widgets::banner(ui, tone, Some(Icon::Paperclip), |ui| {
            ui.label(texts::compose::too_large(over, true));
            if upload {
                if ui.button(texts::compose::AS_LINKS).clicked() {
                    *intent = Some(ComposeIntent::ConvertToLinks);
                }
                return;
            }
            let Some((filename, size)) = over.leave_out.first() else { return };
            let Some(link) = self.file_link.as_mut() else {
                if ui.button(texts::compose::DRIVE_LINK).clicked() {
                    self.file_link = Some(FileLink::default());
                }
                return;
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(texts::compose::upload_step(filename));
                ui.hyperlink_to(texts::compose::OPEN_DRIVE, "https://drive.google.com/drive/my-drive");
            });
            ui.label(texts::compose::PASTE_LINK);
            let field = ui.add(egui::TextEdit::singleline(&mut link.url).hint_text("https://").desired_width(320.0));
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            let url = link.url.clone();
            if ui.button(texts::compose::USE_LINK).clicked() || enter {
                if self.send_as_link(filename, *size, &url) {
                    self.file_link = None;
                    self.blocked = None;
                    *edited = true;
                } else if let Some(link) = self.file_link.as_mut() {
                    link.refused = true;
                }
            }
            if self.file_link.as_ref().is_some_and(|l| l.refused) {
                ui.label(texts::compose::BAD_FILE_LINK);
            }
        });
    }

    /// Why the message cannot be sent as it is: no recipient, an address that cannot be right
    /// (a red chip), or files over the size limit.
    #[must_use]
    pub fn send_blocker(&self) -> Option<String> {
        let fields = [&self.to, &self.cc, &self.bcc];
        if fields.iter().all(|f| f.is_empty()) {
            return Some(texts::compose::NO_RECIPIENT.to_owned());
        }
        if let Some(addr) = fields.iter().find_map(|f| f.first_invalid()) {
            return Some(texts::compose::bad_address(&addr));
        }
        self.oversize().map(|over| texts::compose::too_large(&over, true))
    }

    /// Whether anything goes with the message as a file.
    fn has_files(&self) -> bool {
        !self.attachments.is_empty() || !self.base.cloud_links.is_empty() || self.forwarded
    }

    /// Gửi or a scheduled send was pressed: checks the recipients, the size and a forgotten
    /// attachment first; returns the intent to run, or `None` when the window shows why not.
    fn try_send(&mut self, intent: ComposeIntent) -> Option<ComposeIntent> {
        self.commit_recipients();
        self.suggesting = None;
        if let Some(why) = self.send_blocker() {
            self.blocked = Some(why);
            if self.to.first_invalid().is_some() || self.cc.first_invalid().is_some() || self.bcc.first_invalid().is_some() {
                self.show_cc |= !self.cc.chips.is_empty() || !self.bcc.chips.is_empty();
            }
            return None;
        }
        self.blocked = None;
        if !self.unfilled_ok {
            let left = vietmail_model::unfilled_placeholders(&self.subject, &self.text);
            if !left.is_empty() {
                self.unfilled = Some((left, true));
                self.reminder = None;
                self.pending_send = Some(intent);
                return None;
            }
        }
        self.unfilled = None;
        let acknowledged = matches!(intent, ComposeIntent::Send { acknowledge: true });
        if let Some(phrase) = needs_attachment_prompt(&self.subject, &self.text, self.has_files(), acknowledged) {
            self.reminder = Some(texts::error(&ErrorCode::PossibleMissingAttachment { matched_phrase: phrase }));
            self.pending_send = Some(intent);
            return None;
        }
        self.reminder = None;
        self.pending_send = None;
        Some(intent)
    }

    /// The body editor's widget id (to give the focus back after a toolbar button).
    fn body_id(&self) -> egui::Id {
        egui::Id::unique(("compose-body", self.draft))
    }

    /// Puts the focus back in the body with `chars` selected.
    fn focus_body(&self, ctx: &egui::Context, chars: (usize, usize)) {
        use egui::text::{CCursor, CCursorRange};
        let id = self.body_id();
        let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(chars.0), CCursor::new(chars.1))));
        state.store(ctx, id);
        ctx.memory_mut(|m| m.request_focus(id));
    }

    /// B / I / U: wraps or unwraps the selection and keeps it selected.
    fn format(&mut self, ctx: &egui::Context, marker: &str) {
        let (text, selection) = rich::toggle(&self.text, self.selection, marker);
        self.text = text;
        self.selection = Some(selection);
        self.rich = true;
        self.focus_body(ctx, selection);
    }

    /// Inserts `insert` at the caret (or the end), rich mode on.
    /// The emoji picker: a search box (focused when the picker opens) over the emoji, by group
    /// while the search is blank. Returns the emoji clicked, or the first match on Enter.
    fn emoji_picker(&mut self, ui: &mut egui::Ui) -> Option<&'static str> {
        const WIDTH: f32 = 300.0;
        ui.set_width(WIDTH);
        let search = ui.add(
            egui::TextEdit::singleline(&mut self.emoji_query)
                .hint_text(texts::compose::EMOJI_SEARCH)
                .desired_width(WIDTH),
        );
        let pass = ui.ctx().cumulative_pass_nr();
        if self.emoji_pass.is_none_or(|last| pass > last.saturating_add(1)) {
            self.emoji_query.clear();
            search.request_focus();
        }
        self.emoji_pass = Some(pass);
        let found = emoji::search(&self.emoji_query);
        if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            if let Some(first) = found.first() {
                return Some(first.glyph);
            }
            search.request_focus();
        }
        let mut picked = None;
        let mut grid = |ui: &mut egui::Ui, items: &[emoji::Emoji]| {
            ui.horizontal_wrapped(|ui| {
                ui.set_max_width(WIDTH);
                for e in items {
                    let name = e.keywords.split_whitespace().next().unwrap_or_default();
                    let button = egui::Button::new(egui::RichText::new(e.glyph).size(20.0)).frame(false);
                    if ui.add(button).on_hover_text(name).clicked() {
                        picked = Some(e.glyph);
                    }
                }
            });
        };
        egui::ScrollArea::vertical().max_height(280.0).auto_shrink([false, true]).show(ui, |ui| {
            if self.emoji_query.trim().is_empty() {
                for group in emoji::GROUPS {
                    ui.label(egui::RichText::new(group.name).weak());
                    grid(ui, group.emoji);
                    ui.add_space(4.0);
                }
            } else if found.is_empty() {
                ui.label(egui::RichText::new(texts::compose::EMOJI_NONE).weak());
            } else {
                grid(ui, &found);
            }
        });
        picked
    }

    fn insert(&mut self, ctx: &egui::Context, insert: &str) {
        let at = self.selection.map_or_else(|| self.text.chars().count(), |(_, end)| end);
        self.text = rich::wrap(&self.text, Some((at, at)), insert, "");
        let caret = at + insert.chars().count();
        self.selection = Some((caret, caret));
        self.focus_body(ctx, (caret, caret));
    }

    /// Moves an inline reply into the floating compose window while retaining the exact same
    /// draft id, recipients, Reply-To, subject, text, quoted history, signature, attachments and
    /// autosave state.
    pub fn expand(&mut self) {
        self.inline = None;
        self.mode = WindowMode::Normal;
    }

    /// Draws the compose editor inline directly under the selected message in the reading pane.
    pub fn show_inline(&mut self, ui: &mut egui::Ui, open: &mut bool, env: &ComposeEnv<'_>) -> Option<ComposeIntent> {
        use egui::RichText;
        let mut intent = None;
        let mut edited = false;
        let p = Palette::get(ui);
        let locked = self.busy || self.queued_intent.is_some();
        let frozen = env.dictation.is_some() || locked;
        let is_all = self.inline.is_some_and(|t| t.all);
        let frame = egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, p.brand))
            .corner_radius(theme::radius(theme::R))
            .inner_margin(egui::Margin::symmetric(14, 12));
        let outer = frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Compact inline header: Reply / Reply All label on left, Expand + Close on right.
            ui.horizontal(|ui| {
                let (icon, title) = if is_all {
                    (Icon::ReplyAll, texts::compose::INLINE_REPLY_ALL)
                } else {
                    (Icon::Reply, texts::compose::INLINE_REPLY)
                };
                icons::show(ui, icon, 16.0, p.brand);
                ui.label(theme::bold(title, theme::SIZE_BODY).color(p.heading));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::icon_button(ui, Icon::Close, texts::compose::CLOSE, 28.0).clicked() {
                        *open = false;
                    }
                    let expand_btn = ui
                        .add(
                            egui::Button::new((icons::atom(Icon::Maximize, 14.0), texts::compose::EXPAND))
                                .frame_when_inactive(false)
                                .small(),
                        )
                        .on_hover_text(texts::compose::EXPAND_TIP);
                    if expand_btn.clicked() {
                        intent = Some(ComposeIntent::Expand);
                    }
                });
            });
            if !*open || intent == Some(ComposeIntent::Expand) {
                return;
            }
            ui.separator();
            ui.scope(|ui| {
                if frozen {
                    ui.disable();
                }
                ui.spacing_mut().item_spacing.y = 2.0;
                if recipients::shows_from(env.accounts.len()) {
                    ui.horizontal(|ui| {
                        field_label(ui, texts::compose::FROM);
                        egui::ComboBox::from_id_salt(("inline-from", self.draft))
                            .selected_text(&self.from)
                            .show_ui(ui, |ui| {
                                for (id, addr) in env.accounts {
                                    if ui.selectable_label(*id == self.account, addr).clicked()
                                        && *id != self.account
                                    {
                                        intent = Some(ComposeIntent::ChangeFrom { to: *id });
                                    }
                                }
                            });
                    });
                    ui.separator();
                }
                edited |= self.recipient_row(ui, Field::To);
                if self.show_cc {
                    ui.separator();
                    edited |= self.recipient_row(ui, Field::Cc);
                    ui.separator();
                    edited |= self.recipient_row(ui, Field::Bcc);
                }
                if self.by_agent {
                    ui.add_space(4.0);
                    widgets::banner(ui, Tone::Wait, Some(Icon::Sparkles), |ui| {
                        ui.label(RichText::new(texts::compose::BY_AGENT).small())
                    });
                }
                ui.separator();
                self.body_contents(ui, env, &mut edited, 4);
            });
            ui.add_space(4.0);
            self.tools(ui, env, frozen, &mut intent, &mut edited);
            ui.add_space(4.0);
            ui.scope(|ui| {
                if frozen {
                    ui.disable();
                }
                self.footer(ui, env, locked, &mut intent);
            });
        });
        if env.dragging_files {
            drop_overlay(ui, outer.response.rect);
        }
        if edited {
            self.blocked = None;
            self.touch(Instant::now());
        }
        intent
    }

    /// Draws the window; returns what the user asked for.
    pub fn show(&mut self, ctx: &egui::Context, open: &mut bool, env: &ComposeEnv<'_>) -> Option<ComposeIntent> {
        let mut intent = None;
        let mut edited = false;
        let rect = frame_rect(self.mode, ctx.content_rect());
        let id = egui::Id::unique(("compose-window", self.draft));
        let style = ctx.global_style();
        let frame = egui::Frame::window(&style).inner_margin(0).corner_radius(theme::radius(theme::R_SM));
        if self.mode == WindowMode::Maximized {
            let modal = egui::Modal::new(id.with("maximized")).frame(frame).show(ctx, |ui| self.frame_contents(ui, rect, open, env, &mut intent, &mut edited));
            if modal.should_close() {
                self.mode = WindowMode::Normal;
            }
        } else {
            egui::Area::new(id).fixed_pos(rect.min).order(egui::Order::Middle).constrain(false).show(ctx, |ui| {
                frame.show(ui, |ui| self.frame_contents(ui, rect, open, env, &mut intent, &mut edited));
            });
        }
        if edited {
            self.blocked = None;
            self.touch(Instant::now());
        }
        intent
    }

    /// The window's contents at its exact size, with the drop overlay over them.
    fn frame_contents(
        &mut self,
        ui: &mut egui::Ui,
        rect: Rect,
        open: &mut bool,
        env: &ComposeEnv<'_>,
        intent: &mut Option<ComposeIntent>,
        edited: &mut bool,
    ) {
        ui.set_min_size(rect.size());
        ui.set_max_size(rect.size());
        self.contents(ui, open, env, intent, edited);
        if env.dragging_files && self.mode != WindowMode::Minimized {
            drop_overlay(ui, ui.min_rect());
        }
    }

    fn contents(
        &mut self,
        ui: &mut egui::Ui,
        open: &mut bool,
        env: &ComposeEnv<'_>,
        intent: &mut Option<ComposeIntent>,
        edited: &mut bool,
    ) {
        self.title_bar(ui, open);
        if self.mode == WindowMode::Minimized || !*open {
            return;
        }
        let locked = self.busy || self.queued_intent.is_some();
        // Read-only while an explicit save or send is running, so nothing typed meanwhile is
        // lost when the window closes or the engine's copy replaces it, and while dictating
        // (only the dictation controls stay live). Background autosave never locks typing.
        let frozen = env.dictation.is_some() || locked;
        let pad = egui::Margin::symmetric(12, 4);
        let none = egui::Frame::NONE.inner_margin(pad);
        egui::Panel::top(("compose-head", self.draft)).resizable(false).show_separator_line(false).frame(none).show(
            ui,
            |ui| {
                if frozen {
                    ui.disable();
                }
                self.head(ui, env, intent, edited);
            },
        );
        egui::Panel::bottom(("compose-foot", self.draft))
            .resizable(false)
            .show_separator_line(false)
            .frame(egui::Frame::NONE.inner_margin(egui::Margin { left: 12, right: 12, top: 4, bottom: 10 }))
            .show(ui, |ui| {
                if frozen {
                    ui.disable();
                }
                self.footer(ui, env, locked, intent);
            });
        egui::Panel::bottom(("compose-tools", self.draft))
            .resizable(false)
            .show_separator_line(false)
            .frame(none)
            .show(ui, |ui| self.tools(ui, env, frozen, intent, edited));
        egui::CentralPanel::no_frame().show(ui, |ui| {
            if frozen {
                ui.disable();
            }
            egui::Frame::NONE.inner_margin(pad).show(ui, |ui| self.body(ui, env, edited));
        });
    }

    /// The dark title bar: the subject (or "Thư mới"), minimize, maximize / restore, close. A
    /// click on the bar minimizes the window or opens it again.
    fn title_bar(&mut self, ui: &mut egui::Ui, open: &mut bool) {
        use egui::{Align, Layout, Sense, UiBuilder};
        let p = Palette::get(ui);
        let width = ui.available_width();
        let (bar, response) = ui.allocate_exact_size(Vec2::new(width, TITLE_HEIGHT), Sense::click());
        let bg = if p.dark { Color32::from_rgb(0x2b, 0x30, 0x38) } else { Color32::from_rgb(0x40, 0x44, 0x4b) };
        let r = theme::radius(theme::R_SM);
        let rounding = if self.mode == WindowMode::Minimized { r } else { egui::CornerRadius { sw: 0, se: 0, ..r } };
        ui.painter().rect_filled(bar, rounding, bg);
        let title = if self.subject.trim().is_empty() { texts::compose::NEW_MESSAGE } else { self.subject.trim() };
        let mut buttons = ui.new_child(UiBuilder::new().max_rect(bar.shrink2(Vec2::new(8.0, 4.0))).layout(Layout::right_to_left(Align::Center)));
        buttons.visuals_mut().override_text_color = Some(Color32::WHITE);
        let mut mode = self.mode;
        if title_button(&mut buttons, Icon::Close, texts::compose::CLOSE) {
            *open = false;
        }
        let (icon, tip) = if self.mode == WindowMode::Maximized {
            (Icon::Restore, texts::compose::RESTORE)
        } else {
            (Icon::Maximize, texts::compose::MAXIMIZE)
        };
        if title_button(&mut buttons, icon, tip) {
            mode = if self.mode == WindowMode::Maximized { WindowMode::Normal } else { WindowMode::Maximized };
        }
        let min_tip = if self.mode == WindowMode::Minimized { texts::compose::RESTORE } else { texts::compose::MINIMIZE };
        if title_button(&mut buttons, Icon::Minimize, min_tip) {
            mode = if self.mode == WindowMode::Minimized { WindowMode::Normal } else { WindowMode::Minimized };
        }
        let room = buttons.available_width() - 8.0;
        let text = widgets::one_line(ui, title, egui::FontId::new(theme::SIZE_BODY, theme::bold_family()), Color32::WHITE, room);
        ui.painter().galley(egui::pos2(bar.left() + 14.0, bar.center().y - text.size().y / 2.0), text, Color32::WHITE);
        if mode == self.mode && response.clicked() {
            mode = if self.mode == WindowMode::Minimized { WindowMode::Normal } else { WindowMode::Minimized };
        }
        self.mode = mode;
    }

    /// From (with two accounts or more), the recipients and the subject.
    fn head(&mut self, ui: &mut egui::Ui, env: &ComposeEnv<'_>, intent: &mut Option<ComposeIntent>, edited: &mut bool) {
        use egui::{RichText, TextEdit};
        ui.spacing_mut().item_spacing.y = 2.0;
        if recipients::shows_from(env.accounts.len()) {
            ui.horizontal(|ui| {
                field_label(ui, texts::compose::FROM);
                egui::ComboBox::from_id_salt(("compose-from", self.draft)).selected_text(&self.from).show_ui(ui, |ui| {
                    for (id, addr) in env.accounts {
                        if ui.selectable_label(*id == self.account, addr).clicked() && *id != self.account {
                            *intent = Some(ComposeIntent::ChangeFrom { to: *id });
                        }
                    }
                });
            });
            ui.separator();
        }
        *edited |= self.recipient_row(ui, Field::To);
        if self.show_cc {
            ui.separator();
            *edited |= self.recipient_row(ui, Field::Cc);
            ui.separator();
            *edited |= self.recipient_row(ui, Field::Bcc);
        }
        ui.separator();
        let mut preview = env.dictation.filter(|s| s.target == DictationTarget::Subject).and_then(|s| s.preview.clone());
        let output = TextEdit::singleline(preview.as_mut().unwrap_or(&mut self.subject))
            .hint_text(texts::compose::SUBJECT)
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .show(ui);
        if env.dictation.is_none() {
            *edited |= output.response.changed();
            if output.response.has_focus()
                && let Some(range) = output.cursor_range
            {
                self.caret = Some((DictationTarget::Subject, range.primary.index.0));
            }
        }
        ui.separator();
        if self.by_agent {
            widgets::banner(ui, Tone::Wait, Some(Icon::Sparkles), |ui| ui.label(RichText::new(texts::compose::BY_AGENT).small()));
        }
    }

    fn field(&mut self, which: Field) -> &mut RecipientField {
        match which {
            Field::To => &mut self.to,
            Field::Cc => &mut self.cc,
            Field::Bcc => &mut self.bcc,
        }
    }

    /// One recipient row: label, chips, the text being typed, and the suggestion list under it.
    /// Returns whether the field changed.
    #[allow(clippy::too_many_lines)] // chips, keys, suggestions and the Cc/Bcc link of one row
    fn recipient_row(&mut self, ui: &mut egui::Ui, which: Field) -> bool {
        use egui::{Key, Modifiers, TextEdit};
        let label = match which {
            Field::To => texts::compose::TO,
            Field::Cc => "Cc",
            Field::Bcc => "Bcc",
        };
        let input_id = egui::Id::unique(("compose-recipient", self.draft, label));
        let has_focus = ui.memory(|m| m.has_focus(input_id));
        // Suggestions for the text typed in this field, if its list is open.
        let others: [&RecipientField; 3] = [&self.to, &self.cc, &self.bcc];
        let query = match which {
            Field::To => &self.to.input,
            Field::Cc => &self.cc.input,
            Field::Bcc => &self.bcc.input,
        };
        let hits: Vec<EmailAddress> =
            recipients::suggest(&self.people, query, &others, recipients::SUGGESTIONS).into_iter().cloned().collect();
        let open_here = self.suggesting.filter(|(f, _)| *f == which).map(|(_, i)| i.min(hits.len().saturating_sub(1)));
        let mut changed = false;
        let mut picked = None;
        // Keys the list takes while it is open (before the text field sees them).
        if has_focus && let Some(i) = open_here.filter(|_| !hits.is_empty()) {
            let (down, up, enter, esc) = ui.input_mut(|inp| {
                (
                    inp.consume_key(Modifiers::NONE, Key::ArrowDown),
                    inp.consume_key(Modifiers::NONE, Key::ArrowUp),
                    inp.consume_key(Modifiers::NONE, Key::Enter) || inp.consume_key(Modifiers::NONE, Key::Tab),
                    inp.consume_key(Modifiers::NONE, Key::Escape),
                )
            });
            if down {
                self.suggesting = Some((which, (i + 1) % hits.len()));
            } else if up {
                self.suggesting = Some((which, (i + hits.len() - 1) % hits.len()));
            } else if enter {
                picked = hits.get(i).cloned();
            } else if esc {
                self.suggesting = None;
            }
        }
        if has_focus && self.field(which).input.is_empty() && ui.input(|i| i.key_pressed(Key::Backspace)) {
            changed |= self.field(which).pop_last().is_some();
        }
        let mut input_rect = None;
        let mut lost_focus = false;
        let mut show_cc = false;
        ui.horizontal(|ui| {
            field_label(ui, label);
            let link_room = if which == Field::To && !self.show_cc { 64.0 } else { 0.0 };
            let width = (ui.available_width() - link_room).max(120.0);
            ui.allocate_ui_with_layout(
                Vec2::new(width, 0.0),
                egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(4.0, 4.0);
                    let field = self.field(which);
                    let mut remove = None;
                    let mut edit = None;
                    for (i, chip) in field.chips.iter().enumerate() {
                        let (body, x) = chip_widget(ui, chip);
                        if x {
                            remove = Some(i);
                        } else if body.double_clicked() {
                            edit = Some(i);
                        }
                    }
                    if let Some(i) = remove {
                        field.remove(i);
                        changed = true;
                    }
                    if let Some(i) = edit {
                        field.edit(i);
                        ui.memory_mut(|m| m.request_focus(input_id));
                        changed = true;
                    }
                    let hint = if field.chips.is_empty() { texts::compose::RECIPIENTS_HINT } else { "" };
                    let response = ui.add(
                        TextEdit::singleline(&mut field.input)
                            .id(input_id)
                            .frame(egui::Frame::NONE)
                            .hint_text(hint)
                            .desired_width(ui.available_width().max(120.0)),
                    );
                    if response.changed() {
                        changed = true;
                        changed |= field.commit_separated();
                    }
                    lost_focus = response.lost_focus();
                    input_rect = Some(response.rect);
                },
            );
            if which == Field::To && !self.show_cc {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    show_cc = ui.link(texts::compose::CC_BCC).on_hover_text(texts::compose::CC_BCC_HINT).clicked();
                });
            }
        });
        if show_cc {
            self.show_cc = true;
        }
        let pointer_on_list = self
            .suggest_rect
            .zip(ui.ctx().pointer_latest_pos())
            .is_some_and(|(rect, pos)| rect.contains(pos) && self.suggesting.is_some_and(|(f, _)| f == which));
        // Leaving the field turns what was typed into chips (unless the click is on the list).
        if lost_focus && !pointer_on_list {
            changed |= self.field(which).commit();
            if self.suggesting.is_some_and(|(f, _)| f == which) {
                self.suggesting = None;
            }
        }
        let typing = ui.memory(|m| m.has_focus(input_id)) && !self.field(which).input.trim().is_empty();
        if typing && self.suggesting.is_none_or(|(f, _)| f != which) {
            self.suggesting = Some((which, 0));
        } else if !typing && !pointer_on_list && self.suggesting.is_some_and(|(f, _)| f == which) {
            self.suggesting = None;
        }
        // The list under the field.
        if let (Some((f, highlight)), Some(rect)) = (self.suggesting, input_rect)
            && f == which
            && !hits.is_empty()
        {
            let screen = ui.ctx().content_rect();
            let suggest_w = (screen.width() - 24.0).clamp(180.0, 300.0);
            let area = egui::Area::new(input_id.with("suggest"))
                .fixed_pos(rect.left_bottom() + Vec2::new(0.0, 2.0))
                .constrain_to(screen.shrink(4.0))
                .order(egui::Order::Foreground)
                .show(ui.ctx(), |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_min_width(suggest_w);
                        ui.set_max_width((screen.width() - 16.0).max(180.0));
                        for (i, person) in hits.iter().enumerate() {
                            let text = match person.name.as_deref() {
                                Some(name) if !name.trim().is_empty() => format!("{name}  ·  {}", person.addr),
                                _ => person.addr.clone(),
                            };
                            if ui.selectable_label(i == highlight.min(hits.len() - 1), text).clicked() {
                                picked = Some(person.clone());
                            }
                        }
                    });
                });
            self.suggest_rect = Some(area.response.rect);
        } else if self.suggesting.is_none() {
            self.suggest_rect = None;
        }
        if let Some(person) = picked {
            self.field(which).pick(person);
            self.suggesting = None;
            self.suggest_rect = None;
            ui.memory_mut(|m| m.request_focus(input_id));
            changed = true;
        }
        changed
    }

    /// The dictation controls, banners over the toolbar, then the toolbar: B, I, U, list, link.
    /// `frozen`: everything but the dictation controls is read-only.
    fn tools(
        &mut self,
        ui: &mut egui::Ui,
        env: &ComposeEnv<'_>,
        frozen: bool,
        intent: &mut Option<ComposeIntent>,
        edited: &mut bool,
    ) {
        use egui::RichText;
        if let Some(session) = env.dictation {
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!session.pending && !session.polling, |ui| {
                    if session.paused {
                        if ui.button((icons::atom(Icon::Mic, 16.0), "Tiếp tục đọc chính tả")).clicked() {
                            *intent = Some(ComposeIntent::StartDictation);
                        }
                    } else if ui.button("Tạm dừng").clicked() {
                        *intent = Some(ComposeIntent::PauseDictation);
                    }
                    if ui.button("Dừng đọc chính tả").clicked() {
                        *intent = Some(ComposeIntent::StopDictation);
                    }
                });
                if session.pending {
                    ui.spinner();
                }
            });
        }
        if frozen {
            ui.disable();
        }
        // A size refusal is drawn from the files as they are now (below), never from a stale text.
        if let Some(why) = self.blocked.clone().filter(|why| !texts::compose::is_too_large(why)) {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(why));
        }
        if let Some(over) = self.oversize() {
            self.oversize_banner(ui, &over, env.cloud_upload, intent, edited);
        }
        if let Some((left, focus)) = self.unfilled.as_mut() {
            let answer = crate::template_fill::unfilled_banner(ui, left, *focus);
            *focus = false;
            match answer {
                Some(true) => {
                    self.unfilled = None;
                    self.unfilled_ok = true;
                    if let Some(pending) = self.pending_send.take() {
                        *intent = self.try_send(pending);
                    }
                }
                Some(false) => {
                    self.unfilled = None;
                    self.pending_send = None;
                }
                None => {}
            }
        }
        if let Some(reminder) = self.reminder.clone() {
            widgets::banner(ui, Tone::Wait, Some(Icon::Paperclip), |ui| {
                ui.label(RichText::new(reminder).strong());
                ui.horizontal(|ui| {
                    if ui.button(texts::compose::SEND_ANYWAY).clicked() {
                        let next = match self.pending_send.take() {
                            Some(ComposeIntent::SendAt { at }) => ComposeIntent::SendAt { at },
                            _ => ComposeIntent::Send { acknowledge: true },
                        };
                        self.reminder = None;
                        *intent = Some(next);
                    }
                    if ui.button(texts::compose::BACK_TO_ATTACH).clicked() {
                        self.reminder = None;
                        self.pending_send = None;
                    }
                });
            });
        }
        if self.rewrite_tools(ui) {
            *edited = true;
        }
        if self.assist_tools(ui) {
            *edited = true;
        }
        if let Some(hint) = self.hint.clone() {
            widgets::banner(ui, Tone::Info, Some(Icon::Info), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(hint);
                    if ui.small_button(texts::compose::DISMISS).clicked() {
                        self.hint = None;
                    }
                });
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            let ctx = ui.ctx().clone();
            if tool_button(ui, RichText::new("B").family(theme::bold_family()), texts::compose::BOLD) {
                self.format(&ctx, "**");
                *edited = true;
            }
            if tool_button(ui, RichText::new("I").italics(), texts::compose::ITALIC) {
                self.format(&ctx, "*");
                *edited = true;
            }
            if tool_button(ui, RichText::new("U").underline(), texts::compose::UNDERLINE) {
                self.format(&ctx, "__");
                *edited = true;
            }
            if widgets::icon_button(ui, Icon::List, texts::compose::LIST, 28.0).clicked() {
                let caret = self.selection.map_or_else(|| self.text.chars().count(), |(_, end)| end);
                let (text, caret) = rich::bullet(&self.text, caret);
                self.text = text;
                self.rich = true;
                self.selection = Some((caret, caret));
                self.focus_body(&ctx, (caret, caret));
                *edited = true;
            }
            sticky_menu(ui, icons::atom(Icon::Link, 16.0), |ui| {
                ui.label(texts::compose::LINK_PROMPT);
                let (_, enter) = popup_field(ui, egui::TextEdit::singleline(&mut self.link_url).desired_width(240.0));
                if ui.button(texts::compose::LINK_INSERT).clicked() || enter {
                    let url = self.link_url.trim().to_owned();
                    match self.selection.filter(|(s, e)| s < e) {
                        Some(_) => {
                            let (start, end) = self.selection.unwrap_or_default();
                            self.text = rich::wrap(&self.text, self.selection, "[", &format!("]({url})"));
                            self.selection = Some((start + 1, end + 1));
                        }
                        None => self.insert(&ctx, &format!("[{url}]({url})")),
                    }
                    self.rich = true;
                    *edited = true;
                    ui.close();
                }
            });
        });
    }

    /// A spelling mistake in the body: its suggestion on hover; on a right-click, a menu of the
    /// suggestions (one replaces the word) and "Bỏ qua".
    fn spelling_menu(&mut self, output: &egui::text_edit::TextEditOutput, edited: &mut bool) {
        let response: &egui::Response = &output.response;
        let at = |pos: egui::Pos2| {
            let chars = output.galley.cursor_from_pos(pos - output.galley_pos).index.0;
            self.text.char_indices().nth(chars).map_or(self.text.len(), |(b, _)| b)
        };
        if response.secondary_clicked() {
            self.spelling.menu = response.interact_pointer_pos().and_then(|p| self.spelling.at(at(p)));
        } else if let Some(i) = response.hover_pos().and_then(|p| self.spelling.at(at(p)))
            && let Some(m) = self.spelling.mistakes().get(i)
        {
            response.clone().on_hover_text_at_pointer(texts::compose::spelling_tip(m.suggestions.first()));
        }
        let Some(i) = self.spelling.menu else { return };
        let Some(m) = self.spelling.mistakes().get(i).cloned() else {
            self.spelling.menu = None;
            return;
        };
        response.context_menu(|ui| {
            if m.suggestions.is_empty() {
                ui.label(egui::RichText::new(texts::compose::SPELLING_NO_SUGGESTION).weak());
            }
            for suggestion in m.suggestions.iter().take(6) {
                if ui.button(egui::RichText::new(suggestion).strong()).clicked() {
                    self.spelling.replace(&mut self.text, i, suggestion);
                    self.selection = None;
                    *edited = true;
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(texts::compose::SPELLING_IGNORE).clicked() {
                self.spelling.ignore(i);
                ui.close();
            }
        });
    }

    /// The body, the signature under it, the quoted history behind "•••", and the files.
    fn body(&mut self, ui: &mut egui::Ui, env: &ComposeEnv<'_>, edited: &mut bool) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            self.body_contents(ui, env, edited, 8);
        });
    }

    /// Shared body, signature, collapsible quoted history and attachment chips for both the
    /// floating compose window and the inline reply card.
    fn body_contents(&mut self, ui: &mut egui::Ui, env: &ComposeEnv<'_>, edited: &mut bool, rows: usize) {
        use egui::{RichText, TextEdit};
        let id = self.body_id();
        let mut preview = env.dictation.filter(|s| s.target == DictationTarget::Body).and_then(|s| s.preview.clone());
        let rich_view = self.rich && preview.is_none();
        if preview.is_none() {
            self.spelling.sync(&self.text);
        }
        let marked = preview.is_none() && !self.spelling.mistakes().is_empty();
        let rich = self.rich;
        let spelling = &self.spelling;
        let mut layouter = |ui: &egui::Ui, buf: &dyn egui::TextBuffer, wrap_width: f32| {
            let text = buf.as_str();
            let job = body_job(ui, text, wrap_width, rich, &spelling.ranges_for(text));
            ui.fonts_mut(|f| f.layout_job(job))
        };
        let mut edit = TextEdit::multiline(preview.as_mut().unwrap_or(&mut self.text))
            .id(id)
            .frame(egui::Frame::NONE)
            .hint_text(if self.assist.offered() { texts::compose::BODY_HINT_AI } else { texts::compose::BODY_HINT })
            .desired_width(f32::INFINITY)
            .desired_rows(rows)
            .lock_focus(true);
        if rich_view || marked {
            edit = edit.layouter(&mut layouter);
        }
        let output = edit.show(ui);
        if marked {
            self.spelling_menu(&output, edited);
        }
        if env.dictation.is_none() {
            *edited |= output.response.changed();
            if output.response.has_focus()
                && let Some(range) = output.cursor_range
            {
                let r = range.as_sorted_char_range();
                self.selection = Some((r.start.0, r.end.0));
                self.caret = Some((DictationTarget::Body, range.primary.index.0));
            }
        }
        // The signature: edited here for this message only; the engine puts it above the
        // quoted history when sending.
        ui.add_space(6.0);
        ui.label(RichText::new("--").weak());
        *edited |= ui
            .add(
                TextEdit::multiline(&mut self.signature)
                    .frame(egui::Frame::NONE)
                    .hint_text(texts::compose::SIGNATURE_HINT)
                    .desired_width(f32::INFINITY)
                    .desired_rows(1),
            )
            .on_hover_text(texts::compose::SIGNATURE_TIP)
            .changed();
        if !self.history.is_empty() {
            ui.add_space(4.0);
            if ui
                .small_button("•••")
                .on_hover_text(if self.show_history { texts::compose::HIDE_HISTORY } else { texts::compose::SHOW_HISTORY })
                .clicked()
            {
                self.show_history = !self.show_history;
            }
            if self.show_history {
                *edited |= ui
                    .add(TextEdit::multiline(&mut self.history).frame(egui::Frame::NONE).desired_width(f32::INFINITY))
                    .changed();
            }
        }
        if !self.attachments.is_empty() || !self.base.cloud_links.is_empty() || self.uploads > 0 {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let mut remove = None;
                for (i, a) in self.attachments.iter().enumerate() {
                    let text = format!("{}  ({})", a.filename, size_label(blob_size(&a.blob)));
                    if ui
                        .button((icons::atom(Icon::Paperclip, 14.0), text, icons::atom(Icon::Close, 12.0)))
                        .on_hover_text(texts::compose::REMOVE_FILE)
                        .clicked()
                    {
                        remove = Some(i);
                    }
                }
                if let Some(i) = remove {
                    self.attachments.remove(i);
                    *edited = true;
                }
                if self.uploads > 0 {
                    ui.spinner();
                }
            });
            let mut remove = None;
            for (i, link) in self.base.cloud_links.iter().enumerate() {
                ui.horizontal(|ui| {
                    let muted = ui.visuals().weak_text_color();
                    icons::show(ui, Icon::Link, 14.0, muted);
                    if widgets::icon_button(ui, Icon::Close, texts::compose::REMOVE_LINK, 20.0).clicked() {
                        remove = Some(i);
                    }
                    ui.add(egui::Label::new(RichText::new(format!("{} — {}", link.filename, link.url)).weak()).truncate());
                });
            }
            if let Some(i) = remove {
                self.base.cloud_links.remove(i);
                *edited = true;
            }
        }
    }

    /// Gửi with its send-later menu, files, pictures, "…", the save status and the bin.
    #[allow(clippy::too_many_lines)] // one row of controls, each with its own small menu
    fn footer(&mut self, ui: &mut egui::Ui, env: &ComposeEnv<'_>, locked: bool, intent: &mut Option<ComposeIntent>) {
        use egui::RichText;
        ui.horizontal(|ui| {
            ui.add_enabled_ui(!locked, |ui| {
                ui.spacing_mut().item_spacing.x = 1.0;
                if widgets::button(ui, Kind::Primary, Some(Icon::Send), texts::compose::SEND, 34.0).clicked() {
                    *intent = self.try_send(ComposeIntent::Send { acknowledge: false });
                }
                sticky_menu(ui, icons::atom(Icon::ChevronDown, 16.0), |ui| {
                    ui.set_min_width(260.0);
                    ui.label(RichText::new(texts::compose::SCHEDULE).strong());
                    ui.label(RichText::new(send_later::schedule_note(self.server_schedule)).small().weak());
                    for (label, at) in send_later::quick_times(env.now) {
                        let text = format!("{label} · {}", texts::date_time(at));
                        if ui.add(egui::Button::new((icons::atom(Icon::Clock, 14.0), text)).frame(false)).clicked() {
                            *intent = self.try_send(ComposeIntent::SendAt { at });
                            ui.close();
                        }
                    }
                    ui.separator();
                    match self.picker {
                        None => {
                            let pick = egui::Button::new((icons::atom(Icon::Calendar, 14.0), texts::compose::PICK_TIME)).frame(false);
                            if ui.add(pick).clicked() {
                                self.picker = Some(Picker::starting(env.now));
                                self.picker_error = None;
                            }
                        }
                        Some(mut picker) => {
                            if let Some(at) = calendar(ui, &mut picker, env.now, texts::compose::SCHEDULE_SEND) {
                                match send_later::at_local(picker.year, picker.month, picker.day, picker.hour, picker.minute) {
                                    Some(at_time) if at && send_later::validate_pick(at_time, env.now).is_none() => {
                                        *intent = self.try_send(ComposeIntent::SendAt { at: at_time });
                                        self.picker = None;
                                        ui.close();
                                        return;
                                    }
                                    Some(at_time) if at => self.picker_error = send_later::validate_pick(at_time, env.now),
                                    _ => {}
                                }
                            }
                            if let Some(err) = self.picker_error {
                                ui.label(RichText::new(err).color(Palette::get(ui).danger).small());
                            }
                            self.picker = Some(picker);
                        }
                    }
                });
            });
            ui.add_space(8.0);
            ui.add_enabled_ui(!locked, |ui| {
                if widgets::icon_button(ui, Icon::Paperclip, texts::compose::ATTACH, 30.0).clicked() {
                    *intent = Some(ComposeIntent::AttachFiles { images: false });
                }
                if widgets::icon_button(ui, Icon::Image, texts::compose::ATTACH_IMAGE, 30.0).clicked() {
                    *intent = Some(ComposeIntent::AttachFiles { images: true });
                }
                self.more_menu(ui, env, intent);
            });
            if self.security.protocol.is_some() && (self.security.sign || self.security.encrypt) {
                let what = match (self.security.sign, self.security.encrypt) {
                    (true, true) => "ký số và mã hóa",
                    (true, false) => "ký số",
                    _ => "mã hóa",
                };
                icons::show(ui, Icon::Lock, 16.0, Palette::get(ui).ok_fg).on_hover_text(format!("Thư sẽ được {what} khi gửi."));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_enabled_ui(!locked, |ui| {
                    if widgets::icon_button(ui, Icon::Trash, texts::compose::DISCARD, 30.0).clicked() {
                        *intent = Some(ComposeIntent::Discard);
                    }
                });
                if locked || self.uploads > 0 {
                    ui.spinner();
                }
                if self.closing {
                    ui.add(egui::Label::new(RichText::new(texts::compose::SAVING_BEFORE_CLOSE).weak().small()).truncate());
                } else if self.autosaving {
                    ui.add(egui::Label::new(RichText::new(texts::compose::AUTOSAVING).weak().small()).truncate());
                } else if self.autosave_error {
                    let danger = Palette::get(ui).danger;
                    ui.add(egui::Label::new(RichText::new(texts::compose::AUTOSAVE_FAILED).color(danger).small()).truncate());
                } else if self.saved_at.is_some() && !self.has_unsaved_changes() {
                    ui.add(egui::Label::new(RichText::new(texts::compose::AUTOSAVED).weak().small()).truncate());
                }
            });
        });
    }

    /// "…": spelling, salutation, dictation, table, emoji, templates, security, options.
    fn more_menu(&mut self, ui: &mut egui::Ui, env: &ComposeEnv<'_>, intent: &mut Option<ComposeIntent>) {
        let ctx = ui.ctx().clone();
        let mut edited = false;
        sticky_menu(ui, icons::atom(Icon::More, 18.0), |ui| {
            ui.set_min_width(220.0);
            if widgets::menu_item(ui, Icon::Check, texts::compose::SPELLING).clicked() {
                *intent = Some(ComposeIntent::SpellCheck);
                ui.close();
            }
            if widgets::menu_item(ui, Icon::Pen, texts::compose::SALUTATION).clicked() {
                *intent = Some(ComposeIntent::CheckSalutation);
                ui.close();
            }
            if self.rewrite.offered() {
                ui.menu_button(crate::ai::REWRITE_MENU, |ui| {
                    for (tone, label) in crate::ai::REWRITE_TONES {
                        if ui.button(label).clicked() {
                            self.rewrite.rewrite_now(tone, self.account, self.draft, &self.text, self.security.encrypt);
                            ui.close();
                        }
                    }
                    ui.separator();
                    ui.label(egui::RichText::new("Gửi cho").small().weak());
                    for (audience, label) in crate::ai::REWRITE_AUDIENCES {
                        ui.radio_value(self.rewrite.audience_mut(), audience, label);
                    }
                });
            }
            if self.assist.offered() && widgets::menu_item(ui, Icon::Sparkles, crate::ai_compose::MENU).clicked() {
                self.assist.open();
                ui.close();
            }
            if env.dictation.is_none() {
                let item = ui
                    .add_enabled_ui(!env.dictation_unavailable, |ui| widgets::menu_item(ui, Icon::Mic, texts::compose::DICTATE))
                    .inner
                    .on_disabled_hover_text(texts::DICTATION_UNAVAILABLE);
                if item.clicked() {
                    *intent = Some(ComposeIntent::StartDictation);
                    ui.close();
                }
            }
            ui.separator();
            if widgets::menu_item(ui, Icon::Table, texts::compose::TABLE).clicked() {
                self.insert(&ctx, rich::TABLE_TEMPLATE);
                self.rich = true;
                edited = true;
                ui.close();
            }
            ui.menu_button((icons::atom(Icon::Smile, 16.0), texts::compose::EMOJI), |ui| {
                if let Some(e) = self.emoji_picker(ui) {
                    self.insert(&ctx, e);
                    edited = true;
                    ui.close();
                }
            });
            ui.menu_button((icons::atom(Icon::Template, 16.0), texts::compose::TEMPLATES), |ui| {
                if widgets::menu_item(ui, Icon::Plus, texts::compose::SAVE_TEMPLATE).clicked() {
                    *intent = Some(ComposeIntent::SaveTemplate);
                    ui.close();
                }
                if !env.templates.is_empty() {
                    ui.separator();
                    ui.label(egui::RichText::new(texts::compose::USE_TEMPLATE).weak());
                    for (name, kind) in env.templates {
                        if widgets::menu_item(ui, Icon::Template, name).clicked() {
                            *intent = Some(ComposeIntent::UseTemplate { kind: kind.clone() });
                            ui.close();
                        }
                    }
                }
            });
            ui.separator();
            ui.menu_button((icons::atom(Icon::Lock, 16.0), texts::compose::SECURITY), |ui| {
                edited |= ui.radio_value(&mut self.security.protocol, None, "Không").changed();
                edited |= ui.radio_value(&mut self.security.protocol, Some(SecureProtocol::Smime), "S/MIME").changed();
                edited |= ui.radio_value(&mut self.security.protocol, Some(SecureProtocol::OpenPgp), "OpenPGP").changed();
                ui.add_enabled_ui(self.security.protocol.is_some(), |ui| {
                    edited |= ui.checkbox(&mut self.security.sign, "Ký số").changed();
                    edited |= ui.checkbox(&mut self.security.encrypt, "Mã hóa").changed();
                });
            });
            ui.menu_button((icons::atom(Icon::Sliders, 16.0), texts::compose::OPTIONS), |ui| {
                edited |= ui
                    .checkbox(&mut self.read_receipt, "Yêu cầu xác nhận đã đọc")
                    .on_hover_text("Người nhận có thể không gửi xác nhận.")
                    .changed();
                let mut plain = !self.rich;
                if ui.checkbox(&mut plain, texts::compose::PLAIN_TEXT).on_hover_text(texts::compose::PLAIN_TEXT_TIP).changed() {
                    self.rich = !plain;
                    edited = true;
                }
                ui.label("Trả lời trực tiếp tới");
                let field = egui::TextEdit::singleline(&mut self.reply_to)
                    .hint_text("trống: trả lời về địa chỉ gửi")
                    .desired_width(260.0);
                edited |= ui.add(field).changed();
            });
        });
        if edited {
            self.blocked = None;
            self.touch(Instant::now());
        }
    }
}

/// One part of a time of day, `0..end`: − and + change it by `step` (round the clock), and the
/// number between them can be typed. No list to unfold: egui keeps one popup open at a time, so
/// a list inside the "Gửi sau" menu would close the menu.
fn time_part(ui: &mut egui::Ui, value: &mut u32, end: u32, step: u32, unit: &str) -> bool {
    let before = *value;
    ui.spacing_mut().item_spacing.x = 3.0;
    if ui.button("−").on_hover_text(format!("Giảm {step} {unit}")).clicked() {
        *value = (*value + end - step) % end;
    }
    let number = egui::DragValue::new(value)
        .range(0..=end - 1)
        .speed(0.1)
        .custom_formatter(|n, _| format!("{n:02.0}"));
    ui.add(number).on_hover_text(format!("Bấm để gõ {unit}"));
    if ui.button("+").on_hover_text(format!("Tăng {step} {unit}")).clicked() {
        *value = (*value + step) % end;
    }
    *value != before
}

/// The month calendar and hour / minute of "Chọn ngày giờ…"; `Some(true)` when the `action`
/// button ("Hẹn gửi", "Tạm ẩn") was pressed, `Some(false)` when something changed.
pub(crate) fn calendar(ui: &mut egui::Ui, picker: &mut Picker, now: UtcTimestamp, action: &str) -> Option<bool> {
    use egui::RichText;
    let today = send_later::local(now);
    let mut changed = false;
    ui.horizontal(|ui| {
        let past = (picker.year, picker.month) <= (today.year, today.month);
        if ui.add_enabled(!past, egui::Button::new("‹")).clicked() {
            (picker.year, picker.month) = send_later::shift_month(picker.year, picker.month, false);
            changed = true;
        }
        ui.label(RichText::new(format!("Tháng {}/{}", picker.month, picker.year)).strong());
        if ui.button("›").clicked() {
            (picker.year, picker.month) = send_later::shift_month(picker.year, picker.month, true);
            changed = true;
        }
    });
    egui::Grid::new("compose-calendar").spacing([2.0, 2.0]).show(ui, |ui| {
        for name in ["T2", "T3", "T4", "T5", "T6", "T7", "CN"] {
            ui.label(RichText::new(name).weak().small());
        }
        ui.end_row();
        for week in send_later::month_grid(picker.year, picker.month) {
            if week.iter().all(Option::is_none) {
                continue;
            }
            for day in week {
                match day {
                    Some(d) => {
                        let d = u32::from(d);
                        let past = (picker.year, picker.month, d) < (today.year, today.month, today.day);
                        let selected = d == picker.day;
                        let button = egui::Button::selectable(selected, format!("{d:>2}")).min_size(Vec2::new(28.0, 22.0));
                        if ui.add_enabled(!past, button).clicked() {
                            picker.day = d;
                            changed = true;
                        }
                    }
                    None => {
                        ui.label("");
                    }
                }
            }
            ui.end_row();
        }
    });
    ui.horizontal(|ui| {
        ui.label("Lúc");
        changed |= time_part(ui, &mut picker.hour, 24, 1, "giờ");
        ui.label(":");
        changed |= time_part(ui, &mut picker.minute, 60, 5, "phút");
    });
    // The month changed under a day it does not have (31 → 30).
    if send_later::at_local(picker.year, picker.month, picker.day, 0, 0).is_none() {
        picker.day = 1;
    }
    let schedule = widgets::button(ui, Kind::Primary, Some(Icon::Clock), action, 30.0).clicked();
    (schedule || changed).then_some(schedule)
}

/// A label in front of a field row, the same width for all.
fn field_label(ui: &mut egui::Ui, text: &str) {
    let muted = Palette::get(ui).muted_fg;
    ui.add_sized(Vec2::new(44.0, 22.0), egui::Label::new(egui::RichText::new(text).color(muted)));
}

/// A recipient chip: its label (hover: the address) and an ×; returns the label's response
/// and whether × was pressed.
fn chip_widget(ui: &mut egui::Ui, chip: &Chip) -> (egui::Response, bool) {
    use egui::{RichText, Sense};
    let p = Palette::get(ui);
    let (bg, fg) = if chip.valid { (p.muted, p.heading) } else { p.tone(Tone::Bad) };
    egui::Frame::new()
        .fill(bg)
        .corner_radius(theme::radius(theme::R_PILL))
        .inner_margin(egui::Margin { left: 10, right: 4, top: 2, bottom: 2 })
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.horizontal(|ui| {
                let tip = if chip.valid { chip.addr.addr.clone() } else { texts::compose::bad_chip(&chip.addr.addr) };
                let body = ui.add(egui::Label::new(RichText::new(chip.label()).color(fg)).sense(Sense::click())).on_hover_text(tip);
                let x = ui
                    .add(egui::Button::new(icons::atom(Icon::Close, 10.0)).frame(false).small())
                    .on_hover_text(texts::compose::REMOVE_RECIPIENT)
                    .clicked();
                (body, x)
            })
            .inner
        })
        .inner
}

/// A button of the dark title bar; returns whether it was clicked.
fn title_button(ui: &mut egui::Ui, icon: Icon, tooltip: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), egui::Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, theme::radius(theme::R_SM), Color32::from_white_alpha(36));
    }
    icons::paint(ui.painter(), Rect::from_center_size(rect.center(), Vec2::splat(16.0)), icon, Color32::WHITE);
    response.on_hover_text(tooltip).clicked()
}

/// A text-styled toolbar button (B, I, U) with a tooltip.
fn tool_button(ui: &mut egui::Ui, text: egui::RichText, tooltip: &str) -> bool {
    ui.add(egui::Button::new(text.size(15.0)).frame(false).min_size(Vec2::splat(28.0))).on_hover_text(tooltip).clicked()
}

/// "Thả tệp để đính kèm" over the window while files are dragged over it.
fn drop_overlay(ui: &egui::Ui, rect: Rect) {
    let p = Palette::get(ui);
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("compose-drop")));
    painter.rect_filled(rect, theme::radius(theme::R_SM), p.brand_tint_bg.gamma_multiply(0.92));
    painter.rect_stroke(rect.shrink(4.0), theme::radius(theme::R_SM), egui::Stroke::new(2.0, p.brand), egui::StrokeKind::Inside);
    painter.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        texts::compose::DROP_FILES,
        egui::FontId::new(16.0, theme::bold_family()),
        p.brand_tint_fg,
    );
}

/// The body's text: in rich mode with the markup shown live (bold, italic, underline, links in
/// the link colour, the `**` `*` `__` markers hidden); the spelling `mistakes` (byte ranges)
/// underlined in red.
fn body_job(
    ui: &egui::Ui,
    text: &str,
    wrap_width: f32,
    rich: bool,
    mistakes: &[std::ops::Range<usize>],
) -> egui::text::LayoutJob {
    use egui::text::{LayoutJob, TextFormat};
    let body = egui::TextStyle::Body.resolve(ui.style());
    let color = ui.visuals().text_color();
    let palette = Palette::get(ui);
    let link = palette.link;
    let mut job = LayoutJob::default();
    let runs = if rich { rich::runs(text) } else { vec![(0..text.len(), rich::Style::default())] };
    for (range, style, mistake) in crate::spelling::split(&runs, mistakes) {
        let mut format = TextFormat::simple(body.clone(), color);
        if style.marker {
            format.font_id = egui::FontId::new(1.0, body.family.clone());
            format.color = Color32::TRANSPARENT;
        } else {
            if style.bold {
                format.font_id = egui::FontId::new(body.size, theme::bold_family());
            }
            format.italics = style.italic;
            if style.link {
                format.color = link;
            }
            if style.underline || style.link {
                format.underline = egui::Stroke::new(1.0, format.color);
            }
            if mistake {
                format.underline = egui::Stroke::new(1.5, palette.danger);
            }
        }
        job.append(text.get(range).unwrap_or_default(), 0.0, format);
    }
    job.wrap.max_width = wrap_width;
    job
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

        c.bcc.input = "kiem.toan@vietsoft.vn".into();
        assert!(c.has_unsaved_changes(), "Bcc still being typed counts");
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
    fn recipient_chips_round_trip_names_and_show_cc_when_present() {
        let mut draft = draft_with(None);
        draft.content.to = vec![EmailAddress::with_name("Trần Thị Bình", "binh.tran@vietsoft.vn"), EmailAddress::new("sai@")];
        let c = Compose::from_draft(&draft);
        assert_eq!(c.to.chips.len(), 2);
        assert!(!c.to.chips[1].valid, "a stored wrong address shows red");
        assert_eq!(c.content().to, draft.content.to, "names kept, nothing lost");
        assert!(!c.show_cc && !c.has_unsaved_changes());
        draft.content.bcc = vec![EmailAddress::new("kiem.toan@vietsoft.vn")];
        assert!(Compose::from_draft(&draft).show_cc, "a draft with Bcc opens with the Cc/Bcc rows");
    }

    #[test]
    fn a_reply_keeps_its_quote_apart_and_round_trips() {
        let mut reply = draft_with(Some(SignatureBlock { text: "An".into(), html: String::new() }));
        reply.content.text = "\r\n\r\n> Anh gửi lịch họp\n> Thân\n".into();
        let mut c = Compose::from_draft_as(&reply, true);
        assert_eq!((c.text.as_str(), c.history.as_str()), ("", "\r\n\r\n> Anh gửi lịch họp\n> Thân\n"));
        assert!(c.is_untouched(), "the split joins back exactly");
        c.text = "Đã nhận".into();
        assert_eq!(c.content().text, "Đã nhận\r\n\r\n> Anh gửi lịch họp\n> Thân\n");
        // A history without the blank lines still gets them when text is written above it.
        c.history = "> Anh gửi\n".into();
        assert_eq!(c.body_text(), "Đã nhận\n\n> Anh gửi\n");
        // The attachment reminder reads only the new text, not the quote.
        assert_eq!(needs_attachment_prompt("", &c.text, false, false), None);
    }

    #[test]
    fn the_window_fits_the_screen_in_every_mode() {
        for (w, h) in [(1282.0, 686.0), (960.0, 640.0), (1920.0, 1080.0)] {
            let screen = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(w, h));
            let normal = frame_rect(WindowMode::Normal, screen);
            assert!(screen.contains_rect(normal), "{w}×{h}");
            assert!(normal.width() <= NORMAL_SIZE.x && normal.height() <= NORMAL_SIZE.y);
            assert_eq!(normal.right_bottom(), screen.right_bottom() - Vec2::splat(16.0), "docked bottom-right");
            let min = frame_rect(WindowMode::Minimized, screen);
            assert!(screen.contains_rect(min) && (min.height() - TITLE_HEIGHT).abs() < f32::EPSILON);
            let max = frame_rect(WindowMode::Maximized, screen);
            assert!(screen.contains_rect(max) && max.width() > normal.width() && max.height() > normal.height());
            assert!((max.center() - screen.center()).length() < 0.5, "centred");
        }
        // The normal window always leaves room for the footer under the fields at 686 px.
        let small = frame_rect(WindowMode::Normal, Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1282.0, 686.0)));
        assert!((small.height() - NORMAL_SIZE.y).abs() < f32::EPSILON);
    }

    #[test]
    fn send_is_blocked_without_recipients_with_a_red_chip_or_too_large_files() {
        let mut c = Compose::from_draft(&draft_with(None));
        assert_eq!(c.send_blocker().as_deref(), Some(texts::compose::NO_RECIPIENT));
        c.to.input = "binh@vietsoft.vn, abc@".into();
        assert_eq!(c.send_blocker(), Some(texts::compose::bad_address("abc@")), "text not yet a chip counts");
        c.to.commit();
        c.to.remove(1);
        assert_eq!(c.send_blocker(), None);
        c.bcc.push(EmailAddress::new("an@x"));
        assert_eq!(c.send_blocker(), Some(texts::compose::bad_address("an@x")));
        c.bcc.remove(0);
        let big = |name: &str, mb: u64| DraftAttachment {
            filename: name.into(),
            content_type: "application/pdf".into(),
            blob: BlobRef::Sha256 { hash: vietmail_ports::BlobHash([0; 32]), size: mb * 1024 * 1024 },
        };
        c.attachments = vec![big("a.pdf", 10), big("b.pdf", 20)];
        let over = c.oversize().expect("30 MB of files");
        assert_eq!(over.leave_out, [("b.pdf".to_owned(), 20 * 1024 * 1024)]);
        assert_eq!(c.send_blocker(), Some(texts::compose::too_large(&over, true)));
        // try_send shows why and sends nothing.
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), None);
        assert!(c.blocked.is_some());
        // 10 MB on disk is about 13,7 MB once encoded: it goes.
        c.attachments.pop();
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), Some(ComposeIntent::Send { acknowledge: false }));
        assert!(c.blocked.is_none());
    }

    #[test]
    fn a_file_too_large_goes_as_the_link_the_user_gives() {
        const MB: u64 = 1024 * 1024;
        let file = |name: &str, mb: u64| DraftAttachment {
            filename: name.into(),
            content_type: "video/mp4".into(),
            blob: BlobRef::Sha256 { hash: vietmail_ports::BlobHash([0; 32]), size: mb * MB },
        };
        let mut c = Compose::from_draft(&draft_with(None));
        c.to.push(EmailAddress::new("binh@vietsoft.vn"));
        c.attachments = vec![file("bai_giang.mp4", 24)];
        assert!(c.send_blocker().is_some());
        // What Gmail's server announces leaves room for 24 MB on disk.
        c.size_limit = 35_882_577;
        assert_eq!(c.send_blocker(), None);

        c.attachments = vec![file("ghi_chu.pdf", 2), file("bai_giang.mp4", 45)];
        for bad in ["", "http://drive.google.com/x", "https://", "https://x", "https://a b.vn", "https://drive.google.com@evil", "file:///c:/x"] {
            assert!(!c.send_as_link("bai_giang.mp4", 45 * MB, bad), "{bad}");
        }
        assert_eq!(c.attachments.len(), 2, "nothing changed");
        assert!(c.send_as_link("bai_giang.mp4", 45 * MB, " https://drive.google.com/file/d/abc/view?usp=sharing "));
        assert_eq!(c.send_blocker(), None);
        assert!(c.has_unsaved_changes() && c.has_files());
        let content = c.content();
        assert_eq!(content.attachments.len(), 1);
        assert_eq!(
            content.cloud_links,
            [CloudLink {
                filename: "bai_giang.mp4".into(),
                size: 45 * MB,
                url: "https://drive.google.com/file/d/abc/view?usp=sharing".into(),
                expires_at: None,
            }]
        );
    }

    /// The banner of a file too large leads to Drive and takes the link pasted there.
    #[test]
    fn the_size_banner_replaces_the_file_with_a_pasted_link() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let mut c = Compose::from_draft(&draft_with(None));
        c.attachments = vec![DraftAttachment {
            filename: "video.mp4".into(),
            content_type: "video/mp4".into(),
            blob: BlobRef::Sha256 { hash: vietmail_ports::BlobHash([0; 32]), size: 45 * 1024 * 1024 },
        }];
        let draw = |c: &mut Compose, events: Vec<egui::Event>| {
            let mut edited = false;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(700.0, 400.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(input, |ui| {
                if let Some(over) = c.oversize() {
                    c.oversize_banner(ui, &over, false, &mut None, &mut edited);
                }
            });
            out.textures_delta.clear();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            (edited, texts)
        };
        let click = |c: &mut Compose, label: &str| {
            let _ = draw(c, Vec::new());
            let (_, texts) = draw(c, Vec::new());
            let at = texts.iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("no {label}: {texts:?}")).1.center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = draw(c, vec![egui::Event::PointerMoved(at)]);
            let _ = draw(c, vec![button(true)]);
            draw(c, vec![button(false)]).0
        };
        assert!(!click(&mut c, texts::compose::DRIVE_LINK));
        let (_, shown) = draw(&mut c, Vec::new());
        assert!(shown.iter().any(|(t, _)| t == texts::compose::OPEN_DRIVE), "{shown:?}");
        assert!(!click(&mut c, texts::compose::USE_LINK), "nothing pasted yet");
        assert!(draw(&mut c, Vec::new()).1.iter().any(|(t, _)| t == texts::compose::BAD_FILE_LINK));
        c.file_link.as_mut().unwrap().url = "https://drive.google.com/file/d/abc".into();
        assert!(click(&mut c, texts::compose::USE_LINK), "the draft changed");
        assert!(c.attachments.is_empty() && c.base.cloud_links.len() == 1 && c.oversize().is_none());
    }

    #[test]
    fn twenty_four_mb_on_disk_is_over_twenty_five_mb_once_encoded() {
        const MB: u64 = 1024 * 1024;
        // The old check (bytes on disk) let this through; base64 makes it about 32,8 MB.
        let over = oversize(0, &[("bai_giang.mp4", 24 * MB)], ATTACHMENT_LIMIT).expect("over the limit once encoded");
        assert!(over.encoded > 32 * MB && over.encoded < 34 * MB, "{}", over.encoded);
        assert_eq!(over.leave_out, [("bai_giang.mp4".to_owned(), 24 * MB)]);
        let text = texts::compose::too_large(&over, false);
        assert!(text.contains("32,8 MB") && text.contains("25 MB") && text.contains("bai_giang.mp4 (24,0 MB)"), "{text}");
        assert!(!text.contains("liên kết"), "no link remedy without storage: {text}");
        assert!(texts::compose::too_large(&over, true).contains("liên kết"));
        assert!(texts::compose::is_too_large(&text));
        // Base64 in 76-character lines: 57 bytes make one 78-byte line.
        assert_eq!(encoded_size(57) - encoded_size(0), 78);
        // Long text counts too.
        assert!(oversize(20 * MB, &[], ATTACHMENT_LIMIT).is_some_and(|o| o.leave_out.is_empty()));
    }

    #[test]
    fn oversize_names_the_largest_files_until_the_rest_fits() {
        const MB: u64 = 1024 * 1024;
        let names = |o: Option<Oversize>| o.map(|o| o.leave_out.into_iter().map(|(n, _)| n).collect::<Vec<_>>());
        assert_eq!(oversize(0, &[("a", 8 * MB), ("b", 10 * MB)], ATTACHMENT_LIMIT), None, "18 MB still fits");
        assert_eq!(names(oversize(0, &[("a", 30 * MB)], ATTACHMENT_LIMIT)), Some(vec!["a".to_owned()]));
        assert_eq!(
            names(oversize(0, &[("a", 6 * MB), ("b", 8 * MB), ("c", 7 * MB)], ATTACHMENT_LIMIT)),
            Some(vec!["b".to_owned()])
        );
        assert_eq!(size_label(1_572_864), "1,5 MB");
        assert_eq!(size_label(1000), "1 KB");
    }

    #[test]
    fn the_attachment_reminder_asks_once_before_sending() {
        assert_eq!(needs_attachment_prompt("", "Em gửi kèm báo cáo", false, false).as_deref(), Some("gửi kèm"));
        assert_eq!(needs_attachment_prompt("", "Em gửi kèm báo cáo", true, false), None, "a file is attached");
        assert_eq!(needs_attachment_prompt("", "Em gửi kèm báo cáo", false, true), None, "send anyway");
        assert_eq!(needs_attachment_prompt("", "Chào anh", false, false), None);

        let mut c = Compose::from_draft(&draft_with(None));
        c.to.push(EmailAddress::new("binh@vietsoft.vn"));
        c.text = "Em đính kèm hợp đồng.".into();
        let at = UtcTimestamp::from_millis(1_800_000_000_000);
        // A scheduled send asks too, and "Vẫn gửi" keeps the schedule.
        assert_eq!(c.try_send(ComposeIntent::SendAt { at }), None);
        assert!(c.reminder.is_some());
        assert_eq!(c.pending_send, Some(ComposeIntent::SendAt { at }));
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: true }), Some(ComposeIntent::Send { acknowledge: true }));
        assert!(c.reminder.is_none() && c.pending_send.is_none());
    }

    #[test]
    fn send_asks_while_template_placeholders_are_left_and_goes_when_all_are_filled() {
        let mut c = Compose::from_draft(&draft_with(None));
        c.to.push(EmailAddress::new("thay.binh@truong.edu.vn"));
        c.subject = "[Lập trình] Xin phép nghỉ học ngày 12/12 - Nguyễn Văn An - [Mã số sinh viên]".into();
        c.text = "Kính gửi Thầy/Cô [Tên giảng viên],\n\nEm là Nguyễn Văn An.".into();
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), None, "asks first");
        let (left, focus) = c.unfilled.clone().unwrap();
        assert_eq!(left, ["[Mã số sinh viên]", "[Tên giảng viên]"]);
        assert!(focus, "\"Quay lại sửa\" takes the focus");
        assert_eq!(c.pending_send, Some(ComposeIntent::Send { acknowledge: false }));
        // "[Lập trình]" is the subject's own bracket, not a placeholder.
        assert!(!left.iter().any(|p| p == "[Lập trình]"));

        // Every field filled: sends without asking.
        c.subject = "[Lập trình] Xin phép nghỉ học ngày 12/12 - Nguyễn Văn An - 20210001".into();
        c.text = "Kính gửi Thầy/Cô Bình,\n\nEm là Nguyễn Văn An.".into();
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), Some(ComposeIntent::Send { acknowledge: false }));
        assert!(c.unfilled.is_none() && c.pending_send.is_none());
    }

    /// "Gửi sau" › "Chọn ngày giờ…": the hour and minute change without closing the menu.
    #[test]
    fn the_hour_and_minute_of_a_scheduled_send_can_be_changed() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let now = UtcTimestamp::from_millis(1_800_000_000_000);
        let mut picker = Picker::starting(now);
        let mut menu_open = false;
        let mut draw = |picker: &mut Picker, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 800.0))),
                events,
                ..Default::default()
            };
            menu_open = false;
            let mut out = ctx.run_ui(input, |ui| {
                sticky_menu(ui, "Gửi sau", |ui| {
                    menu_open = true;
                    calendar(ui, picker, now, "Hẹn gửi");
                });
            });
            out.textures_delta.clear();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            (menu_open, texts)
        };
        // Clicks the `nth` text equal to `label`.
        let mut click = |picker: &mut Picker, label: &str, nth: usize| {
            let _ = draw(picker, Vec::new());
            let (_, texts) = draw(picker, Vec::new());
            let found = texts.iter().filter(|(t, _)| t == label).nth(nth);
            let at = found.unwrap_or_else(|| panic!("no {label}: {texts:?}")).1.center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = draw(picker, vec![egui::Event::PointerMoved(at)]);
            let _ = draw(picker, vec![button(true)]);
            let _ = draw(picker, vec![button(false)]);
            draw(picker, Vec::new()).0
        };
        assert!(click(&mut picker, "Gửi sau", 0), "the menu opens");
        assert_eq!((picker.hour, picker.minute), (8, 0));
        assert!(click(&mut picker, "+", 0), "the menu stays open");
        assert!(click(&mut picker, "+", 1));
        assert_eq!((picker.hour, picker.minute), (9, 5));
        assert!(click(&mut picker, "−", 1) && click(&mut picker, "−", 1));
        assert_eq!((picker.hour, picker.minute), (9, 55), "round the clock");
    }

    #[test]
    fn the_placeholder_question_goes_back_or_sends_from_the_window() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let env = ComposeEnv {
            accounts: &[],
            templates: &[],
            now: UtcTimestamp::from_millis(1_800_000_000_000),
            dictation: None,
            dictation_unavailable: false,
            cloud_upload: false,
            dragging_files: false,
        };
        let draw = |c: &mut Compose, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(900.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut open = true;
            let mut intent = None;
            let mut out = ctx.run_ui(input, |ui| intent = c.show(ui.ctx(), &mut open, &env));
            out.textures_delta.clear();
            let texts: Vec<(String, Rect)> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            (intent, texts)
        };
        let click = |c: &mut Compose, label: &str| {
            let _ = draw(c, Vec::new());
            let (_, texts) = draw(c, Vec::new());
            let at = texts.iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("no {label}")).1.center();
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            let _ = draw(c, vec![egui::Event::PointerMoved(at)]);
            let _ = draw(c, vec![button(true)]);
            draw(c, vec![button(false)]).0
        };
        let asking = || {
            let mut c = Compose::from_draft(&draft_with(None));
            c.to.push(EmailAddress::new("thay.binh@truong.edu.vn"));
            c.text = "Em là [Họ và tên], mã số sinh viên [Mã số sinh viên].".into();
            assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), None);
            c
        };

        let mut c = asking();
        let _ = draw(&mut c, Vec::new()); // a new window is sized, not shown, on its first frame
        let (_, texts) = draw(&mut c, Vec::new());
        assert!(
            texts.iter().any(|(t, _)| t == "Thư còn chỗ chưa điền: [Họ và tên], [Mã số sinh viên]. Vẫn gửi?"),
            "the question is shown: {texts:?}"
        );
        assert_eq!(click(&mut c, crate::template_fill::BACK_TO_EDIT), None, "nothing is sent");
        assert!(c.unfilled.is_none() && c.pending_send.is_none());

        let mut c = asking();
        assert_eq!(click(&mut c, crate::template_fill::SEND_ANYWAY), Some(ComposeIntent::Send { acknowledge: false }));
        assert_eq!(c.try_send(ComposeIntent::Send { acknowledge: false }), Some(ComposeIntent::Send { acknowledge: false }), "asked once");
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
        // The quote is kept apart (`history`): only the new text is edited.
        c.text = "Chào chị,".into();
        c.touch(t0);
        assert!(!c.is_untouched() && c.has_unsaved_changes());
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::SaveAndClose);
        let snap = c.content();
        c.start_autosave(snap);
        assert!(c.pending() && !c.busy && c.autosaving);
        c.autosave_stored(t0 + AUTOSAVE_IDLE);
        assert!(!c.has_unsaved_changes() && c.saved_at.is_some() && c.needs_sync_kick);
        assert_eq!(close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()), CloseAction::Close);

        c.text = String::new();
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

    #[test]
    fn expanding_inline_reply_retains_same_draft_recipients_reply_to_signature_quote_and_attachments() {
        let sig = SignatureBlock { text: "An Nguyễn\nVietSoft".into(), html: "<p>An Nguyễn</p>".into() };
        let mut draft = draft_with(Some(sig.clone()));
        draft.is_reply = true;
        draft.content.to = vec![EmailAddress::with_name("Hỗ trợ", "support@vietsoft.vn")];
        draft.content.cc = vec![EmailAddress::new("le.minh@vietsoft.vn")];
        draft.content.subject = "Re: Lịch họp tuần".into();
        draft.content.text = "\r\n\r\n> Anh gửi lịch họp".into();

        let target = InlineTarget { account: draft.account, message: MessageId::new(), all: true };
        let mut c = Compose::from_draft_as(&draft, true);
        c.inline = Some(target);
        c.text = "Em xác nhận tham dự.".into();
        c.reply_to = "an.reply@vietsoft.vn".into();
        c.bcc.push(EmailAddress::new("audit@vietsoft.vn"));
        c.attachments.push(DraftAttachment {
            filename: "Tai lieu.pdf".into(),
            content_type: "application/pdf".into(),
            blob: BlobRef::Inline { bytes: b"%PDF-1.4".to_vec() },
        });
        c.uploads = 1;
        c.touch(Instant::now());

        let before_id = c.draft;
        let before_content = c.content();

        // Render inline card headlessly to verify layout and labels before expanding.
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let env = ComposeEnv {
            accounts: &[(draft.account, draft.from.addr.clone())],
            templates: &[],
            now: UtcTimestamp::from_millis(1_800_000_000_000),
            dictation: None,
            dictation_unavailable: false,
            cloud_upload: false,
            dragging_files: false,
        };
        let mut open = true;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = c.show_inline(ui, &mut open, &env);
            });
        });
        out.textures_delta.clear();
        assert!(open);

        // Expand into floating compose: exact same DraftId and full state preserved.
        c.expand();
        assert_eq!(c.inline, None);
        assert_eq!(c.mode, WindowMode::Normal);
        assert_eq!(c.draft, before_id, "expand must keep the exact same draft id");
        assert_eq!(c.content(), before_content, "recipients, Reply-To, text, quote, signature and attachments stay");
        assert_eq!(c.content().signature, Some(sig));
        assert_eq!(c.content().reply_to, vec![EmailAddress::new("an.reply@vietsoft.vn")]);
        assert_eq!(c.uploads, 1, "in-flight attachment upload stays attached to the same draft");
        assert!(c.has_unsaved_changes());
    }

    #[test]
    fn a_rewrite_replaces_the_text_keeps_the_history_and_undo_is_saved_again() {
        let mut draft = draft_with(None);
        draft.content.text = "chao anh\n\n> Hẹn mai".into();
        let mut c = Compose::from_draft(&draft);
        assert_eq!((c.text.as_str(), c.history.as_str()), ("chao anh", "\n\n> Hẹn mai"));
        let provider =
            crate::ai::ActiveProvider { kind: vietmail_core_types::AiProviderKind::Claude, model: "m".into() };
        c.rewrite.offer(Some(&provider));
        c.rewrite.choose(&c.text, false);
        c.rewrite.answer(true, c.account, c.draft, &c.text.clone());
        let job = c.rewrite.take_job().unwrap();

        // The engine stored the rewritten text (history kept, CRLF).
        let mut stored = draft.clone();
        stored.content.text = "Kính chào anh,\r\n\r\n> Hẹn mai".into();
        c.rewrite_done(job.request, Ok(&stored));
        assert_eq!(c.text, "Kính chào anh,");
        assert_eq!(c.history, "\n\n> Hẹn mai", "the quoted history is untouched");

        // "Hoàn tác": the old text is back, and differs from what the engine stored.
        let mut text = c.text.clone();
        assert_eq!(c.rewrite.undo(&text), Some("chao anh".into()));
        text = "chao anh".into();
        c.text = text;
        assert!(c.has_unsaved_changes(), "the engine holds the rewrite: the old text is saved again");
    }

    #[test]
    fn a_dropped_rewrite_keeps_the_users_text_and_saves_it_again() {
        let mut draft = draft_with(None);
        draft.content.text = "chao anh".into();
        let mut c = Compose::from_draft(&draft);
        let provider =
            crate::ai::ActiveProvider { kind: vietmail_core_types::AiProviderKind::Claude, model: "m".into() };
        c.rewrite.offer(Some(&provider));
        c.rewrite.choose(&c.text, false);
        c.rewrite.answer(true, c.account, c.draft, &c.text.clone());
        let job = c.rewrite.take_job().unwrap();
        c.rewrite.cancel();
        let mut stored = draft.clone();
        stored.content.text = "Kính chào anh,".into();
        c.rewrite_done(job.request, Ok(&stored));
        assert_eq!(c.text, "chao anh", "cancelled: never applied");
        assert!(c.has_unsaved_changes(), "the engine stored the rewrite: the user's text is saved again");

        c.rewrite_done(job.request + 1, Err("lỗi".into()));
        assert_eq!(c.text, "chao anh");
    }
}
