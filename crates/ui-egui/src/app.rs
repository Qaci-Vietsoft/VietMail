//! The desktop window (VietSoft design, Artboard 7 "VietMail — hộp thư"): a header bar, the
//! sidebar (compose, accounts, folders, labels) | conversation list | reading pane, the compose
//! and add-account windows, the outbox, and toasts (with "Hoàn tác" after sending).
//!
//! Every change goes through `EngineFacade` ([`Command`] / [`Query`]); lists are refreshed from
//! the engine after each change and on every [`DomainEvent`], never patched locally.

mod speech;
mod sweep;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, RichText};
use vietmail_core_types::{
    AccountId, AccountRecord, DraftId, ErrorCode, ForwardingAlert, ForwardingSource, Keyword, MailboxId, MailboxRole,
    MessageId, OutboxItemId, OutboxState, UtcTimestamp,
};
use vietmail_engine::{
    AccountStatus, AccountView, AttachmentView, Command, CommandResult, DomainEvent, DraftKind, MailboxView,
    MessageView, Query, QueryResult, ReportKind, ReviewResolution, SendSchedule, SnoozedView, TemplateInfo, ThreadSort,
    ThreadView,
};
use vietmail_host::{Host, OAuthAttempt};
use vietmail_ports::{BrowserLauncher, Clock, MessageRecord, OutboxItem, Page, RemoteMessage, SystemClock};

use crate::account_form::{self, AccountForm, AuthMethod, FormAction, NewRequest};
use crate::ai::{ActiveProvider, AiAction, AiIntent, AiOutcome, AiPanel, AiRequest, AiStatus, PanelAction};
use crate::bridge::{Bridge, Done, Update};
use crate::compose::{CloseAction, Compose, ComposeIntent, InlineTarget, close_action, content_type_for};
use crate::icons::{self, Icon};
use crate::outbox::{
    self, OutboxNotice, OutboxTracker, UncertainAction, UncertainEffect, UncertainSendState,
};
use crate::prefs::{InboxTab, Prefs, Theme};
use crate::reading::{self, MessageSummary, ReadContext, ReadIntent};
use crate::search::{self, DateRange, FromFilter, SearchFilters};
use crate::settings::{Settings, SettingsIntent};
use crate::sign_in::{self, Purpose, ReconnectAction, SignInState, WelcomeAction};
use crate::texts;
use crate::theme::{self, Palette, Tone};
use crate::veco::{self, VecoState};
use crate::widgets::{self, Kind};

pub use crate::prefs::{Density, Pane};

/// Initial local page size for the conversation list.
const INITIAL_LOCAL_LIMIT: usize = 500;
/// How much the local page grows when scrolling past the current page.
const LOCAL_LIMIT_STEP: usize = 200;
/// Older messages requested per scroll step from the server.
const LOAD_OLDER_PAGE: usize = 50;
/// Distance from the bottom of the list (points) that triggers loading older mail.
const SCROLL_LOAD_THRESHOLD: f32 = 200.0;
/// Server search page size.
const SERVER_SEARCH_PAGE: Page = Page { offset: 0, limit: 500 };
/// Events closer together than this cause one refresh.
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(250);
/// Wait briefly while typing before running a live local search.
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(180);
/// Pause after a local search before the same search also runs on the server, so a server
/// search starts only once typing settles.
const SERVER_SEARCH_DEBOUNCE: Duration = Duration::from_millis(600);
/// A server search with no answer after this long no longer holds back the next one.
const SERVER_SEARCH_STUCK: Duration = Duration::from_secs(120);
/// Interval between progressive list reloads during an account's first sync.
const PROGRESSIVE_REFRESH: Duration = Duration::from_millis(1500);
/// Cooldown before automatically retrying a transient older-mail failure.
const OLDER_RETRY_COOLDOWN: Duration = Duration::from_secs(5);

/// What a reply belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    Accounts,
    Mailboxes(AccountId),
    Threads(AccountId, MailboxId),
    /// The account's conversations carrying the label of this display name.
    LabelThreads(AccountId, String),
    /// A folder page of records, asked as fetch `u64` (see [`DesktopApp::next_fetch`]).
    Records(AccountId, MailboxId, u64),
    /// One message's record (a label view spans folders whose records were not listed), asked
    /// as fetch `u64`.
    Record(AccountId, u64),
    Read(MessageId),
    /// The active search (`revision`), asked as fetch `request`. Engine jobs run side by side,
    /// so answers can arrive out of order: one older than the answer shown is dropped.
    Search {
        revision: u64,
        request: u64,
    },
    Outbox(AccountId),
    Drafts(AccountId),
    Templates,
    OpenDraft {
        fresh: bool,
        inline: Option<InlineTarget>,
    },
    Saved,
    Autosaved {
        draft: DraftId,
    },
    Sent {
        account: AccountId,
        draft: DraftId,
    },
    ResolveReview {
        account: AccountId,
        item: OutboxItemId,
        toast: String,
    },
    Discarded {
        message: Option<MessageId>,
        silent: bool,
    },
    /// A picked file stored for the draft that was open when it was picked.
    Attached {
        filename: String,
        draft: DraftId,
    },
    Salutation,
    Spelling,
    /// Scheduled send accepted.
    Scheduled,
    TemplateSaved,
    /// A template copied for the open draft (`"…" › Mẫu thư › Dùng mẫu`).
    TemplateLoaded {
        draft: DraftId,
    },
    /// The people the user wrote to, for recipient suggestions.
    Correspondents(AccountId),
    /// The engine gave back the open draft changed (new sender, cloud links): show it.
    Reopened {
        toast: String,
    },
    Undone {
        account: AccountId,
        draft: DraftId,
    },
    AccountAdded,
    /// A Google sign-in (adding or reconnecting a Gmail account); `attempt` tells a stale reply
    /// (a cancelled or replaced try) from the one being waited for.
    GoogleSignIn {
        attempt: u64,
    },
    /// "Xem thử hộp thư mẫu" seeded: the accounts as they are now.
    DemoSeeded,
    /// The first sync of an account just signed in (or reconnected).
    FirstSync(AccountId),
    /// A user-triggered sync (`Làm mới` / `F5`) for `account`.
    ManualSync {
        account: AccountId,
        request: u64,
    },
    /// `Command::ResumeAccount` settled from Cài đặt › Tài khoản.
    AccountResumed(AccountId),
    /// Older messages fetched from the server for `(account, mailbox)`.
    Older(AccountId, MailboxId),
    Print,
    ImmersiveReader(AccountId, MessageId),
    ReadAloud,
    DictationStarted(DraftId),
    DictationPaused(DraftId),
    DictationStopped(DraftId),
    DictationPoll(DraftId),
    /// The attached files of a message.
    Files(MessageId),
    /// An answered invitation (re-read afterwards).
    Answered(MessageId),
    /// VietCalendar was asked for from a message; `gmail`: of a Gmail account.
    OpenVietCalendar { gmail: bool },
    /// Answers for the settings window.
    Settings,
    /// A settings change: the note to show when it worked, and whether open messages are shown
    /// by it (the security policy).
    SettingsSaved {
        note: String,
        reread_open: bool,
    },
    /// "Luôn hiện" / "Không bao giờ hiện ảnh từ người gửi này" saved: it holds for every message
    /// of the sender.
    SenderImagesSaved {
        toast: String,
    },
    /// "Ngắt kết nối hoặc gỡ tài khoản" of `account` (`address`) done; `purge`: its data on this
    /// machine deleted too. Carried here, not read back from the window, which may have moved on.
    AccountRemoved {
        account: AccountId,
        address: String,
        purge: bool,
    },
    /// The settled V-Launcher sign-in.
    Veco,
    LabelNames(AccountId),
    /// The account's own templates (`Templates` folder).
    UserTemplates(AccountId),
    ServerHits {
        account: AccountId,
        revision: u64,
        request: u64,
    },
    /// "Viết lại" of a draft answered: the engine's rewritten draft for request `request`.
    Rewritten {
        draft: DraftId,
        request: u64,
    },
    /// "Viết cùng AI" answered request `request` of the draft's window.
    Assisted {
        draft: DraftId,
        request: u64,
    },
    /// A server hit downloaded: open it.
    ServerOpened {
        account: AccountId,
        revision: u64,
    },
    FolderMade,
    /// What a "Dọn thư" would move, counted before asking.
    SweepTargets(Box<sweep::SweepAsk>),
    /// A confirmed "Dọn thư" from `from` into `to`.
    Swept {
        account: AccountId,
        from: MailboxId,
        to: MailboxId,
    },
    Invoices(MessageId),
    Matches(MessageId, u64),
    InvoiceReport {
        path: std::path::PathBuf,
    },
    Snoozed(AccountId),
    Forwarding(AccountId),
    QuickSteps(AccountId),
    /// An account's AI set-up; only the answer of the newest request (`revision`) counts.
    AiSettings {
        account: AccountId,
        revision: u64,
    },
    /// Linking Google Gemini in the browser; `attempt` tells a cancelled or replaced try.
    AiLink {
        account: AccountId,
        attempt: u64,
    },
    /// An API key saved or the provider cleared: the note to show when it worked.
    AiSaved {
        account: AccountId,
        note: &'static str,
    },
    /// A confirmed AI action ([`AiPanel`] tells a stale request).
    AiRun {
        request: u64,
    },
    /// Any other change: the toast to show when it worked.
    Changed {
        toast: String,
        reread: Option<MessageId>,
    },
}

/// A folder's context menu choice.
enum FolderAction {
    New(Option<MailboxId>),
    Rename(MailboxId, String),
    Delete(MailboxId),
}

/// Naming a new folder or renaming one.
struct FolderDialog {
    account: AccountId,
    /// `None`: a new folder under `parent`.
    rename: Option<MailboxId>,
    parent: Option<MailboxId>,
    name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct UndoTarget {
    account: AccountId,
    item: OutboxItemId,
    draft: DraftId,
}

/// Messages waiting for "Tạm ẩn › Chọn ngày giờ…".
#[derive(Debug, Clone, PartialEq, Eq)]
struct SnoozePick {
    account: AccountId,
    messages: Vec<MessageId>,
    picker: crate::compose::Picker,
    error: Option<&'static str>,
}

/// The toast for snoozed messages back in Hộp thư đến (`None`: subject not on screen).
fn woke_up_text(subjects: &[Option<String>]) -> Option<String> {
    match subjects {
        [] => None,
        [Some(subject)] if !subject.trim().is_empty() => {
            Some(format!("Thư \u{201c}{}\u{201d} đã quay lại Hộp thư đến.", subject.trim()))
        }
        [_] => Some("Một thư tạm ẩn đã quay lại Hộp thư đến.".to_owned()),
        many => Some(format!("{} thư tạm ẩn đã quay lại Hộp thư đến.", many.len())),
    }
}

/// What the multi-select bar asks for: a row action, "Di chuyển" or "Gắn nhãn".
#[derive(Debug, Clone, PartialEq, Eq)]
enum BulkChoice {
    Row(widgets::RowAction),
    MoveTo(MailboxId),
    Label(String),
}

/// The "Di chuyển" and "Gắn nhãn" buttons of the multi-select bar (drawn right to left, so
/// "Gắn nhãn" first). Kept apart from the bar so the redesign can move them.
fn bulk_move_and_label(ui: &mut egui::Ui, folders: &[(MailboxId, String)], labels: &[String]) -> Option<BulkChoice> {
    let mut choice = None;
    let label = widgets::icon_button(ui, Icon::Tag, "Gắn nhãn", 28.0);
    egui::Popup::menu(&label).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(220.0).show(|ui| {
        for name in labels {
            if ui.button(name).clicked() {
                choice = Some(BulkChoice::Label(name.clone()));
                ui.close();
            }
        }
        if !labels.is_empty() {
            ui.separator();
        }
        let id = ui.make_persistent_id("bulk-new-label");
        let mut text = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
        ui.horizontal(|ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut text).hint_text("Nhãn mới").desired_width(130.0));
            let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Gắn").clicked() || enter) && !text.trim().is_empty() {
                choice = Some(BulkChoice::Label(text.trim().to_owned()));
                text.clear();
                ui.close();
            }
        });
        ui.data_mut(|d| d.insert_temp(id, text));
    });
    let mv = widgets::icon_button(ui, Icon::Folder, "Di chuyển", 28.0);
    egui::Popup::menu(&mv).width(200.0).show(|ui| {
        if folders.is_empty() {
            ui.label(RichText::new("Không có thư mục khác.").weak());
        }
        for (id, name) in folders {
            if ui.button(name).clicked() {
                choice = Some(BulkChoice::MoveTo(*id));
            }
        }
    });
    choice
}

/// One message moved ("Xóa" into Thùng rác, or "Di chuyển"), and the folder it left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FolderMove {
    message: MessageId,
    from: MailboxId,
    to: MailboxId,
}

/// What a toast's "Hoàn tác" takes back.
#[derive(Debug, Clone, PartialEq, Eq)]
enum UndoAction {
    /// A message still in its undo-send window.
    Send(UndoTarget),
    /// Messages moved into Thùng rác: each goes back to the folder it left.
    Trash { account: AccountId, moves: Vec<FolderMove> },
    /// Messages moved with "Di chuyển": each goes back to the folder it left.
    Move { account: AccountId, moves: Vec<FolderMove> },
    /// A "Dọn thư": messages back where they were, and the rule it saved for later mail removed.
    Sweep { account: AccountId, moves: Vec<FolderMove>, rule: Option<vietmail_core_types::RuleId> },
    /// A label put on messages that did not have it: "Hoàn tác" takes it off them again.
    Label { account: AccountId, label: String, messages: Vec<MessageId> },
    /// A message reported as spam or phishing: back where it was, `$junk` off
    /// (`Command::UnreportMessage`).
    Report { account: AccountId, message: MessageId, mailboxes: Vec<MailboxId>, notjunk: bool },
    /// Messages archived: each returns to Hộp thư đến (`Command::UnarchiveMessage`).
    Archive { account: AccountId, messages: Vec<MessageId> },
    /// A discarded draft kept in the engine during the 5-second undo window; `DiscardDraft` is
    /// sent only when the toast expires or before the app closes.
    DiscardDraft {
        account: AccountId,
        draft: DraftId,
        message: Option<MessageId>,
        content: Box<vietmail_engine::DraftContent>,
    },
}

impl UndoAction {
    /// The engine command to run when this toast expires without being undone.
    fn expire(self) -> Option<Command> {
        match self {
            Self::DiscardDraft { account, draft, .. } => Some(Command::DiscardDraft { account, draft }),
            Self::Send(_)
            | Self::Trash { .. }
            | Self::Move { .. }
            | Self::Sweep { .. }
            | Self::Report { .. }
            | Self::Label { .. }
            | Self::Archive { .. } => None,
        }
    }
}

/// Drops expired toasts at `now` and returns every expired [`UndoAction`] once.
fn drain_expired_toasts(toasts: &mut Vec<Toast>, now: Instant) -> Vec<UndoAction> {
    let mut expired = Vec::new();
    let mut kept = Vec::with_capacity(toasts.len());
    for toast in std::mem::take(toasts) {
        if toast.until > now {
            kept.push(toast);
        } else if let Some(action) = toast.undo {
            expired.push(action);
        }
    }
    *toasts = kept;
    expired
}

/// Paging state for loading older mail on scroll in one folder (`DateDesc`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OlderPaging {
    key: Option<(AccountId, MailboxId)>,
    in_flight: bool,
    exhausted: bool,
    local_limit: usize,
    armed: bool,
    growing_local: bool,
    was_at_bottom: bool,
    transient_failures: u32,
    retry_after: Option<Instant>,
}

impl OlderPaging {
    fn new(key: Option<(AccountId, MailboxId)>) -> Self {
        Self {
            key,
            in_flight: false,
            exhausted: false,
            local_limit: INITIAL_LOCAL_LIMIT,
            armed: true,
            growing_local: false,
            was_at_bottom: false,
            transient_failures: 0,
            retry_after: None,
        }
    }
}

/// View context passed to [`next_page`] to decide whether scrolling to the bottom should grow the
/// local page or ask the server for older mail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PagingContext {
    searching: bool,
    label_view: bool,
    sort: ThreadSort,
    has_server: bool,
    first_syncing: bool,
}

/// The next paging action when the list is near the bottom.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageStep {
    None,
    GrowLocal,
    LoadOlder { page_size: usize },
}

fn next_page(p: &OlderPaging, at_bottom: bool, local_returned: usize, ctx: PagingContext) -> PageStep {
    if !at_bottom
        || ctx.searching
        || ctx.label_view
        || ctx.sort != ThreadSort::DateDesc
        || !ctx.has_server
        || ctx.first_syncing
        || p.in_flight
        || p.exhausted
        || !p.armed
    {
        return PageStep::None;
    }
    if local_returned >= p.local_limit {
        PageStep::GrowLocal
    } else {
        PageStep::LoadOlder { page_size: LOAD_OLDER_PAGE }
    }
}

/// Whether another progressive list reload is due during an account's first sync.
fn progressive_due(last: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last) >= PROGRESSIVE_REFRESH
}

/// Flattens every thread's in-scope messages into single rows ordered by `sort`, with no duplicate
/// message IDs.
fn flatten(
    threads: &[ThreadView],
    records: &HashMap<MessageId, MessageRecord>,
    sort: ThreadSort,
) -> Vec<MessageId> {
    let mut seen = HashSet::new();
    let mut fallback_at: HashMap<MessageId, UtcTimestamp> = HashMap::new();
    let mut ids = Vec::new();
    for t in threads {
        for &id in &t.messages {
            if seen.insert(id) {
                fallback_at.insert(id, t.latest_at);
                ids.push(id);
            }
        }
    }
    let timestamp = |id: &MessageId| {
        records
            .get(id)
            .map(|r| r.sent_at.unwrap_or(r.received_at))
            .or_else(|| fallback_at.get(id).copied())
            .unwrap_or_else(|| UtcTimestamp::from_millis(0))
    };
    let sender_key = |id: &MessageId| {
        records
            .get(id)
            .and_then(|r| r.from.first())
            .map(|a| {
                a.name
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                    .unwrap_or(a.addr.as_str())
                    .to_lowercase()
            })
            .unwrap_or_default()
    };
    let subject_key = |id: &MessageId| records.get(id).map(|r| r.subject.to_lowercase()).unwrap_or_default();
    match sort {
        ThreadSort::DateDesc => ids.sort_by_key(|a| std::cmp::Reverse(timestamp(a))),
        ThreadSort::DateAsc => ids.sort_by_key(|a| timestamp(a)),
        ThreadSort::Sender => {
            ids.sort_by(|a, b| sender_key(a).cmp(&sender_key(b)).then_with(|| timestamp(b).cmp(&timestamp(a))));
        }
        ThreadSort::Subject => {
            ids.sort_by(|a, b| subject_key(a).cmp(&subject_key(b)).then_with(|| timestamp(b).cmp(&timestamp(a))));
        }
    }
    ids
}

/// Identifies one selectable row in the list: a conversation when grouped, or a single message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKey {
    Thread(vietmail_core_types::ThreadId),
    Message(MessageId),
}

/// Expands the selected rows into distinct message IDs in deterministic order.
fn bulk_targets(selection: &HashSet<RowKey>, threads: &[ThreadView], grouped: bool) -> Vec<MessageId> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if grouped {
        for t in threads {
            if selection.contains(&RowKey::Thread(t.id)) {
                for &id in &t.messages {
                    if seen.insert(id) {
                        out.push(id);
                    }
                }
            }
        }
    } else {
        for t in threads {
            for &id in &t.messages {
                if selection.contains(&RowKey::Message(id)) && seen.insert(id) {
                    out.push(id);
                }
            }
        }
    }
    let mut extra: Vec<MessageId> = selection
        .iter()
        .filter_map(|k| match k {
            RowKey::Message(id) if !seen.contains(id) => Some(*id),
            _ => None,
        })
        .collect();
    extra.sort();
    for id in extra {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

/// Target value for `$seen` when toggling read status: mark read if any target is unread, else
/// mark unread.
#[must_use]
const fn toggle_read_target(unread: u64) -> bool {
    unread > 0
}

/// How "Xóa" treats messages: moved into Thùng rác (with "Hoàn tác"), or removed for good, after
/// one confirmation, when the open folder is Thùng rác itself or the account has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletePlan {
    MoveToTrash(MailboxId),
    Permanent,
}

fn delete_plan(open_folder: Option<MailboxId>, trash: Option<MailboxId>) -> DeletePlan {
    match trash {
        Some(trash) if open_folder != Some(trash) => DeletePlan::MoveToTrash(trash),
        _ => DeletePlan::Permanent,
    }
}

struct Toast {
    text: String,
    error: bool,
    until: Instant,
    undo: Option<UndoAction>,
    /// In-flight `"Đang gửi…"` toast tied to a draft so it is replaced once queued.
    sending: Option<DraftId>,
    /// Optional technical error code shown only behind "Chi tiết".
    detail: Option<String>,
    show_detail: bool,
}

/// A browser sign-in running on the engine runtime: its task and the host's view of the try.
/// Aborting the task while the host stores the new grant and attaches the account would skip
/// the host's rollback, so the task is aborted only when the host agrees ([`OAuthAttempt::cancel`]).
struct BrowserJob {
    task: tokio::task::AbortHandle,
    attempt: OAuthAttempt,
}

impl BrowserJob {
    /// Stops the try when the host has not started committing it; `false`: it is finishing and
    /// its reply will come.
    fn stop(&self) -> bool {
        let stopped = self.attempt.cancel();
        if stopped {
            self.task.abort();
        }
        stopped
    }

    /// The host is storing the grant and attaching the account: "Hủy" no longer applies.
    fn committing(&self) -> bool {
        self.attempt.committing()
    }
}

/// Toasts shown at once (the newest; one offering "Hoàn tác" is always among them).
const MAX_TOASTS: usize = 4;

/// Narrowest the folder sidebar gets.
const SIDEBAR_MIN_WIDTH: f32 = 210.0;
/// Narrowest the conversation list gets beside another column.
const LIST_MIN_WIDTH: f32 = 280.0;
/// Narrowest the reading pane gets beside the list (margins, action bar, inline reply footer).
const READING_MIN_WIDTH: f32 = 400.0;
/// Header bar height in logical points.
const HEADER_HEIGHT: f32 = 44.0;
/// Minimum content height below the header to keep a bottom reading pane split usable.
const BOTTOM_SPLIT_MIN_HEIGHT: f32 = 420.0;
/// Viewport width from which three columns (`folders | list | reading`) fit comfortably:
/// `SIDEBAR_MIN_WIDTH (210)` + comfortable list (`310`) + comfortable reading pane (`504`).
const THREE_COL_MIN_WIDTH: f32 = 1024.0;
/// Viewport width from which two columns (`list | reading`) fit without clipping:
/// `LIST_MIN_WIDTH (280)` + `READING_MIN_WIDTH (400)`.
/// Narrower viewports switch to a single column (list or reading pane with a Back button).
const TWO_COL_MIN_WIDTH: f32 = LIST_MIN_WIDTH + READING_MIN_WIDTH;

/// Effective arrangement of the list and reading pane after adapting to viewport size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EffectivePane {
    /// Side-by-side list and reading pane.
    Right,
    /// List above, reading pane below.
    Bottom,
    /// Single column: list or open conversation with a clear Back button.
    Single,
}

/// Adaptive layout derived each frame from viewport size and the user's `Pane` preference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdaptiveLayout {
    /// Folder sidebar docked on the left; when `false`, folders open from the header menu button.
    sidebar_docked: bool,
    /// Effective list/reading arrangement for the current viewport size.
    effective_pane: EffectivePane,
}

/// Derives the active column layout from viewport logical `size` and the user's `Pane` choice,
/// never mutating the stored preference.
#[must_use]
fn compute_layout(size: egui::Vec2, pane: Pane) -> AdaptiveLayout {
    let width = size.x;
    let content_height = (size.y - HEADER_HEIGHT).max(0.0);
    match pane {
        Pane::Right => {
            if width >= THREE_COL_MIN_WIDTH {
                AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Right }
            } else if width >= TWO_COL_MIN_WIDTH {
                AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Right }
            } else {
                AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Single }
            }
        }
        Pane::Bottom => {
            let sidebar_docked = width >= TWO_COL_MIN_WIDTH;
            let effective_pane = if width >= TWO_COL_MIN_WIDTH && content_height >= BOTTOM_SPLIT_MIN_HEIGHT {
                EffectivePane::Bottom
            } else {
                EffectivePane::Single
            };
            AdaptiveLayout { sidebar_docked, effective_pane }
        }
        Pane::Off => AdaptiveLayout {
            sidebar_docked: width >= TWO_COL_MIN_WIDTH,
            effective_pane: EffectivePane::Single,
        },
    }
}

/// Which container currently hosts the list scroll area (used to preserve scroll offset across
/// layout panel switches).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListHost {
    LeftPanel,
    Central,
}

/// Which container currently hosts the reading pane scroll area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadingHost {
    BottomPanel,
    Central,
}

/// A toast's width: at most 420 points, and always inside the window.
fn toast_width(screen_width: f32) -> f32 {
    (screen_width - 24.0).clamp(160.0, 420.0)
}

/// The header drops its button words below this width (all labelled buttons, the logo and a
/// folder name fit above it); the V-Eco pill needs room of its own.
fn header_compact(width: f32, pill: bool) -> bool {
    width < if pill { 1200.0 } else { 1040.0 }
}

/// Below this width, secondary header controls move into an overflow menu so every button stays
/// inside the viewport even on narrow single-column windows.
fn header_overflow(width: f32, pill: bool) -> bool {
    width < if pill { 660.0 } else { 560.0 }
}

/// Background sync failures of a transient kind (connection dropped, server busy) in a row
/// before the user is told: the engine retries them on its own within seconds.
const TRANSIENT_SYNC_FAILURES_SHOWN: u32 = 3;

/// Per-account sync state derived strictly from reliable engine signals (events, command results
/// and `AccountStatus`). Never invents timestamps or leaks across accounts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct AccountSyncState {
    /// Request number of an in-flight manual `Command::SyncNow`, if any.
    manual_sync: Option<u64>,
    /// Timestamp of the last reliable sync completion (`SyncCompleted` or `CommandResult::Synced`).
    last_synced_at: Option<UtcTimestamp>,
    /// Queued local operations still pending after the last completed sync pass.
    ops_pending: u32,
    /// Most recent sync error since the last successful sync (excluding `AuthRequired`).
    last_error: Option<ErrorCode>,
    /// Consecutive sync failures since the last successful sync.
    consecutive_failures: u32,
    /// Last sync error surfaced as a toast in the current failure streak (prevents repeated toast
    /// spam across background retries).
    last_toasted_error: Option<ErrorCode>,
    /// Set immediately on `DomainEvent::AuthRequired` or `ErrorCode::AuthRequired`; cleared when
    /// sync succeeds, the account reconnects/resumes, or goes detached offline.
    auth_required: bool,
}

impl AccountSyncState {
    fn start_first_sync(&mut self) {
        self.manual_sync = None;
        self.last_error = None;
        self.consecutive_failures = 0;
        self.last_toasted_error = None;
        self.auth_required = false;
    }

    fn start_manual_sync(&mut self, request: u64) {
        self.manual_sync = Some(request);
    }

    fn on_sync_completed(&mut self, at: UtcTimestamp, ops_pending: u32, request: Option<u64>) {
        if request.is_none() || self.manual_sync == request {
            self.manual_sync = None;
        }
        self.last_synced_at = Some(at);
        self.ops_pending = ops_pending;
        self.last_error = None;
        self.consecutive_failures = 0;
        self.last_toasted_error = None;
        self.auth_required = false;
    }

    /// Records a `DomainEvent::SyncFailed` and returns `true` only when a toast should be shown.
    fn on_sync_failed_event(&mut self, error: &ErrorCode) -> bool {
        self.manual_sync = None;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.record_error_kind(error);
        if outbox::is_transient(error) {
            let show = self.consecutive_failures == TRANSIENT_SYNC_FAILURES_SHOWN;
            if show {
                self.last_toasted_error = Some(error.clone());
            }
            show
        } else {
            let show = self.last_toasted_error.as_ref() != Some(error);
            if show {
                self.last_toasted_error = Some(error.clone());
            }
            show
        }
    }

    /// Records a `Tag::FirstSync` failure and returns `true` if a toast is still needed (a first
    /// transient failure stays quiet in `SyncFailed`, so the waiting user is informed once).
    fn on_first_sync_error(&mut self, error: &ErrorCode) -> bool {
        self.manual_sync = None;
        self.record_error_kind(error);
        if outbox::is_transient(error)
            && self.consecutive_failures < TRANSIENT_SYNC_FAILURES_SHOWN
            && self.last_toasted_error.as_ref() != Some(error)
        {
            self.last_toasted_error = Some(error.clone());
            true
        } else {
            false
        }
    }

    /// Records a `Tag::ManualSync` failure without duplicating `SyncFailed` toasts.
    fn on_manual_sync_error(&mut self, request: u64, error: &ErrorCode) {
        if self.manual_sync == Some(request) {
            self.manual_sync = None;
        }
        self.record_error_kind(error);
    }

    fn on_auth_required(&mut self) {
        self.auth_required = true;
        self.manual_sync = None;
        self.last_error = None;
    }

    fn on_resumed(&mut self) {
        self.auth_required = false;
        self.last_error = None;
        self.consecutive_failures = 0;
        self.last_toasted_error = None;
    }

    fn sync_account_status(&mut self, status: AccountStatus) {
        match status {
            AccountStatus::AuthRequired => self.on_auth_required(),
            AccountStatus::Offline => {
                self.auth_required = false;
                self.manual_sync = None;
                self.last_error = None;
                self.consecutive_failures = 0;
                self.last_toasted_error = None;
            }
            AccountStatus::Active => {}
        }
    }

    fn record_error_kind(&mut self, error: &ErrorCode) {
        if matches!(error, ErrorCode::AuthRequired { .. }) {
            self.auth_required = true;
            self.last_error = None;
        } else {
            self.last_error = Some(error.clone());
        }
    }
}

const fn sync_icon(display: &texts::sync::SyncDisplay<'_>) -> Icon {
    match display {
        texts::sync::SyncDisplay::Syncing { .. } => Icon::Refresh,
        texts::sync::SyncDisplay::Synced { .. } => Icon::Check,
        texts::sync::SyncDisplay::Pending => Icon::Clock,
        texts::sync::SyncDisplay::Offline { .. } => Icon::Info,
        texts::sync::SyncDisplay::NetworkOffline { .. }
        | texts::sync::SyncDisplay::Error { .. }
        | texts::sync::SyncDisplay::AuthRequired { .. } => Icon::Alert,
    }
}

/// Whether `event` can change messages of the `open` account, so that the active search must
/// be asked again. A pass that changed nothing, another account's mail, sign-in and outbox
/// progress leave its hits as they are; a delivered message flags its original (possibly in
/// another account) and drops its draft.
fn changes_messages(event: &DomainEvent, open: Option<AccountId>) -> bool {
    match event {
        DomainEvent::SyncCompleted { account, report } => {
            Some(*account) == open
                && (report.new_messages > 0 || report.updated_messages > 0 || report.removed_messages > 0)
        }
        DomainEvent::MessageArrived { account, .. }
        | DomainEvent::SnoozeWokeUp { account, .. }
        | DomainEvent::MailboxesChanged { account }
        | DomainEvent::ConflictDetected { account, .. }
        | DomainEvent::OperationRejected { account, .. } => Some(*account) == open,
        DomainEvent::OutboxStateChanged { state, .. } => state.is_none(),
        DomainEvent::AccountAdded { .. }
        | DomainEvent::AccountRemoved { .. }
        | DomainEvent::SyncFailed { .. }
        | DomainEvent::OutboxNeedsReview { .. }
        | DomainEvent::AuthRequired { .. }
        | DomainEvent::MessageReported { .. }
        | DomainEvent::ExternalForwardingDetected { .. } => false,
    }
}

/// Indexes of the toasts to draw, oldest first: undo toasts, then the newest others, at most
/// [`MAX_TOASTS`] in all.
fn visible_toasts(toasts: &[Toast]) -> Vec<usize> {
    let undo: Vec<usize> = toasts.iter().enumerate().filter(|(_, t)| t.undo.is_some()).map(|(i, _)| i).collect();
    let room = MAX_TOASTS.saturating_sub(undo.len());
    let others: Vec<usize> = toasts.iter().enumerate().filter(|(_, t)| t.undo.is_none()).map(|(i, _)| i).collect();
    let mut shown: Vec<usize> =
        undo.into_iter().chain(others.iter().skip(others.len().saturating_sub(room)).copied()).collect();
    shown.sort_unstable();
    shown
}

/// State of server-side search expansion for the active search revision.
#[derive(Debug, Clone, Default)]
enum ServerSearchState {
    #[default]
    Idle,
    Loading,
    Offline {
        reason: Option<String>,
    },
    Loaded(Vec<RemoteMessage>),
    Failed(String),
}

/// The application state.
pub struct DesktopApp {
    bridge: Bridge<Tag>,
    clock: SystemClock,
    accounts: Vec<AccountView>,
    account: Option<AccountId>,
    mailboxes: Vec<MailboxView>,
    mailbox: Option<MailboxId>,
    threads: Vec<ThreadView>,
    records: HashMap<MessageId, MessageRecord>,
    /// Messages shown in the reading pane (a conversation or one search hit).
    open: Vec<MessageId>,
    /// Opened before their record was loaded: marked read when it arrives. A record re-read
    /// to refresh the reading pane is never marked again, so "chưa đọc" set here or on
    /// another device stays.
    mark_read_on_arrival: std::collections::HashSet<MessageId>,
    views: HashMap<MessageId, Result<MessageView, String>>,
    files: HashMap<MessageId, Vec<AttachmentView>>,
    invoices: HashMap<MessageId, Vec<vietmail_engine::EInvoiceView>>,
    matched_files: HashMap<MessageId, Vec<String>>,
    selected_thread: Option<vietmail_core_types::ThreadId>,
    search: String,
    submitted_search: String,
    search_account: Option<AccountId>,
    search_filters: SearchFilters,
    search_notices: Vec<String>,
    search_pending_at: Option<Instant>,
    from_filter_input: String,
    date_from_input: String,
    date_to_input: String,
    date_range_error: Option<String>,
    search_revision: u64,
    /// The fetch of the newest search request sent, and of the answer shown.
    search_request: u64,
    search_shown: u64,
    /// Requests that bring message records (a search, a folder page, one message), numbered in
    /// the order they were sent.
    fetches: u64,
    /// The fetch each record in `records` came from: an answer to an older fetch, arriving
    /// late, never replaces it, whichever request brought either.
    record_fetch: HashMap<MessageId, u64>,
    hits: Option<Vec<MessageRecord>>,
    sort: ThreadSort,
    pinned_first: bool,
    /// The Hộp thư đến tab; `None` shows everything.
    focus: Option<vietmail_model::Focus>,
    quick_steps: Vec<vietmail_model::QuickStep>,
    pane: Pane,
    density: Density,
    /// Group messages by conversation in the list (`Prefs.conversations`).
    conversations: bool,
    /// Slide-over folder drawer open when the sidebar is collapsed in narrower layouts.
    sidebar_drawer: bool,
    /// In single-column mode, whether the open conversation is currently shown instead of the list.
    single_column_reading: bool,
    /// Last vertical scroll offset of the conversation list, restored across layout switches.
    list_scroll_y: f32,
    restore_list_scroll: Option<f32>,
    last_list_host: Option<ListHost>,
    /// Last vertical scroll offset of the reading pane, restored across layout switches.
    reading_scroll_y: f32,
    restore_reading_scroll: Option<f32>,
    last_reading_host: Option<ReadingHost>,
    /// Older-mail scroll paging state for the open folder.
    paging: OlderPaging,
    /// Last time the list was reloaded progressively during first sync.
    last_progressive: Instant,
    /// Multi-selected rows in the message list.
    selected_rows: HashSet<RowKey>,
    templates: Vec<TemplateInfo>,
    /// "Mẫu cho sinh viên": the quick-fill form of the template just picked.
    template_form: Option<crate::template_fill::TemplateForm>,
    outbox: Vec<OutboxItem>,
    draft_subjects: HashMap<DraftId, String>,
    show_outbox: bool,
    outbox_tracker: OutboxTracker,
    uncertain_sends: UncertainSendState,
    open_sent_for: Option<AccountId>,
    snoozed: Vec<SnoozedView>,
    show_snoozed: bool,
    /// Forwarding outside the organisation waiting for the user's decision.
    alerts: Vec<ForwardingAlert>,
    compose: Option<Compose>,
    /// Recipient suggestions per account ([`Query::Correspondents`]), refreshed when a compose
    /// window opens.
    correspondents: HashMap<AccountId, Vec<vietmail_core_types::EmailAddress>>,
    /// Drafts whose compose window closed immediately on Gửi while `Command::Send` commits.
    sending_drafts: HashMap<DraftId, Compose>,
    /// Draft rows hidden from the list while their 5-second discard undo toast or discard job runs.
    hidden_drafts: HashSet<MessageId>,
    /// `Command::DiscardDraft` jobs currently in flight (`desktop_close` waits for them).
    pending_discards: usize,
    opening_draft: bool,
    /// Inline reply currently being created (`Command::CreateDraft` in flight).
    pending_inline: Option<InlineTarget>,
    quit_after_save: bool,
    speech: speech::SpeechUi,
    account_form: Option<AccountForm>,
    /// The browser sign-in of the add-account form, while it waits ("Hủy" aborts it).
    oauth_job: Option<BrowserJob>,
    /// The Google sign-in being waited for (first-run screen, dialog, reconnect).
    sign_in: SignInState,
    /// A Google client ships with this build: "Đăng nhập với Google" is one click.
    google_ready: bool,
    /// The first account list arrived (until then the first-run screen is not decided).
    accounts_loaded: bool,
    /// Restore the desktop when the active browser tab returns, even if the window is minimized.
    oauth_window: egui::Context,
    /// Accounts signed in (or reconnected) whose first sync is still running, with their address.
    syncing: Vec<(AccountId, String)>,
    /// The V-Launcher (V-Eco) session: the launch state until `Host::connect_feco` settles it.
    veco: VecoState,
    settings: Option<Settings>,
    folder_dialog: Option<FolderDialog>,
    /// Keyword → display name of the account's labels.
    label_names: Vec<(String, String)>,
    user_templates: Vec<MessageRecord>,
    server_search: ServerSearchState,
    server_search_request: u64,
    /// When the active search also runs on the server (search as you type).
    server_search_due: Option<Instant>,
    /// The server search still running. One at a time: the account's connection answers them
    /// in turn, so a newer one waits rather than queueing behind searches nobody reads.
    server_search_busy: Option<(u64, Instant)>,
    /// A suspicious link waiting for the user's word ([`reading::link_risk`]).
    pending_link: Option<(String, reading::LinkRisk)>,
    /// Messages waiting for the "Xóa vĩnh viễn?" confirmation.
    pending_purge: Option<(AccountId, Vec<MessageId>)>,
    /// "Dọn thư" counted and waiting for the user's yes ([`Self::sweep_dialog`]).
    pending_sweep: Option<sweep::SweepAsk>,
    /// "Tạm ẩn › Chọn ngày giờ…" waiting for a time.
    snooze_pick: Option<SnoozePick>,
    /// Subjects of snoozed messages that came back since the last frame, toasted together.
    woke_up: Vec<Option<String>>,
    toasts: Vec<Toast>,
    /// Per-account sync state observed from reliable engine signals.
    sync_states: HashMap<AccountId, AccountSyncState>,
    /// Monotonic counter numbering user-triggered `ManualSync` requests.
    sync_requests: u64,
    dirty: bool,
    /// A refresh is due that may leave the active search as it is: only events that cannot
    /// change what it finds came since the last one.
    dirty_quiet: bool,
    last_refresh: Instant,
    /// The dark theme is shown (light by default, as in the design).
    dark: bool,
    /// Where `ui-prefs.json` and the S/MIME `trust-anchors` folder live.
    data_dir: PathBuf,
    /// The preferences last written to (or read from) `ui-prefs.json`.
    saved_prefs: Prefs,
    /// The open label as (keyword, display name): the list then shows its conversations across
    /// the account ([`Query::ThreadsByLabel`]) instead of the open folder's.
    label: Option<(String, String)>,
    /// Each account's AI set-up with the revision of the request that read it.
    ai: HashMap<AccountId, (u64, AiStatus)>,
    /// The Claude Code process last asked to wait for a question, and when.
    ai_warm: (Option<(AccountId, String)>, Option<Instant>),
    ai_revision: u64,
    ai_saving: Option<AccountId>,
    /// The build can link Google Gemini (`Host::gemini_available`).
    gemini_available: bool,
    /// The AI actions of the open conversation.
    ai_panel: AiPanel,
    /// The Gemini link waiting in the browser: for which account, which try.
    ai_link: Option<(AccountId, u64, BrowserJob)>,
    ai_attempt: u64,
}

impl DesktopApp {
    /// Builds the app over a running host and asks for the first data. The window's own
    /// preferences (theme, reading pane, density) are read from `data_dir`;
    /// the fonts and styles are already installed ([`crate::startup::Startup`]). `veco` is the
    /// launch state; the V-Launcher sign-in (`Host::connect_feco`) starts here, off the UI thread,
    /// and updates the header pill when it settles.
    #[must_use]
    pub fn new(
        ctx: &egui::Context,
        runtime: Arc<tokio::runtime::Runtime>,
        host: Arc<Host>,
        data_dir: PathBuf,
        notes: Vec<String>,
        veco: VecoState,
    ) -> Self {
        let prefs = Prefs::load(&data_dir);
        theme::set_dark(ctx, prefs.dark());
        let wake_ctx = ctx.clone();
        #[cfg(target_os = "macos")]
        {
            let ctx = ctx.clone();
            vietmail_platform_win::notifier::on_activation(move || ctx.request_repaint());
        }
        let bridge = Bridge::new(runtime, host, Arc::new(move || wake_ctx.request_repaint()));
        let mut app = Self {
            bridge,
            clock: SystemClock::new(),
            accounts: Vec::new(),
            account: None,
            mailboxes: Vec::new(),
            mailbox: None,
            threads: Vec::new(),
            records: HashMap::new(),
            open: Vec::new(),
            mark_read_on_arrival: std::collections::HashSet::new(),
            views: HashMap::new(),
            files: HashMap::new(),
            invoices: HashMap::new(),
            matched_files: HashMap::new(),
            selected_thread: None,
            search: String::new(),
            submitted_search: String::new(),
            search_account: None,
            search_filters: SearchFilters::default(),
            search_notices: Vec::new(),
            search_pending_at: None,
            from_filter_input: String::new(),
            date_from_input: String::new(),
            date_to_input: String::new(),
            date_range_error: None,
            search_revision: 0,
            search_request: 0,
            search_shown: 0,
            fetches: 0,
            record_fetch: HashMap::new(),
            hits: None,
            sort: prefs.sort,
            pinned_first: prefs.pinned_first,
            focus: prefs.inbox_tab.focus(),
            quick_steps: Vec::new(),
            pane: prefs.pane,
            density: prefs.density,
            conversations: prefs.conversations,
            sidebar_drawer: false,
            single_column_reading: false,
            list_scroll_y: 0.0,
            restore_list_scroll: None,
            last_list_host: None,
            reading_scroll_y: 0.0,
            restore_reading_scroll: None,
            last_reading_host: None,
            paging: OlderPaging::new(None),
            last_progressive: Instant::now(),
            selected_rows: HashSet::new(),
            templates: Vec::new(),
            template_form: None,
            outbox: Vec::new(),
            draft_subjects: HashMap::new(),
            show_outbox: false,
            outbox_tracker: OutboxTracker::default(),
            uncertain_sends: UncertainSendState::default(),
            open_sent_for: None,
            snoozed: Vec::new(),
            show_snoozed: false,
            alerts: Vec::new(),
            compose: None,
            correspondents: HashMap::new(),
            sending_drafts: HashMap::new(),
            hidden_drafts: HashSet::new(),
            pending_discards: 0,
            opening_draft: false,
            pending_inline: None,
            quit_after_save: false,
            speech: speech::SpeechUi::default(),
            account_form: None,
            oauth_job: None,
            sign_in: SignInState::default(),
            google_ready: account_form::google_configured_default(&data_dir),
            accounts_loaded: false,
            oauth_window: ctx.clone(),
            syncing: Vec::new(),
            veco,
            settings: None,
            folder_dialog: None,
            label_names: Vec::new(),
            user_templates: Vec::new(),
            server_search: ServerSearchState::Idle,
            server_search_request: 0,
            server_search_due: None,
            server_search_busy: None,
            pending_link: None,
            pending_purge: None,
            pending_sweep: None,
            snooze_pick: None,
            woke_up: Vec::new(),
            toasts: Vec::new(),
            sync_states: HashMap::new(),
            sync_requests: 0,
            dirty: false,
            dirty_quiet: false,
            last_refresh: Instant::now(),
            dark: prefs.dark(),
            data_dir,
            saved_prefs: prefs,
            label: None,
            ai: HashMap::new(),
            ai_warm: (None, None),
            ai_revision: 0,
            ai_saving: None,
            gemini_available: false,
            ai_panel: AiPanel::default(),
            ai_link: None,
            ai_attempt: 0,
        };
        if !Prefs::saved(&app.data_dir) {
            // Record the first run's choices (the inbox tab above all) so that adding an account
            // later does not make this profile look like an older one.
            if let Err(e) = prefs.save(&app.data_dir) {
                app.toast(format!("Không lưu được tùy chọn giao diện vào {}: {e}", app.data_dir.display()), true);
            }
        }
        for note in notes {
            app.toast(note, false);
        }
        app.query(Tag::Templates, Query::StudentTemplates);
        app.query(Tag::Accounts, Query::Accounts);
        app.bridge.run(Tag::Veco, |host| async move { Ok(Done::Veco(host.connect_feco().await)) });
        app
    }

    // ---- engine calls ------------------------------------------------------------------

    fn query(&self, tag: Tag, q: Query) {
        self.bridge.run(tag, |host| async move { host.engine().query(q).await.map(Done::Query) });
    }

    fn command(&self, tag: Tag, c: Command) {
        self.bridge.run(tag, |host| async move { host.engine().execute(c).await.map(Done::Command) });
    }

    /// Reads the open messages again after a setting they are shown by changed; until the answers
    /// come they stay as they are. What was kept of other messages is dropped.
    fn reread_open(&mut self) {
        self.views.retain(|id, _| self.open.contains(id));
        let Some(account) = self.account else { return };
        for id in &self.open {
            self.command(Tag::Read(*id), Command::ReadMessage { account, message: *id });
        }
    }

    fn changed(&self, toast: &str, reread: Option<MessageId>, c: Command) {
        self.command(Tag::Changed { toast: toast.to_owned(), reread }, c);
    }

    /// Asks again for everything on screen.
    fn refresh(&mut self) {
        self.reload(true);
    }

    /// Asks again for everything on screen, the active search only when `search`.
    fn reload(&mut self, search: bool) {
        self.dirty = false;
        self.dirty_quiet = false;
        self.last_refresh = Instant::now();
        if search {
            self.search_again();
        }
        self.query(Tag::Accounts, Query::Accounts);
        if let Some(account) = self.account {
            self.query(Tag::Mailboxes(account), Query::Mailboxes { account });
            self.query(Tag::Outbox(account), Query::Outbox { account });
            self.query(Tag::LabelNames(account), Query::LabelNames { account });
            self.query(Tag::UserTemplates(account), Query::Templates { account });
            self.query(Tag::Snoozed(account), Query::Snoozed { account });
            self.query(Tag::QuickSteps(account), Query::QuickSteps { account });
            self.query(Tag::Forwarding(account), Query::ForwardingAlerts { account });
            self.load_list();
        }
    }

    /// The active search again, so that its hits do not keep flags a sync or another action
    /// changed.
    fn search_again(&mut self) {
        if let Some(account) = self.account
            && self.hits.is_some()
            && !self.submitted_search.is_empty()
        {
            self.ask_search(account, self.submitted_search.clone());
        }
    }

    /// Numbers a request that brings message records.
    fn next_fetch(&mut self) -> u64 {
        self.fetches += 1;
        self.fetches
    }

    /// Keeps each of `messages` (the answer to fetch `fetch`) unless the record held is from a
    /// newer fetch, and shows what is kept in the search hits too.
    fn store_records(&mut self, fetch: u64, messages: impl IntoIterator<Item = MessageRecord>) {
        for m in messages {
            if self.record_fetch.get(&m.id).is_some_and(|held| *held > fetch) {
                continue;
            }
            self.record_fetch.insert(m.id, fetch);
            if let Some(hit) = self.hits.iter_mut().flatten().find(|h| h.id == m.id) {
                hit.clone_from(&m);
            }
            self.records.insert(m.id, m);
        }
    }

    fn ask_search(&mut self, account: AccountId, query: String) {
        self.search_request = self.next_fetch();
        let tag = Tag::Search { revision: self.search_revision, request: self.search_request };
        self.query(tag, Query::Search { account, query, mailbox: None });
    }

    /// Asks for the conversation list on screen (the open label's, else the open folder's) and
    /// the records it needs, so that nothing on screen keeps flags a sync or another action
    /// changed. The active search does not depend on the folder, label, order or tab:
    /// [`Self::refresh`] asks for it.
    fn load_list(&mut self) {
        let Some(account) = self.account else { return };
        // The open messages one by one: a search hit, an older message past the first page or
        // one filed under a label may be outside the folder page read below.
        for message in self.open.clone() {
            let fetch = self.next_fetch();
            self.query(Tag::Record(account, fetch), Query::Message { account, message });
        }
        let label = self.label.as_ref().map(|(_, name)| name.as_str());
        let page = Page { offset: 0, limit: self.paging.local_limit };
        let Some((tag, query)) =
            thread_list_query(account, self.mailbox, label, self.sort, self.pinned_first, self.focus, page)
        else {
            return;
        };
        self.query(tag, query);
        if let (None, Some(mailbox)) = (label, self.mailbox) {
            let fetch = self.next_fetch();
            self.query(Tag::Records(account, mailbox, fetch), Query::Messages { account, mailbox, page });
        }
    }

    /// Whether the open account is currently running its first sync.
    fn is_first_syncing(&self) -> bool {
        self.account.is_some_and(|open| self.syncing.iter().any(|(a, _)| *a == open))
    }

    /// Whether the currently open folder is backed by a server mailbox (so `LoadOlder` can run).
    fn open_mailbox_has_server(&self) -> bool {
        self.mailbox.is_some_and(|id| self.mailboxes.iter().any(|m| m.record.id == id && m.record.server.is_some()))
    }

    /// Whether `account` can run a manual `Command::SyncNow` right now (connected, not waiting on
    /// reauthentication, and not already running a first or manual sync).
    fn can_sync_now(&self, account: AccountId) -> bool {
        if self.syncing.iter().any(|(a, _)| *a == account) {
            return false;
        }
        if self.sync_states.get(&account).is_some_and(|s| s.manual_sync.is_some() || s.auth_required) {
            return false;
        }
        matches!(
            self.accounts.iter().find(|a| a.record.id == account).map(|a| a.status),
            Some(AccountStatus::Active)
        )
    }

    /// Current compact sync display state for `account`, derived strictly from reliable signals.
    fn sync_display(&self, account: AccountId) -> Option<texts::sync::SyncDisplay<'_>> {
        let view = self.accounts.iter().find(|a| a.record.id == account);
        let first_syncing = self.syncing.iter().any(|(a, _)| *a == account);
        if view.is_none() && !first_syncing {
            return None;
        }
        let state = self.sync_states.get(&account);
        let last_success = state.and_then(|s| s.last_synced_at);
        let can_reconnect_google = view.is_some_and(|v| {
            v.record.provider == vietmail_core_types::ProviderKind::Gmail && v.record.shared.is_none()
        });
        let status = view.map(|v| v.status);

        if status == Some(AccountStatus::AuthRequired) || state.is_some_and(|s| s.auth_required) {
            return Some(texts::sync::SyncDisplay::AuthRequired { can_reconnect_google, last_success });
        }
        if first_syncing || state.is_some_and(|s| s.manual_sync.is_some()) {
            return Some(texts::sync::SyncDisplay::Syncing { last_success });
        }
        if status == Some(AccountStatus::Offline) {
            return Some(texts::sync::SyncDisplay::Offline { can_reconnect_google });
        }
        if let Some(error) = state.and_then(|s| s.last_error.as_ref()) {
            return Some(if matches!(error, ErrorCode::NetworkUnavailable) {
                texts::sync::SyncDisplay::NetworkOffline { last_success }
            } else {
                texts::sync::SyncDisplay::Error { error, last_success }
            });
        }
        if let Some(last_success) = last_success {
            let ops_pending = state.map_or(0, |s| s.ops_pending);
            return Some(texts::sync::SyncDisplay::Synced { last_success, ops_pending });
        }
        Some(texts::sync::SyncDisplay::Pending)
    }

    /// Names the account in sync-error toasts whenever multiple accounts exist or a background
    /// account fails, so another account's failure is never mistaken for the open one.
    fn sync_toast_prefix(&self, account: AccountId) -> String {
        if (self.accounts.len() > 1 || self.account != Some(account))
            && let Some(addr) = self.accounts.iter().find(|a| a.record.id == account).map(|a| a.record.address.addr.as_str())
        {
            return format!("Đồng bộ {addr} thất bại: ");
        }
        "Đồng bộ thất bại: ".to_owned()
    }

    /// Quiet manual refresh (header button and F5): triggers server sync when supported for the
    /// open account and reloads the local view without a success toast.
    fn trigger_refresh(&mut self) {
        if let Some(account) = self.account {
            if self.can_sync_now(account) {
                self.sync_requests = self.sync_requests.wrapping_add(1);
                let request = self.sync_requests;
                self.sync_states.entry(account).or_default().start_manual_sync(request);
                self.command(Tag::ManualSync { account, request }, Command::SyncNow { account });
            }
            self.refresh();
        }
    }

    /// When conversations are ungrouped, asks for any individual message record missing from the
    /// cache so every flat row can show its own sender, subject, date and flags.
    fn fetch_missing_flat_records(&mut self) {
        if self.conversations {
            return;
        }
        let Some(account) = self.account else { return };
        let mut missing = Vec::new();
        let mut seen = HashSet::new();
        for t in &self.threads {
            for &id in &t.messages {
                if !self.records.contains_key(&id) && seen.insert(id) {
                    missing.push(id);
                }
            }
        }
        for message in missing {
            let fetch = self.next_fetch();
            self.query(Tag::Record(account, fetch), Query::Message { account, message });
        }
    }

    /// Drops multi-select keys that are no longer present in `self.threads`.
    fn prune_selected_rows(&mut self) {
        if self.hits.is_some() || self.selected_rows.is_empty() {
            return;
        }
        if self.conversations {
            self.selected_rows
                .retain(|k| matches!(k, RowKey::Thread(id) if self.threads.iter().any(|t| t.id == *id)));
        } else {
            self.selected_rows
                .retain(|k| matches!(k, RowKey::Message(id) if self.threads.iter().any(|t| t.messages.contains(id))));
        }
    }

    fn start_load_older(&mut self, account: AccountId, mailbox: MailboxId, page_size: usize) {
        self.paging.key = Some((account, mailbox));
        self.paging.in_flight = true;
        self.paging.armed = false;
        self.paging.retry_after = None;
        self.command(Tag::Older(account, mailbox), Command::LoadOlder { account, mailbox, page_size });
    }

    /// Whether an inline reply anchored at `target` still matches the open account and selection.
    fn inline_target_valid(&self, target: InlineTarget) -> bool {
        self.account == Some(target.account) && self.open.contains(&target.message)
    }

    /// Dismisses any inline reply whose anchored `(account, message)` is no longer on screen
    /// (discarding untouched fresh drafts silently or saving edits to Thư nháp) so stale
    /// recipients never survive an account or selection change.
    fn reconcile_inline_reply(&mut self) {
        if let Some(target) = self.pending_inline
            && !self.inline_target_valid(target)
        {
            self.pending_inline = None;
        }
        let stale = self
            .compose
            .as_ref()
            .and_then(|c| c.inline)
            .is_some_and(|target| !self.inline_target_valid(target));
        if stale {
            self.close_compose();
        }
    }

    fn close_reader(&mut self) {
        self.open.clear();
        self.single_column_reading = false;
        self.reading_scroll_y = 0.0;
        self.restore_reading_scroll = None;
        self.ai_panel.reset();
        self.reconcile_inline_reply();
    }

    /// The open conversation when `message` is in it, else `message` alone.
    fn conversation_of(&self, message: MessageId) -> Vec<MessageId> {
        if self.open.contains(&message) { self.open.clone() } else { vec![message] }
    }

    fn remove_from_reader(&mut self, message: MessageId) {
        if self.open.contains(&message) {
            self.open.retain(|m| *m != message);
            if self.open.is_empty() {
                self.single_column_reading = false;
                self.reading_scroll_y = 0.0;
                self.restore_reading_scroll = None;
            }
            self.ai_panel.reset();
            self.reconcile_inline_reply();
        }
    }

    fn read(&mut self, account: AccountId, ids: Vec<MessageId>) {
        for id in &ids {
            self.command(Tag::Read(*id), Command::ReadMessage { account, message: *id });
            if !self.records.contains_key(id) {
                // Marked read when the record arrives (`Tag::Record`).
                self.mark_read_on_arrival.insert(*id);
                let fetch = self.next_fetch();
                self.query(Tag::Record(account, fetch), Query::Message { account, message: *id });
                continue;
            }
            let unseen = self.records.get(id).is_some_and(|r| !r.keywords.iter().any(|k| k.as_str() == Keyword::SEEN));
            if unseen && let Ok(seen) = Keyword::new(Keyword::SEEN) {
                self.command(
                    Tag::Changed { toast: String::new(), reread: None },
                    Command::SetKeyword { account, message: *id, keyword: seen, set: true },
                );
            }
        }
        if self.open != ids {
            // An AI result belongs to the conversation it was asked for.
            self.ai_panel.reset();
            self.reading_scroll_y = 0.0;
            self.restore_reading_scroll = None;
        }
        self.open = ids;
        self.single_column_reading = !self.open.is_empty();
        self.reconcile_inline_reply();
    }

    /// A notification was clicked: its account's Inbox, and its message when it names one. An
    /// account no longer here leaves the screen as it is.
    #[cfg_attr(not(any(windows, target_os = "macos")), allow(dead_code))]
    fn activate(&mut self, account: AccountId, message: Option<MessageId>) {
        if !self.accounts.iter().any(|a| a.record.id == account) {
            return;
        }
        if self.account == Some(account) {
            let inbox = self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)).map(|m| m.record.id);
            if let Some(inbox) = inbox
                && self.mailbox != Some(inbox)
            {
                self.select_mailbox(inbox);
            }
        } else {
            // The account's mailbox list opens on its Inbox when it arrives.
            self.select_account(account);
        }
        if let Some(message) = message {
            self.read(account, vec![message]);
        }
        self.dirty = true;
    }

    fn select_account(&mut self, account: AccountId) {
        if self.account != Some(account) {
            self.outbox.clear();
            self.draft_subjects.clear();
            self.account = Some(account);
            self.mailbox = None;
            self.threads.clear();
            self.records.clear();
            self.record_fetch.clear();
            self.close_reader();
            self.selected_thread = None;
            self.selected_rows.clear();
            self.list_scroll_y = 0.0;
            self.restore_list_scroll = None;
            self.paging = OlderPaging::new(None);
            self.label_names.clear();
            self.label = None;
            self.reset_search();
            self.snoozed.clear();
            self.alerts.clear();
            self.ai_panel.reset();
            self.request_ai_settings(account);
            self.ensure_correspondents(account);
        }
        self.refresh();
    }

    /// Loads correspondents for `account` once so the `Từ…` search filter has suggestions ready.
    fn ensure_correspondents(&mut self, account: AccountId) {
        if !self.correspondents.contains_key(&account) {
            self.query(Tag::Correspondents(account), Query::Correspondents { account });
        }
    }

    /// Whether `account` cannot reach its server right now (offline account or network outage).
    fn is_account_offline(&self, account: AccountId) -> bool {
        self.accounts.iter().find(|a| a.record.id == account).is_some_and(|a| a.status == AccountStatus::Offline)
            || matches!(
                self.sync_display(account),
                Some(texts::sync::SyncDisplay::Offline { .. } | texts::sync::SyncDisplay::NetworkOffline { .. })
            )
    }

    // ---- AI assistant ------------------------------------------------------------------

    /// The open account's AI provider, when AI actions can be offered.
    fn ai_ready(&self) -> Option<ActiveProvider> {
        if self.ai_saving.is_some() || self.ai_link.is_some() {
            return None;
        }
        self.ai.get(&self.account?).and_then(|(_, status)| status.ready().cloned())
    }

    /// Reads `account`'s AI set-up again; an answer to an earlier request is then ignored. The
    /// status in force stays until the answer comes.
    fn request_ai_settings(&mut self, account: AccountId) {
        self.ai_revision = self.ai_revision.wrapping_add(1);
        let revision = self.ai_revision;
        self.ai.entry(account).or_insert((revision, AiStatus::Loading)).0 = revision;
        self.bridge.run(Tag::AiSettings { account, revision }, move |host| async move {
            let gemini_available = host.gemini_available();
            let result = host.engine().query(Query::AiSettings { account }).await?;
            Ok(Done::AiSettings { result, gemini_available })
        });
    }

    /// `account`'s AI set-up arrived (or could not be read: AI actions are then hidden).
    fn ai_settings_arrived(
        &mut self,
        account: AccountId,
        revision: u64,
        result: Result<(QueryResult, bool), ErrorCode>,
    ) {
        if self.ai.get(&account).map(|(r, _)| *r) != Some(revision) {
            return;
        }
        let mut standby = None;
        let status = match result {
            Ok((
                QueryResult::AiSettings { config, has_api_key, standby: other, standby_has_key },
                gemini_available,
            )) => {
                self.gemini_available = gemini_available;
                let oauth = config.as_ref().is_some_and(|c| c.kind == vietmail_core_types::AiProviderKind::GeminiOAuth);
                standby = other.map(|c| (c, standby_has_key));
                AiStatus::of(config.as_ref(), has_api_key && (!oauth || gemini_available))
            }
            Ok(_) => AiStatus::Failed(texts::ai::ANSWER_INVALID.to_owned()),
            Err(e) => AiStatus::Failed(texts::error(&e)),
        };
        if let Some(st) = self.settings.as_mut().filter(|s| s.account == account) {
            st.ai.set_status(status.clone(), self.gemini_available);
            st.ai.set_standby(standby);
        }
        self.ai.insert(account, (revision, status));
        let current = self.ai_ready();
        self.ai_panel.provider_changed(self.account, current.as_ref());
    }

    fn on_ai_intent(&mut self, account: AccountId, intent: AiIntent) {
        if self.ai_saving.is_some() || (self.ai_link.is_some() && !matches!(intent, AiIntent::CancelLink)) {
            self.toast("Hãy hoàn tất thiết lập AI đang mở trước.", false);
            return;
        }
        self.ai_panel.reset();
        match intent {
            AiIntent::Link { model } => self.link_gemini(account, model),
            AiIntent::CancelLink => {
                if self.ai_link.as_ref().is_none_or(|(_, _, job)| job.stop()) {
                    self.ai_link = None;
                    if let Some(st) = &mut self.settings {
                        st.ai.linking = None;
                    }
                } else {
                    self.toast(texts::ai::LINK_FINISHING, false);
                }
            }
            AiIntent::SaveKey { config, key } => {
                self.save_ai(account, texts::ai::SAVED, Command::ConfigureAi { account, config, api_key: key });
            }
            AiIntent::UseCli { config } => {
                self.save_ai(account, texts::ai_cli::SAVED, Command::ConfigureAi { account, config, api_key: None });
            }
            AiIntent::Clear => self.save_ai(account, texts::ai::CLEARED, Command::ClearAi { account }),
        }
    }

    fn save_ai(&mut self, account: AccountId, note: &'static str, c: Command) {
        if let Some(st) = &mut self.settings {
            st.busy = true;
        }
        self.ai_saving = Some(account);
        self.command(Tag::AiSaved { account, note }, c);
    }

    fn browser_attempt(&self) -> OAuthAttempt {
        let ctx = self.oauth_window.clone();
        OAuthAttempt::with_redirect_handler(move || {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            // Windows can restrict foreground activation. Keep the taskbar fallback.
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
        })
    }

    /// "Liên kết với Google": the host runs the PKCE sign-in on its own loopback port, on the
    /// engine runtime; "Hủy" stops it unless the host is already storing the link.
    fn link_gemini(&mut self, account: AccountId, model: String) {
        if let Some((_, _, job)) = &self.ai_link
            && !job.stop()
        {
            self.toast(texts::ai::LINK_FINISHING, false);
            return;
        }
        self.ai_attempt = self.ai_attempt.wrapping_add(1);
        let attempt = self.ai_attempt;
        let oauth = self.browser_attempt();
        let host_attempt = oauth.clone();
        let task = self.bridge.run_abortable(Tag::AiLink { account, attempt }, move |host| async move {
            let browser = system_browser()?;
            host.link_gemini(account, model, browser, &host_attempt).await?;
            Ok(Done::Command(CommandResult::Done))
        });
        self.ai_link = Some((account, attempt, BrowserJob { task, attempt: oauth }));
        if let Some(st) = self.settings.as_mut().filter(|s| s.account == account) {
            st.ai.linking = Some(Instant::now());
            st.ai.error = None;
        }
    }

    /// The Gemini link of try `attempt` ended (`error`: why not). A cancelled or replaced try
    /// changes nothing on screen; the set-up is read again either way.
    fn ai_linked(&mut self, account: AccountId, attempt: u64, error: Option<&ErrorCode>) {
        let current = matches!(&self.ai_link, Some((a, n, _)) if *a == account && *n == attempt);
        if current {
            self.ai_link = None;
            self.ai.remove(&account);
            let text = error.map(crate::ai::link_error);
            match self.settings.as_mut().filter(|s| s.account == account) {
                Some(st) => {
                    st.ai.linking = None;
                    st.ai.finishing = false;
                    match text {
                        Some(text) => st.ai.error = Some(text),
                        None => st.note = Some((texts::ai::LINKED.to_owned(), false)),
                    }
                }
                None => match text {
                    Some(text) => self.toast(text, true),
                    None => self.toast(texts::ai::LINKED, false),
                },
            }
        }
        self.request_ai_settings(account);
    }

    /// Which Claude Code process should wait for a question: the one "Hỏi thử" would use while
    /// the AI settings show Claude Code, else the account's when it uses Claude Code and a
    /// conversation is open. Nothing is sent to it before the user confirms an action.
    fn ai_warm_target(&self) -> Option<(AccountId, String)> {
        if let Some(st) = self.settings.as_ref()
            && st.tab == crate::settings::Tab::Ai
        {
            return if st.ai.shows_cli() { st.ai.cli.warm_target().map(|model| (st.account, model)) } else { None };
        }
        if self.ai_saving.is_some() || self.ai_link.is_some() {
            return None;
        }
        let claude = |account: AccountId| {
            self.ai
                .get(&account)
                .and_then(|(_, status)| status.ready())
                .filter(|p| p.kind == vietmail_core_types::AiProviderKind::ClaudeCli)
                .map(|p| (account, p.model.clone()))
        };
        // Writing a mail ("Viết cùng AI"), or reading one (summary, translation, replies).
        let writing = self.compose.as_ref().filter(|c| c.mode != crate::compose::WindowMode::Minimized);
        writing
            .and_then(|c| claude(c.account))
            .or_else(|| if self.open.is_empty() { None } else { self.account.and_then(claude) })
    }

    /// Keeps the spare Claude Code process in step with [`Self::ai_warm_target`]: asked again
    /// every few seconds while the app is in use (the host ends it after a minute without), and
    /// ended at once when no longer wanted.
    fn keep_ai_warm(&mut self, now: Instant) {
        const REFRESH: Duration = Duration::from_secs(10);
        let want = self.ai_warm_target();
        let changed = want != self.ai_warm.0;
        let due = want.is_some() && self.ai_warm.1.is_none_or(|at| now.duration_since(at) >= REFRESH);
        if changed || due {
            self.ai_warm = (want.clone(), Some(now));
            self.bridge.link().keep_ai_warm(want);
        }
    }

    /// The app closes: the spare Claude Code process ends with it.
    pub fn shutdown(&self) {
        self.bridge.link().ai_shutdown();
    }

    /// The user picked an AI action on `message`: it runs at once.
    fn ask_ai(&mut self, account: AccountId, message: MessageId, action: AiAction) {
        let Some(provider) = self.ai_ready() else {
            self.toast(texts::ai::NOT_SET_UP, true);
            return;
        };
        let messages = if action == AiAction::Summarize { self.open.len().max(1) } else { 1 };
        let address = self.my_address().unwrap_or_default();
        self.ai_panel.ask(AiRequest { account, address, message, action, provider, messages });
        self.ai_run();
    }

    /// Runs the action asked when the account and provider are still those it was asked for.
    fn ai_run(&mut self) {
        let current = self.ai_ready();
        let Some((request, confirmed)) = self.ai_panel.answer(true, self.account, current.as_ref()) else { return };
        if confirmed.provider.kind == vietmail_core_types::AiProviderKind::ClaudeCli {
            // Claude Code's answer shows word by word.
            self.ai_panel.follow(self.bridge.link().ai_stream());
        }
        let command = confirmed.action.command(confirmed.account, confirmed.message);
        let task = self.bridge.run_abortable(Tag::AiRun { request }, move |host| async move {
            host.engine().execute(command).await.map(Done::Command)
        });
        self.ai_panel.started(request, task);
    }

    /// The provider answered request `request`: shown when it is still the one waited for.
    fn ai_answered(&mut self, request: u64, result: Result<CommandResult, &ErrorCode>) {
        let current = self.ai_ready();
        let Some(confirmed) = self.ai_panel.settle(request, self.account, current.as_ref()) else { return };
        let outcome = match result {
            Ok(CommandResult::AiSummary { summary, messages }) => AiOutcome::Summary { summary, messages },
            Ok(CommandResult::AiTranslation { translation }) => AiOutcome::Translation(translation.text),
            Ok(CommandResult::SmartReplies { suggestions }) => AiOutcome::Replies(suggestions),
            Ok(_) => return self.ai_panel.fail(texts::ai::ANSWER_INVALID.to_owned()),
            Err(e) => return self.ai_panel.fail(texts::error(e)),
        };
        self.ai_panel.finish(confirmed, outcome);
    }

    fn on_ai_panel(&mut self, action: PanelAction) {
        match action {
            PanelAction::Cancel => self.ai_panel.stop(),
            PanelAction::Close => self.ai_panel.dismiss(),
            // Only a draft, left for the user to edit and send.
            PanelAction::Draft { account, message, text } if self.account == Some(account) => {
                let inline = self.open.contains(&message).then_some(InlineTarget { account, message, all: false });
                self.open_draft_as(false, inline, move |host| async move {
                    host.engine()
                        .execute(Command::CreateSmartReplyDraft { account, message, text })
                        .await
                        .map(Done::Command)
                });
            }
            PanelAction::Draft { .. } => self.ai_panel.reset(),
        }
    }

    fn select_mailbox(&mut self, mailbox: MailboxId) {
        self.mailbox = Some(mailbox);
        self.label = None;
        self.paging = OlderPaging::new(self.account.map(|a| (a, mailbox)));
        self.close_reader();
        self.selected_thread = None;
        self.selected_rows.clear();
        self.list_scroll_y = 0.0;
        self.restore_list_scroll = None;
        self.reset_search();
        self.load_list();
    }

    /// Opens a label (its conversations across the account) or, with `None`, goes back to the
    /// open folder.
    fn select_label(&mut self, label: Option<(String, String)>) {
        self.label = label;
        self.paging =
            if self.label.is_some() { OlderPaging::new(None) } else { OlderPaging::new(self.account.zip(self.mailbox)) };
        self.threads.clear();
        self.close_reader();
        self.selected_thread = None;
        self.selected_rows.clear();
        self.list_scroll_y = 0.0;
        self.restore_list_scroll = None;
        self.reset_search();
        self.load_list();
    }

    /// Settles the V-Launcher sign-in in the header pill and Cài đặt › Chung.
    fn set_veco(&mut self, next: VecoState) {
        if let Some(note) = self.veco.transition_note(&next) {
            self.toast(note, true);
        }
        if let Some(st) = &mut self.settings {
            st.veco = Some(next.status());
        }
        self.veco = next;
    }

    fn toast(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        if !text.is_empty() {
            let secs = if error { 8 } else { 4 };
            self.toasts.push(Toast {
                text,
                error,
                until: Instant::now() + Duration::from_secs(secs),
                undo: None,
                sending: None,
                detail: None,
                show_detail: false,
            });
        }
    }

    /// Plain Vietnamese error toast; the engine's technical code stays hidden behind "Chi tiết".
    fn error_toast(&mut self, text: impl Into<String>, error: &ErrorCode) {
        let text = text.into();
        if !text.is_empty() {
            self.toasts.push(Toast {
                text,
                error: true,
                until: Instant::now() + Duration::from_secs(8),
                undo: None,
                sending: None,
                detail: Some(texts::error_detail(error)),
                show_detail: false,
            });
        }
    }

    // ---- replies -----------------------------------------------------------------------

    fn handle(&mut self, ctx: &egui::Context) {
        for update in self.bridge.drain() {
            match update {
                Update::Event(event) => self.on_event(&event),
                Update::Reply { tag, result } => match result {
                    Ok(done) => self.on_done(tag, done),
                    Err(e) => self.on_error(tag, &e),
                },
            }
        }
        if let Some(text) = woke_up_text(&std::mem::take(&mut self.woke_up)) {
            self.toast(text, false);
        }
        let now = Instant::now();
        self.keep_ai_warm(now);
        self.tick_autosave(ctx, now);
        self.tick_compose();
        self.expire_toasts(now);
        if let Some(due) = self.search_pending_at {
            if now >= due {
                self.search_pending_at = None;
                self.run_search();
            } else {
                ctx.request_repaint_after(due.saturating_duration_since(now));
            }
        }
        if let Some(wait) = self.tick_server_search(now) {
            ctx.request_repaint_after(wait);
        }
        if self.is_first_syncing() {
            if progressive_due(self.last_progressive, now) {
                self.last_progressive = now;
                self.dirty_quiet = true;
                ctx.request_repaint_after(PROGRESSIVE_REFRESH);
            } else {
                let wait = PROGRESSIVE_REFRESH.saturating_sub(now.saturating_duration_since(self.last_progressive));
                ctx.request_repaint_after(wait);
            }
        }
        if self.dirty || self.dirty_quiet {
            if self.last_refresh.elapsed() >= REFRESH_DEBOUNCE {
                self.reload(self.dirty);
            } else {
                ctx.request_repaint_after(REFRESH_DEBOUNCE);
            }
        }
    }

    fn on_event(&mut self, event: &DomainEvent) {
        match event {
            DomainEvent::SyncFailed { account, error } => {
                // A dropped connection or a busy server is retried in the background within
                // seconds: show the inline state immediately and toast only once per streak.
                if self.sync_states.entry(*account).or_default().on_sync_failed_event(error) {
                    let prefix = self.sync_toast_prefix(*account);
                    self.error_toast(format!("{prefix}{}", texts::error(error)), error);
                }
            }
            DomainEvent::SyncCompleted { account, report } => {
                // The refresh below re-reads the open messages and the active search.
                self.sync_states.entry(*account).or_default().on_sync_completed(
                    self.clock.now_utc(),
                    report.ops_pending,
                    None,
                );
                if let Some(view) = self.accounts.iter_mut().find(|a| a.record.id == *account && a.status == AccountStatus::AuthRequired) {
                    view.status = AccountStatus::Active;
                }
            }
            DomainEvent::AuthRequired { account } => {
                self.sync_states.entry(*account).or_default().on_auth_required();
            }
            DomainEvent::AccountRemoved { account } => {
                self.sync_states.remove(account);
                self.syncing.retain(|(a, _)| a != account);
            }
            DomainEvent::ExternalForwardingDetected { target_address, .. } => {
                self.toast(format!("Cảnh báo: thư đang được tự động chuyển tiếp tới {target_address}"), true);
            }
            DomainEvent::OutboxStateChanged { account, item, state } => {
                let subject = self.outbox_tracker.subject(*item).map(str::to_owned);
                self.uncertain_sends.on_state_changed(*account, *item, state.as_ref(), subject);
                for notice in self.outbox_tracker.on_state_changed(*account, *item, state.as_ref()) {
                    match notice {
                        OutboxNotice::ClearUndo { item, .. } => {
                            self.toasts
                                .retain(|t| !matches!(&t.undo, Some(UndoAction::Send(u)) if u.item == item));
                        }
                        OutboxNotice::SentDelayed { text } => self.toast(text, false),
                        OutboxNotice::ActionableError { text, error } => self.error_toast(text, &error),
                    }
                }
            }
            DomainEvent::OutboxNeedsReview { account, item } => {
                let subject = self.outbox_tracker.subject(*item).map(str::to_owned);
                self.uncertain_sends.note_needs_review(*account, *item, subject);
            }
            DomainEvent::SnoozeWokeUp { message, .. } => {
                let subject = self
                    .snoozed
                    .iter()
                    .find(|v| v.message.id == *message)
                    .map(|v| &v.message)
                    .or_else(|| self.records.get(message))
                    .map(|r| r.subject.clone());
                self.woke_up.push(subject);
            }
            _ => {}
        }
        if changes_messages(event, self.account) {
            self.dirty = true;
        } else {
            self.dirty_quiet = true;
        }
    }

    #[allow(clippy::too_many_lines)] // one arm per kind of answer
    fn on_done(&mut self, tag: Tag, done: Done) {
        self.server_search_settled(&tag);
        if matches!(tag, Tag::OpenDraft { .. }) {
            self.opening_draft = false;
            self.pending_inline = None;
        }
        match (tag, done) {
            (Tag::AiSettings { account, revision }, Done::AiSettings { result, gemini_available }) => {
                self.ai_settings_arrived(account, revision, Ok((result, gemini_available)));
            }
            (Tag::AiLink { account, attempt }, _) => self.ai_linked(account, attempt, None),
            (Tag::AiSaved { account, note }, _) => {
                self.ai_saving = None;
                self.ai.remove(&account);
                if let Some(st) = self.settings.as_mut().filter(|s| s.account == account) {
                    st.busy = false;
                    st.note = Some((note.to_owned(), false));
                }
                self.request_ai_settings(account);
            }
            (Tag::AiRun { request }, Done::Command(result)) => self.ai_answered(request, Ok(result)),
            (Tag::ImmersiveReader(account, message), Done::Query(QueryResult::ImmersiveReader { document })) => {
                self.open_immersive_reader(account, message, document);
            }
            (Tag::OpenVietCalendar { gmail }, Done::VietCalendar { to_import: Some(file) }) => {
                self.toast(texts::vietcalendar_import(&file, gmail), false);
            }
            (Tag::ReadAloud, Done::Query(QueryResult::ReadAloudStatus { status })) => self.update_read_aloud(status),
            (Tag::DictationStarted(draft), Done::Command(CommandResult::Done)) => self.dictation_ready(draft, false),
            (Tag::DictationPaused(draft), Done::Command(CommandResult::Done)) => self.dictation_ready(draft, true),
            (Tag::DictationStopped(draft), Done::Command(CommandResult::Done)) => self.dictation_ended(draft),
            (Tag::DictationPoll(draft), Done::Command(CommandResult::DictationEvents { events })) => {
                self.dictation_events(draft, events);
            }
            (tag @ (Tag::Accounts | Tag::DemoSeeded), Done::Query(QueryResult::Accounts { accounts })) => {
                if tag == Tag::DemoSeeded {
                    self.toast(format!("Đã tạo hộp thư mẫu {} (ngoại tuyến).", crate::sample::SAMPLE_ADDRESS), false);
                }
                self.accounts_loaded = true;
                self.accounts = accounts;
                for view in &self.accounts {
                    if let Some(state) = self.sync_states.get_mut(&view.record.id) {
                        state.sync_account_status(view.status);
                    }
                }
                // An account just signed in stays open even when an older list (asked before it
                // was added) arrives first.
                let known = self.account.is_some_and(|a| {
                    self.accounts.iter().any(|v| v.record.id == a) || self.syncing.iter().any(|(s, _)| *s == a)
                });
                if !known && let Some(first) = self.accounts.first().map(|v| v.record.id) {
                    self.select_account(first);
                }
            }
            (Tag::Mailboxes(account), Done::Query(QueryResult::Mailboxes { mut mailboxes }))
                if Some(account) == self.account =>
            {
                mailboxes.sort_by_key(|m| (role_order(m.record.role), m.record.name.to_lowercase()));
                self.mailboxes = mailboxes;
                if self.open_sent_for == Some(account) {
                    self.open_sent_for = None;
                    let sent = self
                        .mailboxes
                        .iter()
                        .find(|m| m.record.role == Some(MailboxRole::Sent))
                        .or_else(|| self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)))
                        .or(self.mailboxes.first());
                    if let Some(id) = sent.map(|m| m.record.id) {
                        self.select_mailbox(id);
                    }
                } else {
                    let known = self.mailbox.is_some_and(|id| self.mailboxes.iter().any(|m| m.record.id == id));
                    if !known {
                        let inbox = self
                            .mailboxes
                            .iter()
                            .find(|m| m.record.role == Some(MailboxRole::Inbox))
                            .or(self.mailboxes.first());
                        if let Some(id) = inbox.map(|m| m.record.id) {
                            self.select_mailbox(id);
                        }
                    }
                }
            }
            (Tag::Threads(account, mailbox), Done::Query(QueryResult::Threads { threads, .. }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox && self.label.is_none() =>
            {
                let prev_len = self.threads.len();
                self.threads = threads;
                if self.paging.key == Some((account, mailbox)) && self.paging.growing_local {
                    self.paging.growing_local = false;
                    if self.threads.len() > prev_len || self.threads.len() < self.paging.local_limit {
                        self.paging.armed = true;
                    }
                }
                self.prune_selected_rows();
            }
            (Tag::LabelThreads(account, name), Done::Query(QueryResult::Threads { threads, .. }))
                if Some(account) == self.account && self.label.as_ref().is_some_and(|(_, n)| *n == name) =>
            {
                self.threads = threads;
                self.prune_selected_rows();
                self.fetch_missing_flat_records();
            }
            (Tag::Record(account, fetch), Done::Query(QueryResult::Message { message: Some(record) }))
                if Some(account) == self.account =>
            {
                let id = record.id;
                self.store_records(fetch, [record]);
                // Judged on the newest record held, which a late answer did not replace.
                let opened = self.mark_read_on_arrival.remove(&id);
                let unseen =
                    self.records.get(&id).is_some_and(|r| !r.keywords.iter().any(|k| k.as_str() == Keyword::SEEN));
                if opened
                    && unseen
                    && self.open.contains(&id)
                    && let Ok(seen) = Keyword::new(Keyword::SEEN)
                {
                    self.command(
                        Tag::Changed { toast: String::new(), reread: None },
                        Command::SetKeyword { account, message: id, keyword: seen, set: true },
                    );
                }
            }
            (Tag::Veco, Done::Veco(status)) => self.set_veco(VecoState::from_status(&status)),
            (Tag::Records(account, mailbox, fetch), Done::Query(QueryResult::Messages { messages }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox =>
            {
                self.store_records(fetch, messages);
                self.fetch_missing_flat_records();
            }
            // An answer newer than the one shown is shown even while a newer request is on its
            // way, so that searches asked faster than they answer still show results; its rows
            // take the newest records held.
            (Tag::Search { revision, request }, Done::Query(QueryResult::Messages { messages }))
                if revision == self.search_revision
                    && self.search_account == self.account
                    && request > self.search_shown =>
            {
                self.search_shown = request;
                let ids: Vec<MessageId> = messages.iter().map(|m| m.id).collect();
                // The rows are rebuilt below: storing need not update the old ones one by one.
                self.hits = None;
                self.store_records(request, messages);
                let local: Vec<MessageRecord> = ids.iter().filter_map(|id| self.records.get(id).cloned()).collect();
                if let ServerSearchState::Loaded(server) = &mut self.server_search {
                    let prev = std::mem::take(server);
                    *server = search::dedup_server_hits(&local, prev);
                }
                self.hits = Some(local);
            }
            (Tag::Read(id), Done::Command(CommandResult::Reading { view })) => {
                self.views.insert(id, Ok(*view));
                // The body is stored now: its files can be listed.
                if let Some(account) = self.account {
                    self.query(Tag::Files(id), Query::Attachments { account, message: id });
                    self.query(Tag::Invoices(id), Query::EInvoices { account, message: id });
                    if self.hits.is_some() && self.open.contains(&id) {
                        let query = self.submitted_search.clone();
                        self.query(
                            Tag::Matches(id, self.search_revision),
                            Query::AttachmentMatches { account, message: id, query },
                        );
                    }
                }
            }
            (Tag::Invoices(id), Done::Query(QueryResult::EInvoices { invoices })) => {
                self.invoices.insert(id, invoices);
            }
            (Tag::Matches(id, revision), Done::Query(QueryResult::AttachmentMatches { names }))
                if revision == self.search_revision && self.search_account == self.account =>
            {
                self.matched_files.insert(id, names.iter().map(|n| n.as_str().to_owned()).collect());
            }
            (Tag::InvoiceReport { path }, Done::Query(QueryResult::EInvoiceReport { text })) => {
                match std::fs::write(&path, text) {
                    Ok(()) => self.toast(format!("Đã lưu bảng kê: {}", path.display()), false),
                    Err(e) => self.toast(format!("Không lưu được bảng kê: {e}"), true),
                }
            }
            (Tag::Files(id), Done::Query(QueryResult::Attachments { attachments })) => {
                self.files.insert(id, attachments);
            }
            (Tag::Answered(id), Done::Command(CommandResult::InvitationAnswered { calendar, .. })) => {
                // The reply waits in Hộp thư đi: it is queued here, not sent yet.
                let (text, error) = texts::rsvp_queued(&calendar);
                self.toast(text, error);
                if let Some(account) = self.account {
                    self.command(Tag::Read(id), Command::ReadMessage { account, message: id });
                }
                self.dirty = true;
            }
            (Tag::Changed { toast, .. }, Done::Command(CommandResult::SavedFile { path })) => {
                self.toast(format!("{toast} {}", path.display()), false);
            }
            (Tag::Changed { toast, .. }, Done::Command(CommandResult::OpenedFile { app, path })) => {
                self.toast(format!("{toast} {} ({})", app.name(), path.display()), false);
            }
            (Tag::Outbox(account), Done::Query(QueryResult::Outbox { items })) if Some(account) == self.account => {
                self.outbox = items;
                self.outbox_tracker.sync_outbox(account, &self.outbox, &self.draft_subjects, self.clock.now_utc());
                self.uncertain_sends.sync_outbox(account, &self.outbox, &self.draft_subjects);
                self.query(Tag::Drafts(account), Query::Drafts { account });
            }
            (Tag::Drafts(account), Done::Query(QueryResult::Drafts { drafts })) if self.account == Some(account) => {
                self.draft_subjects = drafts.into_iter().map(|d| (d.id, d.content.subject)).collect();
                self.outbox_tracker.sync_outbox(account, &self.outbox, &self.draft_subjects, self.clock.now_utc());
                self.uncertain_sends.update_subjects(account, &self.outbox, &self.draft_subjects);
            }
            (Tag::Templates, Done::Query(QueryResult::StudentTemplates { templates })) => self.templates = templates,
            (Tag::OpenDraft { fresh, inline }, Done::Command(CommandResult::Draft { draft })) => {
                self.show_draft_as(&draft, fresh, inline);
            }
            (Tag::OpenDraft { fresh, inline }, Done::Query(QueryResult::Draft { draft: Some(draft) })) => {
                self.show_draft_as(&draft, fresh, inline);
            }
            (Tag::OpenDraft { .. }, Done::Query(QueryResult::Draft { draft: None })) => {
                if let Some(c) = &mut self.compose {
                    c.failed();
                }
                self.toast(texts::compose::NOT_FOUND, true);
            }
            (Tag::Saved, done) => {
                if let Some(c) = &mut self.compose {
                    if let Done::Command(CommandResult::Draft { draft }) = done {
                        c.message = draft.message;
                    }
                    c.stored();
                }
                self.dirty = true;
                self.compose_settled();
            }
            (Tag::Autosaved { draft }, done) => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    if let Done::Command(CommandResult::Draft { draft: saved_draft }) = done {
                        c.message = saved_draft.message;
                    }
                    c.autosave_stored(Instant::now());
                }
                self.dirty = true;
                self.compose_settled();
            }
            (Tag::Sent { account, draft }, Done::Command(CommandResult::Outbox { item })) => {
                let subject = self.sending_drafts.remove(&draft).map(|c| c.subject);
                if let Some(s) = subject.as_ref().filter(|s| !s.trim().is_empty()) {
                    self.draft_subjects.insert(draft, s.clone());
                }
                self.toasts.retain(|t| t.sending != Some(draft));
                self.outbox_tracker.note_queued(account, item.id, item.state.clone(), subject);
                self.toasts.push(Toast {
                    text: outbox::TOAST_SENT.to_owned(),
                    error: false,
                    until: Instant::now() + Duration::from_secs(u64::from(outbox::undo_send_seconds())),
                    undo: Some(UndoAction::Send(UndoTarget { account, item: item.id, draft: item.draft })),
                    sending: None,
                    detail: None,
                    show_detail: false,
                });
                self.dirty = true;
            }
            (Tag::ResolveReview { toast, .. }, _) => {
                self.toast(toast, false);
                self.dirty = true;
            }
            (Tag::Undone { account, draft }, _) => {
                self.toast("Đã hoàn tác: thư trở lại bản nháp.", false);
                self.open_draft(false, move |host| async move {
                    host.engine().query(Query::Draft { account, draft }).await.map(Done::Query)
                });
                self.dirty = true;
            }
            (Tag::Discarded { message, .. }, _) => {
                self.pending_discards = self.pending_discards.saturating_sub(1);
                if let Some(id) = message {
                    self.hidden_drafts.remove(&id);
                }
                self.dirty = true;
            }
            (Tag::Settings, Done::Query(QueryResult::Rules { rules })) => {
                if let Some(st) = &mut self.settings {
                    st.rules = Some(rules);
                }
            }
            (Tag::Settings, Done::Query(QueryResult::Signatures { signatures })) => {
                if let Some(st) = &mut self.settings {
                    st.set_signatures(&signatures);
                }
            }
            (Tag::Settings, Done::Query(QueryResult::SecurityPolicy { policy })) => {
                if let Some(st) = &mut self.settings {
                    st.set_policy(&policy);
                }
            }
            (Tag::SenderImagesSaved { toast }, _) => {
                self.toast(toast, false);
                self.reread_open();
                self.dirty = true;
            }
            (Tag::SettingsSaved { note, reread_open }, done) => {
                let note = match done {
                    Done::Command(CommandResult::RulesSaved { on_server }) => {
                        if on_server {
                            "Đã lưu bộ lọc lên máy chủ (Sieve).".to_owned()
                        } else {
                            "Đã lưu bộ lọc.".to_owned()
                        }
                    }
                    Done::Command(CommandResult::SignaturesSaved { pushed }) => {
                        if pushed {
                            "Đã lưu chữ ký và đồng bộ lên máy chủ.".to_owned()
                        } else {
                            "Đã lưu chữ ký trên máy này.".to_owned()
                        }
                    }
                    Done::Command(CommandResult::Certificate { metadata }) => format!("{note} {}", metadata.subject),
                    Done::Command(CommandResult::Keys { fingerprints }) => {
                        format!("{note} {}", fingerprints.join(", "))
                    }
                    Done::Command(CommandResult::SharedMounted { accounts }) => {
                        format!("{note} {} hộp thư.", accounts.len())
                    }
                    _ => note,
                };
                if let Some(st) = &mut self.settings {
                    st.busy = false;
                    st.note = Some((note, false));
                }
                if reread_open {
                    self.reread_open();
                }
                self.dirty = true;
            }
            (Tag::AccountRemoved { account, address, purge }, _) => {
                // Its shared mailboxes went with it (always removed from this machine).
                let gone: std::collections::HashSet<AccountId> = std::iter::once(account)
                    .chain(self.accounts.iter().map(|a| a.record.id).filter(|id| self.shared_under(*id, account)))
                    .collect();
                self.ai.retain(|id, _| !gone.contains(id));
                for &id in &gone {
                    self.outbox_tracker.clear_account(id);
                    self.uncertain_sends.clear_account(id);
                    self.sync_states.remove(&id);
                    self.syncing.retain(|(a, _)| *a != id);
                }
                if self.open_sent_for.is_some_and(|id| gone.contains(&id)) {
                    self.open_sent_for = None;
                }
                if self.settings.as_ref().is_some_and(|st| gone.contains(&st.account)) {
                    self.settings = None;
                }
                if self.pending_inline.is_some_and(|t| gone.contains(&t.account)) {
                    self.pending_inline = None;
                }
                if self.compose.as_ref().is_some_and(|c| gone.contains(&c.account)) {
                    self.compose = None;
                }
                if self.account.is_some_and(|id| gone.contains(&id)) {
                    self.ai_panel.reset();
                    self.account = None;
                    self.outbox.clear();
                    self.draft_subjects.clear();
                    self.mailboxes.clear();
                    self.threads.clear();
                    self.close_reader();
                }
                self.toast(crate::settings::removal_done(&address, purge), false);
                self.dirty = true;
            }
            (Tag::QuickSteps(account), Done::Query(QueryResult::QuickSteps { steps }))
                if Some(account) == self.account =>
            {
                // Every reload (each sync) asks again: once the settings window has its copy, that
                // copy is the user's, with edits not saved yet.
                if let Some(st) = &mut self.settings
                    && st.account == account
                    && st.quick_steps.is_none()
                {
                    st.set_quick_steps(&steps);
                }
                self.quick_steps = steps;
            }
            (Tag::SweepTargets(ask), Done::Query(QueryResult::SweepTargets { messages })) => {
                self.sweep_counted(*ask, &messages);
            }
            (Tag::Swept { account, from, to }, Done::Command(CommandResult::Swept { messages, rule, .. })) => {
                self.swept(account, from, to, &messages, rule);
            }
            (Tag::Snoozed(account), Done::Query(QueryResult::Snoozed { items })) if Some(account) == self.account => {
                self.snoozed = items;
            }
            (Tag::Forwarding(account), Done::Query(QueryResult::ForwardingAlerts { alerts }))
                if Some(account) == self.account =>
            {
                self.alerts = alerts;
            }
            (Tag::Settings, Done::Query(QueryResult::AutoReply { reply, available })) => {
                if let Some(st) = &mut self.settings {
                    st.set_auto_reply(reply.as_ref(), available);
                }
            }
            (Tag::LabelNames(account), Done::Query(QueryResult::LabelNames { labels }))
                if Some(account) == self.account =>
            {
                // A renamed label keeps its keyword: follow the new name; a deleted one closes.
                let open = self.label.as_ref().map(|(keyword, _)| labels.iter().find(|(k, _)| k == keyword).cloned());
                self.label_names = labels;
                match open {
                    Some(None) => self.select_label(None),
                    Some(Some(now)) if self.label.as_ref() != Some(&now) => self.select_label(Some(now)),
                    _ => {}
                }
            }
            (Tag::UserTemplates(account), Done::Query(QueryResult::Messages { messages }))
                if Some(account) == self.account =>
            {
                self.user_templates = messages;
            }
            (Tag::ServerHits { account, revision, request }, Done::Query(QueryResult::ServerHits { hits, .. }))
                if Some(account) == self.account
                    && revision == self.search_revision
                    && request == self.server_search_request =>
            {
                let local = self.hits.as_deref().unwrap_or(&[]);
                let deduped = search::dedup_server_hits(local, hits);
                self.server_search = ServerSearchState::Loaded(deduped);
            }
            (Tag::ServerOpened { account, revision }, Done::Command(CommandResult::Message { message }))
                if Some(account) == self.account =>
            {
                self.dirty = true;
                if revision == self.search_revision && !self.submitted_search.is_empty() {
                    self.search_again();
                }
                self.read(account, vec![message]);
            }
            (Tag::Rewritten { draft, request }, Done::Command(CommandResult::Draft { draft: stored })) => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    c.rewrite_done(request, Ok(&stored));
                }
            }
            (Tag::Assisted { draft, request }, done) => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    match done {
                        Done::Command(CommandResult::AiComposed { text, .. }) => c.assist_done(request, Ok(text)),
                        _ => c.assist_done(request, Err(texts::ai::ANSWER_INVALID.to_owned())),
                    }
                }
            }
            (Tag::FolderMade, _) => {
                self.folder_dialog = None;
                self.toast("Đã cập nhật thư mục.", false);
                self.dirty = true;
            }
            (Tag::Scheduled, Done::Command(CommandResult::Outbox { item })) => {
                self.compose = None;
                let at = scheduled_for(&item, UtcTimestamp::from_millis(0)).map(texts::date_time).unwrap_or_default();
                self.toast(crate::send_later::scheduled_toast(&at, item.scheduled_locally), false);
                self.dirty = true;
            }
            (Tag::Correspondents(account), Done::Query(QueryResult::Correspondents { people })) => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.account == account) {
                    c.people.clone_from(&people);
                }
                self.correspondents.insert(account, people);
            }
            (Tag::TemplateLoaded { draft }, Done::Command(CommandResult::Draft { draft: template })) => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    c.busy = false;
                    c.use_template(&template.content);
                    c.touch(Instant::now());
                    self.toast(texts::compose::TEMPLATE_USED, false);
                }
                self.compose_settled();
            }
            (Tag::TemplateSaved, _) => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                }
                self.toast("Đã lưu thư mẫu vào thư mục Mẫu.", false);
                self.dirty = true;
                self.compose_settled();
            }
            (Tag::Reopened { toast }, Done::Command(CommandResult::Draft { draft })) => {
                // Stored by the engine: a window closed meanwhile stays closed.
                let closing = self.compose.as_ref().is_some_and(|c| c.closing);
                let mode = self.compose.as_ref().map(|c| c.mode).unwrap_or_default();
                let inline = self
                    .compose
                    .as_ref()
                    .and_then(|c| c.inline)
                    .filter(|t| t.account == draft.account && self.inline_target_valid(*t));
                self.compose = (!closing).then(|| {
                    let mut c = Compose::from_draft(&draft);
                    c.mode = mode;
                    c.inline = inline;
                    c
                });
                self.load_correspondents();
                self.toast(toast, false);
                self.dirty = true;
            }
            (Tag::Spelling, Done::Query(QueryResult::SpellCheck { subject, body })) => {
                if let Some(c) = &mut self.compose {
                    let checked = c.saving.as_ref().map(|content| (content.subject.clone(), content.text.clone()));
                    c.stored();
                    let (checked_subject, checked_body) =
                        checked.unwrap_or_else(|| (c.subject.clone(), c.body_text()));
                    let shown = c.spelling.set(&checked_body, &body, &c.body_text(), c.text.len());
                    let in_subject: Vec<String> = subject
                        .iter()
                        .filter_map(|d| {
                            let word = checked_subject.get(d.span.start..d.span.end)?;
                            Some(match d.suggestions.first() {
                                Some(best) => format!("«{word}» → {best}"),
                                None => format!("«{word}»"),
                            })
                        })
                        .collect();
                    c.hint = Some(texts::compose::spelling_found(shown, &in_subject));
                }
                self.compose_settled();
            }
            (Tag::Attached { filename, draft }, Done::Command(CommandResult::Attachment { blob })) => {
                match self.compose.as_mut().filter(|c| c.draft == draft) {
                    Some(c) => {
                        c.uploads = c.uploads.saturating_sub(1);
                        let content_type = content_type_for(&filename).to_owned();
                        c.attachments.push(vietmail_engine::DraftAttachment { filename, content_type, blob });
                        c.touch(Instant::now());
                    }
                    None => self.toast(texts::compose::attachment_dropped(&filename), true),
                }
                self.compose_settled();
            }
            (Tag::Salutation, Done::Query(QueryResult::Salutation { missing })) => {
                if let Some(c) = &mut self.compose {
                    c.stored();
                    c.hint = Some(if missing.is_empty() {
                        "Lời chào, giới thiệu và lời kết đã đầy đủ.".into()
                    } else {
                        format!(
                            "Thư còn thiếu: {}.",
                            missing.iter().map(|p| texts_salutation(*p)).collect::<Vec<_>>().join(", ")
                        )
                    });
                }
                self.compose_settled();
            }
            (Tag::AccountAdded, Done::Account(record)) => {
                self.account_form = None;
                self.oauth_job = None;
                self.toast(format!("Đã thêm {}.", record.address.addr), false);
                self.open_synced(&record);
            }
            (Tag::GoogleSignIn { attempt }, Done::Account(record)) => self.signed_in(attempt, &record),
            (Tag::FirstSync(account), Done::Command(CommandResult::Synced { report })) => {
                self.syncing.retain(|(a, _)| *a != account);
                self.sync_states.entry(account).or_default().on_sync_completed(
                    self.clock.now_utc(),
                    report.ops_pending,
                    None,
                );
                if let Some(view) = self.accounts.iter_mut().find(|a| a.record.id == account && a.status == AccountStatus::AuthRequired) {
                    view.status = AccountStatus::Active;
                }
                self.dirty = true;
            }
            (Tag::ManualSync { account, request }, Done::Command(CommandResult::Synced { report })) => {
                if let Some(state) = self.sync_states.get_mut(&account) {
                    state.on_sync_completed(self.clock.now_utc(), report.ops_pending, Some(request));
                }
                if let Some(view) = self.accounts.iter_mut().find(|a| a.record.id == account && a.status == AccountStatus::AuthRequired) {
                    view.status = AccountStatus::Active;
                }
                self.dirty = true;
            }
            (Tag::AccountResumed(account), _) => {
                if let Some(state) = self.sync_states.get_mut(&account) {
                    state.on_resumed();
                }
                if let Some(view) = self.accounts.iter_mut().find(|a| a.record.id == account && a.status == AccountStatus::AuthRequired) {
                    view.status = AccountStatus::Active;
                }
                if let Some(st) = &mut self.settings {
                    st.busy = false;
                    st.note = Some(("Đã tiếp tục đồng bộ.".to_owned(), false));
                }
                self.dirty = true;
            }
            (Tag::Older(account, mailbox), Done::Command(CommandResult::OlderLoaded { loaded, more_on_server })) => {
                if self.paging.key == Some((account, mailbox)) {
                    self.paging.in_flight = false;
                    self.paging.exhausted = !more_on_server;
                    self.paging.armed = loaded > 0;
                    self.paging.transient_failures = 0;
                    self.paging.retry_after = None;
                    if loaded > 0 {
                        self.paging.local_limit = self.paging.local_limit.saturating_add(loaded);
                    }
                    if Some(account) == self.account && Some(mailbox) == self.mailbox && self.label.is_none() {
                        self.load_list();
                    }
                }
            }
            (Tag::Print, Done::Command(CommandResult::Print { document, html })) => {
                self.save_print(&document.subject, &html)
            }
            (Tag::Changed { toast, reread }, _) => {
                self.toast(toast, false);
                if let (Some(id), Some(account)) = (reread, self.account) {
                    self.views.remove(&id);
                    self.command(Tag::Read(id), Command::ReadMessage { account, message: id });
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    fn on_error(&mut self, tag: Tag, e: &ErrorCode) {
        self.server_search_settled(&tag);
        if matches!(tag, Tag::OpenDraft { .. }) {
            self.opening_draft = false;
            self.pending_inline = None;
        }
        match tag {
            Tag::AiSettings { account, revision } => self.ai_settings_arrived(account, revision, Err(e.clone())),
            Tag::AiLink { account, attempt } => self.ai_linked(account, attempt, Some(e)),
            Tag::AiSaved { account, .. } => {
                self.ai_saving = None;
                self.ai.remove(&account);
                match self.settings.as_mut().filter(|s| s.account == account) {
                    Some(st) => {
                        st.busy = false;
                        st.note = Some((texts::error(e), true));
                    }
                    None => self.toast(texts::error(e), true),
                }
                self.request_ai_settings(account);
            }
            Tag::AiRun { request } => self.ai_answered(request, Err(e)),
            Tag::OpenVietCalendar { .. } => self.toast(texts::vietcalendar_failed(e), true),
            Tag::ReadAloud => self.read_aloud_error(e),
            Tag::DictationPaused(draft) | Tag::DictationPoll(draft) => {
                if self.speech.dictation.as_ref().is_some_and(|s| s.draft == draft) {
                    self.stop_dictation();
                }
                self.toast(texts::error(e), true);
            }
            Tag::DictationStarted(draft) | Tag::DictationStopped(draft) => {
                self.dictation_error(draft, e);
            }
            Tag::Read(id) => {
                self.views.insert(id, Err(texts::error(e)));
            }
            Tag::Sent { draft, .. } => {
                self.toasts.retain(|t| t.sending != Some(draft));
                if let Some(mut c) = self.sending_drafts.remove(&draft) {
                    c.failed();
                    if matches!(e, ErrorCode::PossibleMissingAttachment { .. }) {
                        c.reminder = Some(texts::error(e));
                        if self.compose.is_none() {
                            self.compose = Some(c);
                        }
                        return;
                    }
                    if self.compose.is_none() {
                        self.compose = Some(c);
                    }
                }
                self.error_toast(texts::send_error(e), e);
            }
            Tag::Undone { .. } => {
                let text = match e {
                    ErrorCode::InvalidTransition { .. } | ErrorCode::NotFound { .. } => {
                        outbox::TOAST_UNDO_TOO_LATE.to_owned()
                    }
                    other => texts::error(other),
                };
                self.error_toast(text, e);
            }
            Tag::ResolveReview { account, item, .. } => {
                self.uncertain_sends.resolve_failed(account, item);
                self.error_toast(texts::error(e), e);
            }
            Tag::SettingsSaved { .. } | Tag::Settings | Tag::AccountRemoved { .. } | Tag::AccountResumed(_) => {
                if let Some(st) = &mut self.settings {
                    st.busy = false;
                    st.note = Some((texts::error(e), true));
                } else {
                    self.toast(texts::error(e), true);
                }
            }
            Tag::AccountAdded => {
                self.oauth_job = None;
                if let Some(f) = &mut self.account_form {
                    let text = match (f.method(), e) {
                        (AuthMethod::Password, ErrorCode::AuthRequired { .. }) if f.gmail_password() => {
                            "Google từ chối đăng nhập. Kiểm tra địa chỉ Gmail và dùng mật khẩu ứng dụng mới do Google tạo.".to_owned()
                        }
                        (AuthMethod::Password, ErrorCode::AuthRequired { .. } | ErrorCode::SmtpAuthDisabledByTenant)
                            if f.outlook() =>
                        {
                            crate::account_form::OUTLOOK_PASSWORD_NOTE.to_owned()
                        }
                        (AuthMethod::Password, ErrorCode::NetworkUnavailable) if f.gmail_password() => {
                            "Không kết nối được với Gmail. Kiểm tra kết nối mạng rồi thử lại.".to_owned()
                        }
                        (AuthMethod::OAuth, ErrorCode::AuthRequired { .. }) => {
                            "Nhà cung cấp từ chối mã đăng nhập: kiểm tra Client ID / Client secret rồi thử lại."
                                .to_owned()
                        }
                        _ => texts::error(e),
                    };
                    f.stop_waiting(Some(text));
                } else {
                    // The dialog was closed while the sign-in was finishing.
                    self.toast(texts::error(e), true);
                }
            }
            Tag::GoogleSignIn { attempt } => self.sign_in_failed(attempt, e),
            // The engine reported it (`SyncFailed`), except a first transient failure, which the
            // event leaves quiet for background passes: the user is waiting on this one.
            Tag::FirstSync(account) => {
                self.syncing.retain(|(a, _)| *a != account);
                if self.sync_states.entry(account).or_default().on_first_sync_error(e) {
                    let prefix = self.sync_toast_prefix(account);
                    self.error_toast(format!("{prefix}{}", texts::error(e)), e);
                }
                self.dirty = true;
            }
            Tag::ManualSync { account, request } => {
                if let Some(state) = self.sync_states.get_mut(&account) {
                    state.on_manual_sync_error(request, e);
                }
                self.dirty = true;
            }
            Tag::Older(account, mailbox) => {
                if self.paging.key == Some((account, mailbox)) {
                    self.paging.in_flight = false;
                    match e {
                        ErrorCode::InvalidInput { .. } => {
                            self.paging.exhausted = true;
                            self.paging.armed = false;
                        }
                        other if outbox::is_transient(other) => {
                            self.paging.armed = true;
                            self.paging.transient_failures = self.paging.transient_failures.saturating_add(1);
                            self.paging.retry_after = Some(Instant::now() + OLDER_RETRY_COOLDOWN);
                            if self.paging.transient_failures >= 2 {
                                self.error_toast(format!("Không tải được thư cũ hơn: {}", texts::error(other)), other);
                            }
                        }
                        other => {
                            self.paging.armed = false;
                            self.error_toast(format!("Không tải được thư cũ hơn: {}", texts::error(other)), other);
                        }
                    }
                }
            }
            Tag::DemoSeeded => self.toast(format!("Không tạo được hộp thư mẫu: {}", texts::error(e)), true),
            Tag::Autosaved { draft } => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    // Once the draft moved to the outbox, a late autosave fails with
                    // InvalidTransition: ignore it silently.
                    c.autosave_failed(matches!(e, ErrorCode::InvalidTransition { .. }));
                }
                self.compose_settled();
            }
            Tag::Discarded { message, silent } => {
                self.pending_discards = self.pending_discards.saturating_sub(1);
                if let Some(id) = message {
                    self.hidden_drafts.remove(&id);
                }
                if !silent && !matches!(e, ErrorCode::NotFound { .. }) {
                    self.error_toast(texts::error(e), e);
                }
                self.dirty = true;
            }
            Tag::Saved
            | Tag::Salutation
            | Tag::Spelling
            | Tag::Scheduled
            | Tag::TemplateSaved
            | Tag::TemplateLoaded { .. }
            | Tag::Reopened { .. }
            | Tag::OpenDraft { .. } => {
                let stale_inline = self
                    .compose
                    .as_ref()
                    .and_then(|c| c.inline)
                    .is_some_and(|t| !self.inline_target_valid(t));
                if let Some(c) = &mut self.compose {
                    c.failed();
                    if stale_inline {
                        // Save failed after navigating away: surface in floating compose so edits
                        // are never silently hidden or lost.
                        c.expand();
                    }
                }
                self.toast(texts::error(e), true);
            }
            Tag::Attached { filename, draft } => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    c.uploads = c.uploads.saturating_sub(1);
                }
                self.toast(format!("Không đính kèm được {filename}: {}", texts::error(e)), true);
                self.compose_settled();
            }
            Tag::ServerHits { account, revision, request } => {
                if Some(account) == self.account
                    && revision == self.search_revision
                    && request == self.server_search_request
                {
                    self.server_search = match e {
                        ErrorCode::NetworkUnavailable | ErrorCode::CapabilityMissing { .. } => {
                            ServerSearchState::Offline {
                                reason: Some(
                                    "Mất mạng: chỉ có kết quả trên máy, chưa tìm trên máy chủ."
                                        .to_owned(),
                                ),
                            }
                        }
                        ErrorCode::AuthRequired { .. } => ServerSearchState::Failed(
                            "Phiên đăng nhập đã hết hạn — chưa tìm được trên máy chủ.".to_owned(),
                        ),
                        other => ServerSearchState::Failed(format!("Chưa tìm được trên máy chủ: {}", texts::error(other))),
                    };
                }
            }
            Tag::Rewritten { draft, request } => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    c.rewrite_done(request, Err(texts::error(e)));
                }
            }
            Tag::Assisted { draft, request } => {
                if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
                    c.assist_done(request, Err(texts::error(e)));
                }
            }
            Tag::ServerOpened { account, .. } => {
                if Some(account) == self.account {
                    self.error_toast(format!("Không tải được thư từ máy chủ: {}", texts::error(e)), e);
                }
            }
            _ => self.error_toast(texts::error(e), e),
        }
    }

    // ---- user requests -----------------------------------------------------------------

    fn new_draft(&mut self, kind: DraftKind) {
        if let Some(account) = self.account {
            self.open_draft(true, move |host| async move {
                host.engine().execute(Command::CreateDraft { account, kind }).await.map(Done::Command)
            });
        }
    }

    /// Opens an inline reply under `message` (reusing the existing inline draft if already open
    /// for the exact same `(account, message, all)` target).
    fn open_inline_reply(&mut self, account: AccountId, message: MessageId, all: bool) {
        let target = InlineTarget { account, message, all };
        if !self.inline_target_valid(target) {
            return;
        }
        if self.compose.as_ref().is_some_and(|c| !c.closing && c.inline == Some(target)) {
            return;
        }
        self.open_draft_as(true, Some(target), move |host| async move {
            host.engine()
                .execute(Command::CreateDraft { account, kind: DraftKind::Reply { message, all } })
                .await
                .map(Done::Command)
        });
    }

    /// Opens another draft in the floating compose window (its answer comes as [`Tag::OpenDraft`]).
    fn open_draft<F, Fut>(&mut self, fresh: bool, open: F)
    where
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Done, ErrorCode>> + Send + 'static,
    {
        self.open_draft_as(fresh, None, open);
    }

    /// Opens another draft (floating when `inline` is `None`, or inline under `inline`'s message).
    /// The open draft gives way only after its edits are stored: they are saved in the same job,
    /// before `open` runs, and the window stays read-only until the answer. While the open draft
    /// is still saving, autosaving, sending or uploading a file, nothing else opens.
    fn open_draft_as<F, Fut>(&mut self, fresh: bool, inline: Option<InlineTarget>, open: F)
    where
        F: FnOnce(Arc<Host>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<Done, ErrorCode>> + Send + 'static,
    {
        if self.opening_draft {
            self.toast(texts::compose::WAIT, true);
            return;
        }
        let mut discard_after = None;
        let save = match &mut self.compose {
            Some(c) if c.pending() => {
                self.toast(texts::compose::WAIT, true);
                return;
            }
            Some(c) => {
                c.busy = true;
                match close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()) {
                    CloseAction::Discard => {
                        discard_after = Some((c.account, c.draft));
                        None
                    }
                    CloseAction::SaveAndClose => {
                        let content = c.content();
                        c.saving = Some(content.clone());
                        Some((c.account, c.draft, content))
                    }
                    CloseAction::Close if c.needs_sync_kick => {
                        let content = c.content();
                        c.saving = Some(content.clone());
                        Some((c.account, c.draft, content))
                    }
                    CloseAction::Close => None,
                }
            }
            None => None,
        };
        self.opening_draft = true;
        self.pending_inline = inline;
        self.bridge.run(Tag::OpenDraft { fresh, inline }, move |host| async move {
            if let Some((account, draft, content)) = save {
                host.engine().execute(Command::UpdateDraft { account, draft, content }).await?;
            }
            let opened = open(Arc::clone(&host)).await?;
            if let Some((account, draft)) = discard_after
                && matches!(
                    &opened,
                    Done::Command(CommandResult::Draft { .. }) | Done::Query(QueryResult::Draft { draft: Some(_) })
                )
            {
                let _ = host.engine().execute(Command::DiscardDraft { account, draft }).await;
            }
            Ok(opened)
        });
    }

    /// A draft the engine gave back (new, inline reply, undone or reopened).
    fn show_draft_as(&mut self, draft: &vietmail_engine::Draft, fresh: bool, mut inline: Option<InlineTarget>) {
        if draft.outbox.is_some() {
            // Waiting to go out: editing it here would not change what is sent.
            if let Some(c) = &mut self.compose {
                c.failed();
            }
            self.toast(texts::compose::IN_OUTBOX, true);
            return;
        }
        if let Some(target) = inline
            && !self.inline_target_valid(target)
        {
            if fresh {
                // Account or message selection changed while CreateDraft ran: discard the
                // untouched reply silently so no stale recipient or orphan draft remains.
                self.send_discard(
                    draft.message,
                    Command::DiscardDraft { account: draft.account, draft: draft.id },
                    true,
                );
                return;
            }
            inline = None;
        }
        let mut c = Compose::from_draft_as(draft, fresh);
        c.inline = inline;
        self.compose = Some(c);
        self.load_correspondents();
    }

    /// Gives the open compose window the suggestions known for its account and asks the engine
    /// for a fresh list.
    fn load_correspondents(&mut self) {
        let Some(c) = &mut self.compose else { return };
        let account = c.account;
        if let Some(people) = self.correspondents.get(&account) {
            c.people.clone_from(people);
        }
        self.query(Tag::Correspondents(account), Query::Correspondents { account });
    }

    /// Opens the saved draft whose copy in Thư nháp is `message` (also after a restart: the
    /// draft is stored with the account, not kept by the window).
    fn edit_saved_draft(&mut self, message: MessageId) {
        let Some(account) = self.account else { return };
        self.open_draft(false, move |host| async move {
            let QueryResult::Drafts { drafts } = host.engine().query(Query::Drafts { account }).await? else {
                return Ok(Done::Query(QueryResult::Draft { draft: None }));
            };
            let draft = drafts.into_iter().find(|d| d.message == Some(message));
            Ok(Done::Query(QueryResult::Draft { draft }))
        });
    }

    /// Fires a quiet local-only `Command::AutosaveDraft` when the debounce/max-wait timer is due,
    /// or schedules a repaint for when it will be.
    fn tick_autosave(&mut self, ctx: &egui::Context, now: Instant) {
        let Some(c) = &mut self.compose else { return };
        if c.closing || c.busy || c.queued_intent.is_some() {
            return;
        }
        if !c.has_unsaved_changes() {
            c.clear_dirty_timers();
            return;
        }
        if c.autosave_due(now) {
            let (account, draft, content) = (c.account, c.draft, c.content());
            c.start_autosave(content.clone());
            self.command(Tag::Autosaved { draft }, Command::AutosaveDraft { account, draft, content });
        } else if let Some(wait) = c.autosave_wait(now) {
            ctx.request_repaint_after(wait);
        }
    }

    /// Dispatches `Command::DiscardDraft` and tracks it so `desktop_close` waits before exiting.
    fn send_discard(&mut self, message: Option<MessageId>, cmd: Command, silent: bool) {
        if let Some(id) = message {
            self.hidden_drafts.insert(id);
            self.selected_rows.remove(&RowKey::Message(id));
            self.remove_from_reader(id);
        }
        self.pending_discards = self.pending_discards.saturating_add(1);
        self.command(Tag::Discarded { message, silent }, cmd);
    }

    /// Closes the compose window immediately without asking, hides its row, and starts the
    /// 5-second undo window; `Command::DiscardDraft` is sent only on expiry or app exit.
    fn discard_compose(&mut self) {
        let Some(c) = self.compose.take() else { return };
        let content = Box::new(c.content());
        if let Some(id) = c.message {
            self.hidden_drafts.insert(id);
            self.selected_rows.remove(&RowKey::Message(id));
            self.remove_from_reader(id);
        }
        self.toasts.push(Toast {
            text: texts::compose::DISCARDED.to_owned(),
            error: false,
            until: Instant::now() + Duration::from_secs(u64::from(outbox::undo_send_seconds())),
            undo: Some(UndoAction::DiscardDraft { account: c.account, draft: c.draft, message: c.message, content }),
            sending: None,
            detail: None,
            show_detail: false,
        });
    }

    /// Restores a draft whose discard toast is still active.
    fn undo_discard_draft(&mut self, action: &UndoAction) {
        let UndoAction::DiscardDraft { account, draft, message, content } = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        if let Some(id) = *message {
            self.hidden_drafts.remove(&id);
        }
        let account = *account;
        let draft = *draft;
        let content = (**content).clone();
        self.open_draft(false, move |host| async move {
            let engine = host.engine();
            engine.execute(Command::UpdateDraft { account, draft, content }).await?;
            engine.query(Query::Draft { account, draft }).await.map(Done::Query)
        });
    }

    /// Runs expiry side effects for any toast whose deadline has passed.
    fn expire_toasts(&mut self, now: Instant) {
        for action in drain_expired_toasts(&mut self.toasts, now) {
            self.expire_undo(action);
        }
    }

    fn expire_undo(&mut self, action: UndoAction) {
        let message = match &action {
            UndoAction::DiscardDraft { message, .. } => *message,
            _ => None,
        };
        if let Some(cmd) = action.expire() {
            self.send_discard(message, cmd, false);
        }
    }

    /// Flushes every pending delayed `DiscardDraft` toast immediately (used before app exit).
    fn flush_pending_discards(&mut self) -> bool {
        let mut flushed = Vec::new();
        let mut kept = Vec::with_capacity(self.toasts.len());
        for toast in std::mem::take(&mut self.toasts) {
            if matches!(toast.undo, Some(UndoAction::DiscardDraft { .. })) {
                if let Some(action) = toast.undo {
                    flushed.push(action);
                }
            } else {
                kept.push(toast);
            }
        }
        self.toasts = kept;
        let any = !flushed.is_empty();
        for action in flushed {
            self.expire_undo(action);
        }
        any
    }

    /// The user closed the compose window: pending work settles first; a fresh untouched draft is
    /// discarded silently; unsaved edits (or unpushed autosaves) are saved with sync kick before
    /// closing; otherwise it closes immediately. A failed save keeps it open.
    fn close_compose(&mut self) {
        let Some(c) = &mut self.compose else { return };
        if c.pending() {
            c.closing = true;
            c.queued_intent = None;
            return;
        }
        match close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()) {
            CloseAction::Discard => {
                let (account, draft, message) = (c.account, c.draft, c.message);
                self.compose = None;
                self.send_discard(message, Command::DiscardDraft { account, draft }, true);
            }
            CloseAction::SaveAndClose => {
                c.closing = true;
                self.on_compose_intent(ComposeIntent::Save);
            }
            CloseAction::Close if c.needs_sync_kick => {
                c.closing = true;
                self.on_compose_intent(ComposeIntent::Save);
            }
            CloseAction::Close => {
                self.compose = None;
            }
        }
    }

    /// Keep the desktop alive while the editor stores or discards changes, pending delayed
    /// discards flush, or an immediate-close send commits to the outbox. A failed save clears
    /// `closing`, leaving the error and input on screen.
    fn desktop_close(&mut self, requested: bool) -> Option<egui::ViewportCommand> {
        let compose_work = self.compose.as_ref().is_some_and(|c| {
            c.pending()
                || c.needs_sync_kick
                || close_action(c.fresh, c.is_untouched(), c.has_unsaved_changes()) != CloseAction::Close
        });
        if requested {
            let flushed_discards = self.flush_pending_discards();
            if compose_work || flushed_discards || self.pending_discards > 0 || !self.sending_drafts.is_empty() {
                if self.compose.is_some() {
                    self.close_compose();
                }
                self.quit_after_save = true;
                return Some(egui::ViewportCommand::CancelClose);
            }
        }
        if self.quit_after_save
            && !self.compose.as_ref().is_some_and(|c| c.closing)
            && self.sending_drafts.is_empty()
            && self.pending_discards == 0
        {
            self.quit_after_save = false;
            if self.compose.is_none() {
                return Some(egui::ViewportCommand::Close);
            }
        }
        None
    }

    /// Pending compose work ended: close if requested, else run any intent queued during autosave.
    fn compose_settled(&mut self) {
        let Some(c) = &mut self.compose else { return };
        if c.pending() {
            return;
        }
        if c.closing {
            self.close_compose();
        } else if let Some(intent) = c.queued_intent.take() {
            self.on_compose_intent(intent);
        }
    }

    fn on_read_intent(&mut self, message: MessageId, intent: ReadIntent) {
        let Some(account) = self.account else { return };
        let summary = self.records.get(&message).map(MessageSummary::of);
        let keyword = |k: &str| Keyword::new(k);
        match intent {
            ReadIntent::Ai { action } => self.ask_ai(account, message, action),
            ReadIntent::Reply { all } => self.open_inline_reply(account, message, all),
            ReadIntent::Forward => self.new_draft(DraftKind::Forward { message, as_attachment: false }),
            ReadIntent::TogglePin => {
                let pinned = !summary.is_some_and(|s| s.pinned);
                self.changed(
                    if pinned { "Đã ghim thư." } else { "Đã bỏ ghim." },
                    None,
                    Command::SetPinned { account, message, pinned },
                );
            }
            ReadIntent::ToggleFlag => {
                if let Ok(k) = keyword(Keyword::FLAGGED) {
                    let set = !summary.is_some_and(|s| s.flagged);
                    self.changed(
                        if set { "Đã gắn cờ." } else { "Đã bỏ cờ." },
                        None,
                        Command::SetKeyword { account, message, keyword: k, set },
                    );
                }
            }
            ReadIntent::MarkUnread => {
                if let Ok(k) = keyword(Keyword::SEEN) {
                    self.close_reader();
                    self.changed(
                        "Đã đánh dấu chưa đọc.",
                        None,
                        Command::SetKeyword { account, message, keyword: k, set: false },
                    );
                }
            }
            // The bar acts on the whole open conversation, like Gmail and Outlook.
            ReadIntent::Archive => {
                let ids = self.conversation_of(message);
                let whole = self.open.contains(&message);
                self.archive_messages(account, ids);
                if whole {
                    self.close_reader();
                }
            }
            ReadIntent::Delete => {
                let ids = self.conversation_of(message);
                self.delete_messages(account, ids);
            }
            ReadIntent::ReportSpam => self.report_message(account, message, ReportKind::Spam),
            ReadIntent::NotJunk => {
                self.remove_from_reader(message);
                self.changed("Đã chuyển vào Hộp thư đến.", None, Command::MarkNotJunk { account, message });
            }
            ReadIntent::ReportPhishing => self.report_message(account, message, ReportKind::Phishing),
            ReadIntent::Print => self.command(Tag::Print, Command::ExportPrint { account, message }),
            ReadIntent::ImmersiveReader => {
                self.query(Tag::ImmersiveReader(account, message), Query::ImmersiveReader { account, message })
            }
            ReadIntent::Unsubscribe => {
                self.changed("Đã gửi yêu cầu hủy đăng ký.", None, Command::Unsubscribe { account, message })
            }
            ReadIntent::OpenLink { href, names } => {
                let view = self.views.get(&message).and_then(|v| v.as_ref().ok());
                let in_junk = summary.as_ref().is_some_and(|s| s.junk) || self.in_junk(message);
                match reading::link_risk(&href, names, view, in_junk) {
                    Some(risk) => self.pending_link = Some((href, risk)),
                    None => {
                        if let Err(e) = open_url(&href) {
                            self.toast(texts::error(&e), true);
                        }
                    }
                }
            }
            ReadIntent::Rsvp { response } => {
                self.command(Tag::Answered(message), Command::RespondToInvitation { account, message, response });
            }
            ReadIntent::OpenVietCalendar => {
                if let Some(event) = self
                    .views
                    .get(&message)
                    .and_then(|view| view.as_ref().ok())
                    .and_then(|view| view.invitation.as_ref())
                    .map(|invitation| invitation.event.clone())
                {
                    let gmail = self.accounts.iter().any(|a| {
                        a.record.id == account && a.record.provider == vietmail_core_types::ProviderKind::Gmail
                    });
                    self.bridge.run(Tag::OpenVietCalendar { gmail }, move |host| async move {
                        Ok(Done::VietCalendar { to_import: host.open_in_vietcalendar(account, &event)? })
                    });
                }
            }
            ReadIntent::RemoveCancelled => {
                self.changed(
                    "Đã xóa cuộc họp khỏi VietCalendar.",
                    None,
                    Command::RemoveCancelledEvent { account, message },
                );
            }
            ReadIntent::SaveFile { index } => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Chọn thư mục lưu tệp").pick_folder() {
                    self.changed(
                        "Đã lưu (kèm Mark-of-the-Web):",
                        None,
                        Command::SaveAttachment { account, message, index, dir },
                    );
                }
            }
            ReadIntent::OpenFile { index } => {
                self.changed("Đã mở bằng", None, Command::OpenAttachment { account, message, index });
            }
            ReadIntent::PrintDevice => {
                self.changed(texts::PRINT_HANDED_OVER, None, Command::PrintMessage { account, message })
            }
            ReadIntent::MoveTo { mailbox } => {
                let from = self
                    .mailbox
                    .or_else(|| self.records.get(&message).and_then(|r| r.mailboxes.iter().next().copied()));
                if let Some(from) = from {
                    self.remove_from_reader(message);
                    self.changed("Đã chuyển thư.", None, Command::MoveMessage { account, message, from, to: mailbox });
                }
            }
            ReadIntent::AddLabel { label } => {
                self.changed(
                    &format!("Đã gắn nhãn {label}."),
                    Some(message),
                    Command::AddLabel { account, message, label },
                );
            }
            ReadIntent::RemoveLabel { label } => {
                self.changed(
                    &format!("Đã bỏ nhãn {label}."),
                    Some(message),
                    Command::RemoveLabel { account, message, label },
                );
            }
            ReadIntent::Workflow { status, assign_me } => {
                let assignee = if assign_me { self.my_address() } else { None };
                self.changed(
                    "Đã cập nhật trạng thái xử lý.",
                    Some(message),
                    Command::SetWorkflow { account, message, status, assignee },
                );
            }
            ReadIntent::Sweep { mode } => self.ask_sweep(account, message, mode),
            ReadIntent::FocusSender { focus } => {
                if let Some(sender) = self.records.get(&message).and_then(|r| r.from.first().cloned()) {
                    let toast = match focus {
                        vietmail_model::Focus::Focused => "Thư của người gửi này sẽ vào Ưu tiên.",
                        vietmail_model::Focus::Other => "Thư của người gửi này sẽ vào Khác.",
                    };
                    self.changed(toast, None, Command::SetFocusOverride { account, sender, focus: Some(focus) });
                }
            }
            ReadIntent::ExportInvoices => {
                let picked = rfd::FileDialog::new()
                    .set_title("Lưu bảng kê hóa đơn")
                    .set_file_name("bang-ke-hoa-don.csv")
                    .add_filter("CSV", &["csv"])
                    .save_file();
                if let Some(path) = picked {
                    self.query(
                        Tag::InvoiceReport { path },
                        Query::EInvoiceReport {
                            account,
                            messages: vec![message],
                            format: vietmail_engine::ReportFormat::Csv,
                        },
                    );
                }
            }
            ReadIntent::QuickStep { name } => {
                if let Some(mailbox) = self.mailbox {
                    let toast = format!("Đã chạy \"{name}\".");
                    self.changed(&toast, Some(message), Command::RunQuickStep { account, name, message, mailbox });
                }
            }
            ReadIntent::ReadReceipt { send } => {
                if send {
                    self.changed(
                        "Đã gửi xác nhận đã đọc.",
                        Some(message),
                        Command::SendReadReceipt { account, message },
                    );
                } else {
                    self.changed("", Some(message), Command::DeclineReadReceipt { account, message });
                }
            }
            ReadIntent::Snooze { choice } => self.snooze_messages(account, vec![message], choice),
            ReadIntent::SenderImages { allow } => {
                if let Some(sender) = self.records.get(&message).and_then(|r| r.from.first()).map(|f| f.addr.clone()) {
                    let vouched = self
                        .views
                        .get(&message)
                        .and_then(|v| v.as_ref().ok())
                        .is_some_and(|v| v.remote_images.sender_vouched);
                    let toast = match (allow, vouched) {
                        (false, _) => "Sẽ không bao giờ hiện ảnh từ người gửi này.",
                        (true, true) => "Sẽ luôn hiện ảnh từ người gửi này.",
                        (true, false) => {
                            "Đã ghi nhớ. Ảnh chỉ tự hiện khi máy chủ thư xác thực được người gửi này (DKIM/DMARC)."
                        }
                    };
                    self.command(
                        Tag::SenderImagesSaved { toast: toast.to_owned() },
                        Command::AllowRemoteImages { account, sender, allow },
                    );
                }
            }
        }
    }

    fn on_compose_intent(&mut self, intent: ComposeIntent) {
        if intent == ComposeIntent::Expand {
            if let Some(c) = &mut self.compose {
                c.expand();
            }
            return;
        }
        let Some(c) = &mut self.compose else { return };
        if c.closing && intent != ComposeIntent::Save {
            return;
        }
        // One job at a time: a second click (or the reminder's "Vẫn gửi") while a save or send
        // runs would store or send twice; a file still uploading would be missing from it.
        // Discard closes immediately unless a blocking job is already running.
        let blocked = match intent {
            ComposeIntent::PauseDictation | ComposeIntent::StopDictation => false,
            ComposeIntent::AttachFiles { .. } | ComposeIntent::Discard => c.busy || c.queued_intent.is_some(),
            _ => c.busy || c.uploads > 0 || c.queued_intent.is_some(),
        };
        if blocked {
            return;
        }
        // Avoid racing with an in-flight background autosave: queue save-requiring intents until
        // `Tag::Autosaved` returns so the engine always receives the latest edits.
        if c.autosaving
            && matches!(
                intent,
                ComposeIntent::Save
                    | ComposeIntent::Send { .. }
                    | ComposeIntent::SendAt { .. }
                    | ComposeIntent::SpellCheck
                    | ComposeIntent::CheckSalutation
                    | ComposeIntent::ConvertToLinks
                    | ComposeIntent::ChangeFrom { .. }
                    | ComposeIntent::SaveTemplate
            )
        {
            c.queued_intent = Some(intent);
            return;
        }
        let (account, draft, content) = (c.account, c.draft, c.content());
        if matches!(
            intent,
            ComposeIntent::Save
                | ComposeIntent::Send { .. }
                | ComposeIntent::SendAt { .. }
                | ComposeIntent::SpellCheck
                | ComposeIntent::CheckSalutation
                | ComposeIntent::ConvertToLinks
                | ComposeIntent::ChangeFrom { .. }
        ) {
            c.saving = Some(content.clone());
        }
        match intent {
            ComposeIntent::StartDictation => self.start_dictation(),
            ComposeIntent::PauseDictation => self.pause_dictation(),
            ComposeIntent::StopDictation => self.stop_dictation(),
            ComposeIntent::Save => {
                c.busy = true;
                self.command(Tag::Saved, Command::UpdateDraft { account, draft, content });
            }
            ComposeIntent::Send { acknowledge } => {
                if content.to.is_empty() && content.cc.is_empty() && content.bcc.is_empty() {
                    c.saving = None;
                    c.hint = Some(texts::error(&ErrorCode::InvalidInput {
                        field: vietmail_core_types::InputField::Draft,
                    }));
                    return;
                }
                let attached = !content.attachments.is_empty() || !content.cloud_links.is_empty() || c.forwarded;
                if !attached
                    && !acknowledge
                    && let Some(matched_phrase) = vietmail_model::attachment_mention(&content.subject, &content.text)
                {
                    c.saving = None;
                    c.reminder = Some(texts::error(&ErrorCode::PossibleMissingAttachment { matched_phrase }));
                    return;
                }
                c.busy = true;
                c.reminder = None;
                // Gmail-style: close the compose window right away and show "Đang gửi…".
                if let Some(sent) = self.compose.take() {
                    self.sending_drafts.insert(draft, sent);
                }
                self.toasts.push(Toast {
                    text: outbox::TOAST_SENDING.to_owned(),
                    error: false,
                    until: Instant::now() + Duration::from_secs(30),
                    undo: None,
                    sending: Some(draft),
                    detail: None,
                    show_detail: false,
                });
                self.bridge.run(Tag::Sent { account, draft }, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    let schedule = SendSchedule::UndoWindow { seconds: outbox::undo_send_seconds() };
                    engine
                        .execute(Command::Send { account, draft, schedule, acknowledge_no_attachment: acknowledge })
                        .await
                        .map(Done::Command)
                });
            }
            ComposeIntent::SendAt { at } => {
                c.busy = true;
                self.bridge.run(Tag::Scheduled, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    let schedule = SendSchedule::At { send_at: at };
                    engine
                        .execute(Command::Send { account, draft, schedule, acknowledge_no_attachment: true })
                        .await
                        .map(Done::Command)
                });
            }
            ComposeIntent::SpellCheck => {
                c.busy = true;
                self.bridge.run(Tag::Spelling, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.query(Query::SpellCheck { account, draft }).await.map(Done::Query)
                });
            }
            ComposeIntent::SaveTemplate => {
                c.busy = true;
                self.command(Tag::TemplateSaved, Command::SaveTemplate { account, content });
            }
            ComposeIntent::ConvertToLinks => {
                c.busy = true;
                let tag = Tag::Reopened { toast: "Đã thay tệp lớn bằng liên kết tải về.".into() };
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.execute(Command::ConvertAttachmentsToLinks { account, draft }).await.map(Done::Command)
                });
            }
            ComposeIntent::ChangeFrom { to } => {
                c.busy = true;
                let tag = Tag::Reopened { toast: "Đã đổi tài khoản gửi.".into() };
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.execute(Command::ChangeDraftFrom { account, draft, to_account: to }).await.map(Done::Command)
                });
            }
            ComposeIntent::Discard => self.discard_compose(),
            ComposeIntent::AttachFiles { images } => {
                let mut dialog =
                    rfd::FileDialog::new().set_title(if images { "Chọn ảnh" } else { "Chọn tệp đính kèm" });
                if images {
                    dialog = dialog.add_filter("Ảnh", &["png", "jpg", "jpeg", "gif", "webp"]);
                }
                for path in dialog.pick_files().unwrap_or_default() {
                    let filename = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    match std::fs::read(&path) {
                        Ok(data) => self.attach(account, draft, filename, data),
                        Err(e) => self.toast(format!("Không đọc được {filename}: {e}"), true),
                    }
                }
            }
            ComposeIntent::UseTemplate { kind } => {
                // The engine copies the template into a throw-away draft (files and all); the
                // window takes its subject, text and files and the copy is discarded.
                c.busy = true;
                self.bridge.run(Tag::TemplateLoaded { draft }, move |host| async move {
                    let engine = host.engine();
                    let made = engine.execute(Command::CreateDraft { account, kind }).await?;
                    if let CommandResult::Draft { draft: copy } = &made {
                        engine.execute(Command::DiscardDraft { account, draft: copy.id }).await?;
                    }
                    Ok(Done::Command(made))
                });
            }
            ComposeIntent::CheckSalutation => {
                c.busy = true;
                self.bridge.run(Tag::Salutation, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.query(Query::SalutationCheck { account, draft }).await.map(Done::Query)
                });
            }
            ComposeIntent::Expand => {}
        }
    }

    /// Stores a picked file for `draft`; it joins the draft's attachments when stored.
    /// Per-frame upkeep of the open compose window: whether "Viết lại" is offered (an AI
    /// provider ready, not being set up), whether the server can hold scheduled mail, and the
    /// confirmed rewrite to run once the window has nothing else in flight: the latest content
    /// is saved first, then rewritten.
    fn tick_compose(&mut self) {
        let ai_busy = self.ai_saving.is_some() || self.ai_link.is_some();
        let Some(c) = self.compose.as_mut() else { return };
        if !ai_busy {
            let ready = self.ai.get(&c.account).and_then(|(_, s)| s.ready());
            c.rewrite.offer(ready);
            c.assist.offer(ready, &mut c.text);
        }
        // "Gửi sau" says whether the server holds the message or VietMail must stay open.
        let caps = self.accounts.iter().find(|a| a.record.id == c.account).map(|a| &a.record.capabilities);
        c.server_schedule = caps.and_then(|caps| caps.delayed_send.as_ref().map(|d| d.max_seconds));
        c.size_limit = caps.and_then(|caps| caps.max_message_size).unwrap_or(crate::compose::ATTACHMENT_LIMIT);
        if c.pending() || c.queued_intent.is_some() {
            return;
        }
        if let Some(job) = c.rewrite.take_job() {
            let (account, draft, content, command) = (c.account, job.draft, c.content(), job.command());
            self.bridge.run(Tag::Rewritten { draft, request: job.request }, move |host| async move {
                let engine = host.engine();
                engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                engine.execute(command).await.map(Done::Command)
            });
            return;
        }
        let Some(job) = c.assist.take_job() else { return };
        if job.provider.kind == vietmail_core_types::AiProviderKind::ClaudeCli {
            // Claude Code's answer is written into the mail word by word.
            c.assist.follow(self.bridge.link().ai_stream());
        }
        let (account, draft, content, command) = (c.account, job.draft, c.content(), job.command());
        let task = self.bridge.run_abortable(Tag::Assisted { draft, request: job.request }, move |host| async move {
            let engine = host.engine();
            engine.execute(Command::UpdateDraft { account, draft, content }).await?;
            engine.execute(command).await.map(Done::Command)
        });
        c.assist.started(job.request, task);
    }

    fn attach(&mut self, account: AccountId, draft: DraftId, filename: String, data: Vec<u8>) {
        if let Some(c) = self.compose.as_mut().filter(|c| c.draft == draft) {
            c.uploads += 1;
        }
        self.command(Tag::Attached { filename, draft }, Command::PutAttachment { account, data });
    }

    /// A copy of a draft: marked `$draft`, or kept in the account's Thư nháp.
    fn is_draft(&self, record: &MessageRecord) -> bool {
        record.keywords.iter().any(|k| k.as_str() == Keyword::DRAFT)
            || self
                .mailboxes
                .iter()
                .any(|m| m.record.role == Some(MailboxRole::Drafts) && record.mailboxes.contains(&m.record.id))
    }

    /// Whether the list is currently showing the account's Thư nháp folder.
    fn in_drafts_folder(&self) -> bool {
        self.hits.is_none()
            && self.label.is_none()
            && self
                .mailboxes
                .iter()
                .any(|m| Some(m.record.id) == self.mailbox && m.record.role == Some(MailboxRole::Drafts))
    }

    /// Whether clicking a list row with `messages` should open the compose window directly
    /// instead of the reading pane.
    fn row_opens_compose(&self, messages: &[MessageId]) -> bool {
        if messages.is_empty() {
            return false;
        }
        self.in_drafts_folder()
            || messages.iter().all(|id| self.records.get(id).is_some_and(|r| self.is_draft(r)))
    }

    /// Newest message in `messages` (by timestamp when loaded, else the last element).
    fn latest_message(&self, messages: &[MessageId]) -> Option<MessageId> {
        messages
            .iter()
            .copied()
            .max_by_key(|id| self.records.get(id).map(|r| r.sent_at.unwrap_or(r.received_at)))
            .or_else(|| messages.last().copied())
    }

    /// Handles clicking a conversation or message row in the list: drafts open straight into the
    /// compose window; everything else opens in the reading pane.
    fn open_list_row(
        &mut self,
        account: AccountId,
        thread: Option<vietmail_core_types::ThreadId>,
        messages: Vec<MessageId>,
    ) {
        let messages: Vec<MessageId> =
            messages.into_iter().filter(|id| !self.hidden_drafts.contains(id)).collect();
        if self.row_opens_compose(&messages) {
            if let Some(latest) = self.latest_message(&messages) {
                self.edit_saved_draft(latest);
            }
            return;
        }
        self.selected_thread = thread;
        self.read(account, messages);
    }

    /// `child` is a shared mailbox mounted under `parent`.
    fn shared_under(&self, child: AccountId, parent: AccountId) -> bool {
        self.accounts
            .iter()
            .any(|a| a.record.id == child && a.record.shared.as_ref().is_some_and(|s| s.parent == parent))
    }

    /// Shared mailboxes mounted under `parent`.
    fn shared_mailboxes(&self, parent: AccountId) -> usize {
        self.accounts.iter().filter(|a| a.record.shared.as_ref().is_some_and(|s| s.parent == parent)).count()
    }

    fn my_address(&self) -> Option<String> {
        let account = self.account?;
        self.accounts.iter().find(|a| a.record.id == account).map(|a| a.record.address.addr.clone())
    }

    /// The account's folders as (id, shown name), in list order.
    fn folder_list(&self) -> Vec<(MailboxId, String)> {
        self.mailboxes.iter().map(|m| (m.record.id, folder_name(&m.record))).collect()
    }

    /// Whether the message sits in the account's Thư rác.
    fn in_junk(&self, message: MessageId) -> bool {
        self.records.get(&message).is_some_and(|r| {
            self.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Junk) && r.mailboxes.contains(&m.record.id))
        })
    }

    fn read_context(&self, record: &MessageRecord, folders: &[(MailboxId, String)]) -> ReadContext {
        let mut labels: Vec<String> = record
            .keywords
            .iter()
            .filter_map(|k| self.label_names.iter().find(|(kw, _)| kw == k.as_str()).map(|(_, name)| name.clone()))
            .collect();
        // Labels as mailboxes (Gmail, JMAP): the message's other plain folders.
        labels.extend(
            self.mailboxes
                .iter()
                .filter(|m| {
                    m.record.role.is_none()
                        && Some(m.record.id) != self.mailbox
                        && record.mailboxes.contains(&m.record.id)
                })
                .map(|m| m.record.name.clone()),
        );
        let shared = self
            .account
            .and_then(|a| self.accounts.iter().find(|v| v.record.id == a))
            .is_some_and(|v| v.record.shared.is_some());
        ReadContext {
            folders: folders.iter().filter(|(id, _)| Some(*id) != self.mailbox).cloned().collect(),
            known_labels: self.label_names.iter().map(|(_, n)| n.clone()).collect(),
            labels,
            shared,
            quick_steps: self.quick_steps.iter().map(|s| s.name.clone()).collect(),
            invoices: self.invoices.get(&record.id).cloned().unwrap_or_default(),
            matched_files: if self.hits.is_some() {
                self.matched_files.get(&record.id).cloned().unwrap_or_default()
            } else {
                Vec::new()
            },
            in_junk: self.in_junk(record.id),
            ai: self.ai_ready().map(|p| crate::ai::provider_name(p.kind)),
        }
    }

    fn open_settings(&mut self) {
        let Some(account) = self.account else { return };
        let address = self.my_address().unwrap_or_default();
        let mut settings = Settings::new(account, address);
        settings.rules_on_server =
            self.accounts.iter().find(|a| a.record.id == account).map(|a| a.record.capabilities.sieve);
        settings.trust = Some(crate::settings::TrustSetup::detect(&self.data_dir));
        settings.own_keys.connect(account, self.bridge.link());
        settings.app_password.connect(account, &settings.address, self.bridge.link());
        settings.ai.cli.connect(account, self.bridge.link());
        settings.veco = Some(self.veco.status());
        settings.integrations = Some(crate::integrations::detect(&self.data_dir));
        if let Some((_, status)) = self.ai.get(&account) {
            settings.ai.set_status(status.clone(), self.gemini_available);
        }
        if self.ai_link.as_ref().is_some_and(|(a, _, _)| *a == account) {
            settings.ai.linking = Some(Instant::now());
        }
        self.settings = Some(settings);
        self.request_ai_settings(account);
        self.query(Tag::Settings, Query::Rules { account });
        self.query(Tag::Settings, Query::Signatures { account });
        self.query(Tag::Settings, Query::SecurityPolicy { account });
        self.query(Tag::Settings, Query::AutoReply { account });
        self.query(Tag::QuickSteps(account), Query::QuickSteps { account });
    }

    /// A new app password was accepted and the account reconnected (Cài đặt › Tài khoản).
    fn password_updated(&mut self, account: AccountId) {
        if let Some(state) = self.sync_states.get_mut(&account) {
            state.on_resumed();
        }
        if let Some(view) = self.accounts.iter_mut().find(|a| a.record.id == account && a.status == AccountStatus::AuthRequired) {
            view.status = AccountStatus::Active;
        }
        self.dirty = true;
    }

    fn on_settings_intent(&mut self, intent: SettingsIntent) {
        if let SettingsIntent::Ai(intent) = intent {
            if let Some(account) = self.settings.as_ref().map(|s| s.account) {
                self.on_ai_intent(account, intent);
            }
            return;
        }
        let Some(st) = &mut self.settings else { return };
        let account = st.account;
        let saved = |note: &str| Tag::SettingsSaved { note: note.to_owned(), reread_open: false };
        st.busy = true;
        match intent {
            SettingsIntent::SaveRules(rules) => self.command(saved(""), Command::SaveRules { account, rules }),
            SettingsIntent::SaveQuickSteps(steps) => {
                self.command(saved("Đã lưu thao tác nhanh."), Command::SaveQuickSteps { account, steps });
            }
            SettingsIntent::SaveAutoReply(reply) => {
                let note = if reply.enabled {
                    "Đã bật trả lời tự động trên máy chủ."
                } else {
                    "Đã tắt trả lời tự động."
                };
                self.command(saved(note), Command::SetAutoReply { account, reply });
            }
            SettingsIntent::SaveSignatures(signatures) => {
                self.command(saved(""), Command::SetSignatures { account, signatures })
            }
            SettingsIntent::SavePolicy(policy) => {
                let tag = Tag::SettingsSaved { note: "Đã lưu chính sách bảo mật.".to_owned(), reread_open: true };
                self.command(tag, Command::SetSecurityPolicy { account, policy });
            }
            SettingsIntent::ImportPkcs12 { password } => {
                let picked = rfd::FileDialog::new()
                    .set_title("Chọn chứng thư S/MIME")
                    .add_filter("PKCS#12", &["pfx", "p12"])
                    .pick_file();
                match picked.map(std::fs::read) {
                    Some(Ok(pfx)) => {
                        let password = vietmail_engine::Pkcs12Password::new(password);
                        self.command(saved("Đã nhập chứng thư:"), Command::ImportPkcs12 { account, pfx, password });
                    }
                    Some(Err(e)) => st.note = Some((format!("Không đọc được tệp: {e}"), true)),
                    None => st.busy = false,
                }
            }
            SettingsIntent::ImportPublicKey => {
                let picked = rfd::FileDialog::new()
                    .set_title("Chọn khóa công khai OpenPGP")
                    .add_filter("OpenPGP", &["asc", "gpg", "pgp", "key"])
                    .pick_file();
                match picked.map(std::fs::read) {
                    Some(Ok(data)) => {
                        self.command(saved("Đã nhập khóa (chưa xác nhận):"), Command::ImportPublicKey { account, data })
                    }
                    Some(Err(e)) => st.note = Some((format!("Không đọc được tệp: {e}"), true)),
                    None => st.busy = false,
                }
            }
            SettingsIntent::ConfirmFingerprint(fingerprint) => {
                self.command(
                    saved("Đã xác nhận dấu vân tay."),
                    Command::ConfirmKeyFingerprint { account, fingerprint },
                );
            }
            SettingsIntent::RefreshShared => self.command(saved("Đã gắn"), Command::RefreshSharedMailboxes { account }),
            SettingsIntent::ResumeAccount => {
                self.command(Tag::AccountResumed(account), Command::ResumeAccount { account })
            }
            SettingsIntent::RemoveAccount { purge } => {
                let address = st.address.clone();
                self.command(
                    Tag::AccountRemoved { account, address, purge },
                    Command::RemoveAccount { account, purge_local_data: purge },
                );
            }
            // Answered at the top: the AI tab has its own requests.
            SettingsIntent::Ai(_) => {}
        }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.folder_dialog else { return };
        let mut open = true;
        let mut submit = false;
        let title = if dialog.rename.is_some() { "Đổi tên thư mục" } else { "Thư mục mới" };
        let screen = ctx.content_rect();
        let field_w = (screen.width() - 64.0).clamp(180.0, 260.0);
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .constrain_to(screen.shrink(8.0))
            .show(ctx, |ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut dialog.name).hint_text("Tên thư mục").desired_width(field_w),
                );
                submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                ui.add_space(4.0);
                if widgets::button(ui, Kind::Primary, None, "Lưu", 32.0).clicked() {
                    submit = true;
                }
            });
        if !open {
            self.folder_dialog = None;
            return;
        }
        let name = dialog.name.trim().to_owned();
        if submit && !name.is_empty() {
            let account = dialog.account;
            let command = match dialog.rename {
                Some(mailbox) => Command::RenameFolder { account, mailbox, name },
                None => Command::CreateFolder { account, name, parent: dialog.parent },
            };
            self.command(Tag::FolderMade, command);
        }
    }

    fn add_account(&mut self) {
        let Some(form) = &mut self.account_form else { return };
        match form.request() {
            Ok(NewRequest::Password(new)) => {
                form.busy = true;
                form.error = None;
                self.bridge
                    .run(Tag::AccountAdded, move |host| async move { host.add_account(new).await.map(Done::Account) });
            }
            Ok(NewRequest::OAuth(new)) => {
                // One browser sign-in at a time: this one replaces a Google try still waiting,
                // unless that one is already finishing.
                if !self.stop_browser_job() {
                    return;
                }
                self.sign_in.cancel();
                if let Some(form) = &mut self.account_form {
                    form.start_waiting(Instant::now());
                }
                // The PKCE flow waits on a loopback port for up to five minutes: on the engine
                // runtime, never on the UI thread, and abortable from the form.
                let attempt = self.browser_attempt();
                let host_attempt = attempt.clone();
                let task = self.bridge.run_abortable(Tag::AccountAdded, move |host| async move {
                    let browser = system_browser()?;
                    host.add_account_oauth_attempt(new, browser, &host_attempt).await.map(Done::Account)
                });
                self.oauth_job = Some(BrowserJob { task, attempt });
            }
            Err(e) => form.error = Some(e),
        }
    }

    /// "Đăng nhập với Google" from the first-run screen, the add-account dialog or a reconnect
    /// block. One browser sign-in runs at a time: a new try aborts the one waiting, whose reply
    /// (should it still come) is stale. The host finds the address (adding the same Gmail again
    /// reconnects it, no duplicate) and gives each try its own loopback port.
    fn start_google(&mut self, purpose: Purpose) {
        if !self.stop_browser_job() {
            return;
        }
        let now = Instant::now();
        let attempt = self.sign_in.start(purpose, now);
        if let Some(form) = &mut self.account_form {
            if purpose == Purpose::Add {
                form.start_waiting(now);
            } else if form.waiting() {
                // The dialog's own browser sign-in was just replaced.
                form.stop_waiting(None);
            }
        }
        let oauth = self.browser_attempt();
        let host_attempt = oauth.clone();
        let reconnect = match purpose {
            Purpose::Add => None,
            Purpose::Reconnect(account) => Some(account),
        };
        let task = self.bridge.run_abortable(Tag::GoogleSignIn { attempt }, move |host| async move {
            let browser = system_browser()?;
            host.google_account_attempt(reconnect, browser, &host_attempt).await.map(Done::Account)
        });
        self.oauth_job = Some(BrowserJob { task, attempt: oauth });
    }

    /// Stops the browser sign-in running, if any, so another can start. `false` when it is
    /// already finishing (the host is committing it): it stays, its reply will come, and the
    /// user is told to wait.
    fn stop_browser_job(&mut self) -> bool {
        match &self.oauth_job {
            Some(job) if !job.stop() => {
                self.toast(texts::google::FINISHING_WAIT, false);
                false
            }
            _ => {
                self.oauth_job = None;
                true
            }
        }
    }

    /// A Google sign-in finished: the window comes forward and opens the account (its Inbox
    /// for a new one; a reconnected account stays where it was) while the first sync runs.
    fn signed_in(&mut self, attempt: u64, record: &AccountRecord) {
        let Some(purpose) = self.sign_in.settle(attempt) else {
            // A cancelled or replaced try finished anyway: the account is stored (the list
            // shows it) but the screen does not jump to it.
            self.dirty = true;
            return;
        };
        self.oauth_job = None;
        let address = &record.address.addr;
        let text = match purpose {
            Purpose::Add => {
                self.account_form = None;
                format!("Đã đăng nhập {address}.")
            }
            Purpose::Reconnect(_) => format!("Đã đăng nhập lại {address}."),
        };
        self.toast(text, false);
        self.open_synced(record);
    }

    /// A Google sign-in did not finish: the dialog (for a try it started) or the first-run
    /// screen / reconnect block says why, with "Thử lại". Nothing was stored.
    fn sign_in_failed(&mut self, attempt: u64, e: &ErrorCode) {
        let Some(purpose) = self.sign_in.settle(attempt) else { return };
        self.oauth_job = None;
        let expected = match purpose {
            Purpose::Add => None,
            Purpose::Reconnect(account) => {
                self.accounts.iter().find(|v| v.record.id == account).map(|v| v.record.address.addr.clone())
            }
        };
        let text = sign_in::error_text(e, expected.as_deref());
        match (purpose, &mut self.account_form) {
            (Purpose::Add, Some(form)) => form.stop_waiting(Some(text)),
            (Purpose::Reconnect(account), _) if self.account != Some(account) => {
                // Its reconnect block is not on screen: say it in a toast as well.
                self.toast(text.clone(), true);
                self.sign_in.fail(purpose, text);
            }
            _ => self.sign_in.fail(purpose, text),
        }
    }

    /// Opens `record`'s account and syncs it, reloading progressively while the first sync runs.
    fn open_synced(&mut self, record: &AccountRecord) {
        let account = record.id;
        if !self.syncing.iter().any(|(a, _)| *a == account) {
            self.syncing.push((account, record.address.addr.clone()));
        }
        self.sync_states.entry(account).or_default().start_first_sync();
        self.last_progressive = Instant::now();
        self.select_account(account);
        self.command(Tag::FirstSync(account), Command::SyncNow { account });
    }

    /// "Xem thử hộp thư mẫu": seeds the offline sample mailbox (only into a store without
    /// accounts) and lists the accounts again.
    fn seed_demo(&self) {
        let now = self.clock.now_utc();
        self.bridge.run(Tag::DemoSeeded, move |host| async move {
            crate::sample::seed_demo(&host, now)?;
            host.engine().query(Query::Accounts).await.map(Done::Query)
        });
    }

    /// The add-account dialog ("+ Tài khoản", "Tài khoản khác…").
    fn open_account_form(&mut self) {
        self.google_ready = account_form::google_configured_default(&self.data_dir);
        self.account_form = Some(AccountForm::new(self.google_ready));
    }

    /// No account yet (and none being signed in): the first-run screen.
    fn first_run(&self) -> bool {
        self.accounts_loaded && self.accounts.is_empty() && self.syncing.is_empty()
    }

    /// "Nhập tệp Google OAuth JSON…": picks the downloaded client file and saves it beside the
    /// store (the host reads it from there).
    fn import_google_client(&mut self) {
        let Some(form) = &mut self.account_form else { return };
        let picked =
            rfd::FileDialog::new().set_title(texts::google::PICK_TITLE).add_filter("JSON", &["json"]).pick_file();
        if let Some(path) = picked {
            form.import_google_json(&self.data_dir, &path);
        }
    }

    /// Stops the waiting browser sign-in, wherever it started (the dialog stays open for another
    /// try); a reply that still comes is stale. A sign-in the host is already committing is not
    /// stopped: its reply settles it as usual.
    fn cancel_sign_in(&mut self, note: Option<&str>) {
        if !self.stop_browser_job() {
            return;
        }
        self.sign_in.cancel();
        if let Some(form) = &mut self.account_form
            && form.waiting()
        {
            form.stop_waiting(note.map(str::to_owned));
        }
    }

    /// The window preferences as they are on screen now.
    fn prefs(&self) -> Prefs {
        Prefs {
            theme: if self.dark { Theme::Dark } else { Theme::Light },
            pane: self.pane,
            density: self.density,
            conversations: self.conversations,
            inbox_tab: InboxTab::from_focus(self.focus),
            sort: self.sort,
            pinned_first: self.pinned_first,
        }
    }

    /// Writes `ui-prefs.json` when a preference changed since the last write (a theme toggle,
    /// the "Hiển thị" menu, Cài đặt › Chung). A failed write is reported once, not every frame.
    fn persist_prefs(&mut self) {
        let prefs = self.prefs();
        if prefs == self.saved_prefs {
            return;
        }
        self.saved_prefs = prefs;
        if let Err(e) = prefs.save(&self.data_dir) {
            self.toast(format!("Không lưu được tùy chọn giao diện vào {}: {e}", self.data_dir.display()), true);
        }
    }

    fn save_print(&mut self, subject: &str, html: &str) {
        let name = vietmail_core_types::SafeFileName::sanitize(&format!("{subject}.html"));
        let Some(path) = rfd::FileDialog::new().set_file_name(name.as_str()).add_filter("HTML", &["html"]).save_file()
        else {
            return;
        };
        match std::fs::write(&path, html) {
            Ok(()) => self.toast(format!("Đã lưu bản in: {}", path.display()), false),
            Err(e) => self.toast(format!("Không lưu được bản in: {e}"), true),
        }
    }

    // ---- drawing -----------------------------------------------------------------------

    /// The shown name of what the list holds (for the header).
    fn place(&self) -> String {
        if self.hits.is_some() || !self.submitted_search.is_empty() {
            return "Kết quả tìm".into();
        }
        if let Some((_, name)) = &self.label {
            return format!("Nhãn: {name}");
        }
        self.mailboxes
            .iter()
            .find(|m| Some(m.record.id) == self.mailbox)
            .map(|m| folder_name(&m.record))
            .unwrap_or_default()
    }

    /// The top bar (Artboard 7): menu button when the sidebar is collapsed, logo, app and folder
    /// name; then sync, outbox, snoozed, display, theme, settings, "+ Tài khoản" and the V-Eco
    /// user pill. Narrower windows drop button words into tooltips, and very narrow single-column
    /// windows move secondary actions into a "…" menu so nothing clips.
    #[allow(clippy::too_many_lines)] // full, compact and overflow header layouts
    fn header(&mut self, ui: &mut egui::Ui) {
        let p = Palette::get(ui);
        let ctx = ui.ctx().clone();
        let avail = ui.available_width();
        let has_veco = self.veco.pill().is_some();
        let compact = header_compact(avail, has_veco);
        let overflow = header_overflow(avail, has_veco);
        let layout = compute_layout(ctx.content_rect().size(), self.pane);
        let word = |text: &'static str| (!compact).then_some(text);
        let sync_display = self.account.and_then(|account| self.sync_display(account));
        let refresh_tip = sync_display.as_ref().map_or("Làm mới (F5)", texts::sync::refresh_tooltip);
        let (sync_pill, sync_icon_val) = match sync_display.as_ref() {
            Some(display) => {
                let now = self.clock.now_utc();
                (Some(texts::sync::header_pill(display, now, compact)), Some(sync_icon(display)))
            }
            None => (None, None),
        };
        // Reserve room on the right so a long folder name truncates before colliding with buttons.
        let right_reserve = if overflow {
            230.0
        } else if compact {
            let base = 320.0;
            let veco_extra = if has_veco { 96.0 } else { 0.0 };
            let snooze_extra = if self.snoozed.is_empty() { 0.0 } else { 52.0 };
            base + veco_extra + snooze_extra
        } else {
            let base = 660.0;
            let veco_extra = if has_veco { 200.0 } else { 0.0 };
            base + veco_extra
        };
        ui.horizontal_centered(|ui| {
            if !layout.sidebar_docked {
                ui.add_space(8.0);
                let tip = if self.sidebar_drawer { "Đóng danh sách thư mục" } else { "Thư mục và tài khoản" };
                if widgets::icon_button(ui, Icon::Menu, tip, 32.0).clicked() {
                    self.sidebar_drawer = !self.sidebar_drawer;
                }
                ui.add_space(4.0);
            } else {
                ui.add_space(14.0);
            }
            let (rect, logo_res) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
            icons::logo(ui.painter(), rect);
            if avail < 600.0 {
                logo_res.on_hover_text("VietMail");
            } else {
                ui.add_space(2.0);
                ui.label(theme::bold("VietMail", 14.0).color(p.heading));
            }
            let place = self.place();
            let place_budget = (ui.available_width() - right_reserve).max(0.0);
            if !place.is_empty() && place_budget >= 48.0 {
                ui.allocate_ui_with_layout(
                    egui::vec2(place_budget, 24.0),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.add(
                            egui::Label::new(RichText::new(format!("· {place}")).size(13.0).color(p.muted_fg))
                                .truncate(),
                        );
                    },
                );
            }
            // Right to left: the last control added sits furthest left.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(8.0);
                ui.spacing_mut().item_spacing.x = 2.0;
                if overflow {
                    let more = widgets::icon_button(ui, Icon::More, "Thêm tùy chọn", 30.0);
                    egui::Popup::menu(&more).width(220.0).show(|ui| {
                        if widgets::menu_item(ui, Icon::Outbox, &format!("Hộp thư đi ({})", self.outbox.len()))
                            .clicked()
                        {
                            self.show_outbox = !self.show_outbox;
                        }
                        if !self.snoozed.is_empty()
                            && widgets::menu_item(ui, Icon::Clock, &format!("Thư tạm ẩn ({})", self.snoozed.len()))
                                .clicked()
                        {
                            self.show_snoozed = !self.show_snoozed;
                        }
                        ui.separator();
                        let (theme_icon, theme_label) =
                            if self.dark { (Icon::Sun, "Giao diện sáng") } else { (Icon::Moon, "Giao diện tối") };
                        if widgets::menu_item(ui, theme_icon, theme_label).clicked() {
                            self.dark = !self.dark;
                            theme::set_dark(&ctx, self.dark);
                        }
                        if ui
                            .add_enabled_ui(self.account.is_some(), |ui| {
                                widgets::menu_item(ui, Icon::Settings, "Cài đặt")
                            })
                            .inner
                            .clicked()
                        {
                            self.open_settings();
                        }
                        if widgets::menu_item(ui, Icon::Plus, "Thêm tài khoản").clicked() {
                            self.open_account_form();
                        }
                        if let Some((_, name, _)) = self.veco.pill() {
                            ui.separator();
                            ui.label(RichText::new(format!("V-Eco: {name}")).weak().small());
                        }
                    });
                    let view = widgets::icon_button(ui, Icon::Sliders, "Hiển thị", 30.0);
                    self.view_menu(&view);
                    if widgets::icon_button(ui, Icon::Refresh, refresh_tip, 30.0).clicked() {
                        self.trigger_refresh();
                    }
                    if let (Some((tone, label, tooltip)), Some(icon)) = (sync_pill, sync_icon_val) {
                        ui.add_space(2.0);
                        widgets::pill(ui, Some(icon), &label, tone).on_hover_text(tooltip);
                    }
                    return;
                }
                let veco_max = if avail < 760.0 {
                    48.0
                } else if compact {
                    96.0
                } else {
                    160.0
                };
                if veco::header_pill(ui, &self.veco, veco_max).is_some() {
                    ui.add_space(4.0);
                }
                let add_clicked = if compact {
                    widgets::icon_button(ui, Icon::Plus, "Thêm tài khoản", 30.0).clicked()
                } else {
                    widgets::header_button(ui, Icon::Plus, word("Tài khoản"), None, "Thêm tài khoản").clicked()
                };
                if add_clicked {
                    self.open_account_form();
                }
                let settings = ui
                    .add_enabled_ui(self.account.is_some(), |ui| {
                        widgets::icon_button(ui, Icon::Settings, "Cài đặt", 30.0)
                    })
                    .inner;
                if settings.clicked() {
                    self.open_settings();
                }
                let (icon, tip) =
                    if self.dark { (Icon::Sun, "Giao diện sáng") } else { (Icon::Moon, "Giao diện tối") };
                if widgets::icon_button(ui, icon, tip, 30.0).clicked() {
                    self.dark = !self.dark;
                    theme::set_dark(&ctx, self.dark);
                }
                let view = if compact {
                    widgets::icon_button(ui, Icon::Sliders, "Hiển thị (Khung đọc, mật độ, sắp xếp)", 30.0)
                } else {
                    widgets::header_button(ui, Icon::Sliders, word("Hiển thị"), None, "Khung đọc, mật độ, sắp xếp")
                };
                self.view_menu(&view);
                if !self.snoozed.is_empty()
                    && widgets::header_button(
                        ui,
                        Icon::Clock,
                        word("Tạm ẩn"),
                        Some(self.snoozed.len()),
                        "Thư đang tạm ẩn",
                    )
                    .clicked()
                {
                    self.show_snoozed = !self.show_snoozed;
                }
                let outbox_clicked = if compact && self.outbox.is_empty() {
                    widgets::icon_button(ui, Icon::Outbox, "Hộp thư đi — Thư đang chờ gửi", 30.0).clicked()
                } else {
                    widgets::header_button(
                        ui,
                        Icon::Outbox,
                        word("Hộp thư đi"),
                        Some(self.outbox.len()),
                        "Thư đang chờ gửi",
                    )
                    .clicked()
                };
                if outbox_clicked {
                    self.show_outbox = !self.show_outbox;
                }
                let refresh_clicked = if compact {
                    widgets::icon_button(ui, Icon::Refresh, refresh_tip, 30.0).clicked()
                } else {
                    widgets::header_button(ui, Icon::Refresh, word("Làm mới"), None, refresh_tip).clicked()
                };
                if refresh_clicked {
                    self.trigger_refresh();
                }
                if let (Some((tone, label, tooltip)), Some(icon)) = (sync_pill, sync_icon_val) {
                    ui.add_space(4.0);
                    widgets::pill(ui, Some(icon), &label, tone).on_hover_text(tooltip);
                }
            });
        });
    }

    /// "Hiển thị": reading pane place, density, sort order, pinned-first and conversation grouping.
    fn view_menu(&mut self, anchor: &egui::Response) {
        let before = (self.sort, self.pinned_first, self.conversations);
        egui::Popup::menu(anchor).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).width(220.0).show(
            |ui| {
                ui.label(RichText::new("Khung đọc").weak());
                ui.radio_value(&mut self.pane, Pane::Right, "Bên phải");
                ui.radio_value(&mut self.pane, Pane::Bottom, "Bên dưới");
                ui.radio_value(&mut self.pane, Pane::Off, "Tắt");
                ui.separator();
                ui.label(RichText::new("Mật độ").weak());
                ui.radio_value(&mut self.density, Density::Comfortable, "Thoáng");
                ui.radio_value(&mut self.density, Density::Compact, "Gọn");
                ui.separator();
                ui.label(RichText::new("Sắp xếp").weak());
                ui.radio_value(&mut self.sort, ThreadSort::DateDesc, "Mới nhất trước");
                ui.radio_value(&mut self.sort, ThreadSort::DateAsc, "Cũ nhất trước");
                ui.radio_value(&mut self.sort, ThreadSort::Sender, "Người gửi");
                ui.radio_value(&mut self.sort, ThreadSort::Subject, "Tiêu đề");
                ui.checkbox(&mut self.pinned_first, "Thư ghim lên đầu");
                ui.separator();
                ui.checkbox(&mut self.conversations, "Gom theo hội thoại");
            },
        );
        if before != (self.sort, self.pinned_first, self.conversations) {
            if before.2 != self.conversations {
                self.selected_rows.clear();
                self.persist_prefs();
                if !self.conversations {
                    self.fetch_missing_flat_records();
                }
            }
            self.load_list();
        }
    }

    /// Clears active search results and bumps the revision so any in-flight local or server search
    /// answer from before this point is dropped.
    fn clear_search_results(&mut self) {
        self.search_revision += 1;
        self.search_shown = 0;
        self.search_account = None;
        self.submitted_search.clear();
        self.search_notices.clear();
        self.search_pending_at = None;
        self.server_search_due = None;
        self.hits = None;
        self.server_search = ServerSearchState::Idle;
        self.matched_files.clear();
        self.selected_rows.clear();
    }

    /// Resets the search box, active chips and results (used when switching account, folder or label).
    fn reset_search(&mut self) {
        self.search.clear();
        self.search_filters.clear_all();
        self.from_filter_input.clear();
        self.date_from_input.clear();
        self.date_to_input.clear();
        self.date_range_error = None;
        self.clear_search_results();
    }

    fn run_search(&mut self) {
        self.clear_search_results();
        let composed = search::compose_query(&self.search, &self.search_filters, self.clock.now_utc());
        self.search_notices = composed.notices;
        let query = composed.query.trim().to_owned();
        if let Some(account) = self.account
            && !query.is_empty()
        {
            self.close_reader();
            self.search_account = Some(account);
            self.submitted_search.clone_from(&query);
            if self.is_account_offline(account) {
                // Offline: say so once, and never try the server behind the user's back.
                self.server_search = ServerSearchState::Offline { reason: None };
            } else {
                self.server_search_due = Some(Instant::now() + SERVER_SEARCH_DEBOUNCE);
                self.server_search = ServerSearchState::Loading;
            }
            self.ask_search(account, query);
        }
    }

    /// A server search answered (whatever the answer, current or stale): the next may start.
    fn server_search_settled(&mut self, tag: &Tag) {
        if let Tag::ServerHits { request, .. } = tag
            && self.server_search_busy.is_some_and(|(busy, _)| busy == *request)
        {
            self.server_search_busy = None;
        }
    }

    /// Starts the scheduled server search once it is due and no older one still runs; returns
    /// how long to wait before looking again.
    fn tick_server_search(&mut self, now: Instant) -> Option<Duration> {
        let due = self.server_search_due?;
        // An answer that never came (the job died) must not block every later search.
        let busy = self
            .server_search_busy
            .is_some_and(|(_, since)| now.saturating_duration_since(since) < SERVER_SEARCH_STUCK);
        if now < due {
            Some(due.saturating_duration_since(now))
        } else if busy {
            // The older search still holds the connection: look again shortly.
            Some(Duration::from_millis(100))
        } else {
            self.run_server_search();
            None
        }
    }

    fn run_server_search(&mut self) {
        self.server_search_due = None;
        let Some(account) = self.account else { return };
        if self.submitted_search.is_empty() {
            return;
        }
        if self.is_account_offline(account) {
            self.server_search = ServerSearchState::Offline { reason: None };
            return;
        }
        let request = self.next_fetch();
        self.server_search_request = request;
        self.server_search_busy = Some((request, Instant::now()));
        self.server_search = ServerSearchState::Loading;
        let query = self.submitted_search.clone();
        self.query(
            Tag::ServerHits { account, revision: self.search_revision, request },
            Query::SearchServer { account, query, mailbox: None, page: SERVER_SEARCH_PAGE },
        );
    }

    /// Draws the quick filter chips (`Có tệp`, `Chưa đọc`, `Từ…`, `Khoảng thời gian`) under the
    /// search box, plus individual clear `×` affordances, `"Xóa bộ lọc"` clear-all, and any
    /// operator conflict notices. Returns `true` when any filter changed.
    #[allow(clippy::too_many_lines)] // four filter chips with sender/date popovers and notices
    fn search_filter_bar(&mut self, ui: &mut egui::Ui) -> bool {
        let p = Palette::get(ui);
        let mut changed = false;
        let screen_w = ui.ctx().content_rect().width();
        let popup_w = (screen_w - 24.0).clamp(220.0, 290.0);

        let chip_button = |ui: &mut egui::Ui, icon: Icon, label: &str, active: bool, trailing: Option<Icon>| {
            let (fill, stroke, fg) = if active {
                (p.brand_tint_bg, egui::Stroke::new(1.0, p.brand), p.brand_tint_fg)
            } else {
                (p.bg, egui::Stroke::new(1.0, p.border), p.fg)
            };
            let text = RichText::new(label).size(12.5).color(fg);
            let text = if active { text.strong() } else { text };
            let btn = match trailing {
                Some(end) => egui::Button::new((icons::atom(icon, 13.0), text, icons::atom(end, 12.0))),
                None => egui::Button::new((icons::atom(icon, 13.0), text)),
            };
            ui.add(
                btn.fill(fill)
                    .stroke(stroke)
                    .corner_radius(theme::radius(theme::R_PILL))
                    .min_size(egui::vec2(0.0, 26.0)),
            )
        };

        egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 8 }).show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = egui::vec2(6.0, 6.0);

                // 1. Có tệp
                let att_on = self.search_filters.has_attachment;
                let att_tip = if att_on { "Bấm để bỏ lọc có tệp đính kèm" } else { "Chỉ hiện thư có tệp đính kèm" };
                if chip_button(ui, Icon::Paperclip, "Có tệp", att_on, att_on.then_some(Icon::Close))
                    .on_hover_text(att_tip)
                    .clicked()
                {
                    self.search_filters.has_attachment = !att_on;
                    changed = true;
                }

                // 2. Chưa đọc
                let unread_on = self.search_filters.unread;
                let unread_tip = if unread_on { "Bấm để bỏ lọc thư chưa đọc" } else { "Chỉ hiện thư chưa đọc" };
                if chip_button(ui, Icon::Mail, "Chưa đọc", unread_on, unread_on.then_some(Icon::Close))
                    .on_hover_text(unread_tip)
                    .clicked()
                {
                    self.search_filters.unread = !unread_on;
                    changed = true;
                }

                // 3. Từ… (with correspondents suggestions + individual clear button when active)
                let from_active = self.search_filters.from.as_ref().map(|f| format!("Từ: {}", f.label));
                let from_label = from_active.as_deref().unwrap_or("Từ…");
                let from_btn = chip_button(
                    ui,
                    Icon::User,
                    from_label,
                    from_active.is_some(),
                    Some(Icon::ChevronDown),
                )
                .on_hover_text("Lọc theo người gửi");
                if from_active.is_some()
                    && widgets::icon_button(ui, Icon::Close, "Bỏ lọc người gửi", 24.0).clicked()
                {
                    self.search_filters.from = None;
                    self.from_filter_input.clear();
                    changed = true;
                }
                if from_btn.clicked()
                    && let Some(account) = self.account
                {
                    self.ensure_correspondents(account);
                }
                let people: Vec<vietmail_core_types::EmailAddress> = self
                    .account
                    .and_then(|a| self.correspondents.get(&a))
                    .cloned()
                    .unwrap_or_default();
                egui::Popup::menu(&from_btn)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .width(popup_w)
                    .show(|ui| {
                        ui.label(RichText::new("Lọc theo người gửi").strong().size(13.0));
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.from_filter_input)
                                .hint_text("Tên hoặc địa chỉ email")
                                .desired_width(ui.available_width()),
                        );
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let hits = search::suggest_senders(&people, &self.from_filter_input, 6);
                        if enter {
                            if let Some(first) = hits.first() {
                                self.search_filters.from = Some(FromFilter::from_person(first));
                                self.from_filter_input.clear();
                                changed = true;
                                ui.close();
                            } else if let Some(custom) = FromFilter::from_text(&self.from_filter_input) {
                                self.search_filters.from = Some(custom);
                                self.from_filter_input.clear();
                                changed = true;
                                ui.close();
                            }
                        }
                        if !hits.is_empty() {
                            ui.add_space(4.0);
                            for person in hits {
                                let text = match person.name.as_deref().map(str::trim).filter(|n| !n.is_empty()) {
                                    Some(name) => format!("{name} · {}", person.addr),
                                    None => person.addr.clone(),
                                };
                                let selected = self
                                    .search_filters
                                    .from
                                    .as_ref()
                                    .is_some_and(|f| f.value.eq_ignore_ascii_case(&person.addr));
                                if ui.selectable_label(selected, text).clicked() {
                                    self.search_filters.from = Some(FromFilter::from_person(person));
                                    self.from_filter_input.clear();
                                    changed = true;
                                    ui.close();
                                }
                            }
                        }
                        let typed = self.from_filter_input.trim().to_owned();
                        if !typed.is_empty() {
                            ui.separator();
                            if ui.button(format!("Lọc theo \u{201c}{typed}\u{201d}")).clicked()
                                && let Some(custom) = FromFilter::from_text(&typed)
                            {
                                self.search_filters.from = Some(custom);
                                self.from_filter_input.clear();
                                changed = true;
                                ui.close();
                            }
                        }
                        if self.search_filters.from.is_some() {
                            ui.separator();
                            if ui.button("Bỏ lọc người gửi").clicked() {
                                self.search_filters.from = None;
                                self.from_filter_input.clear();
                                changed = true;
                                ui.close();
                            }
                        }
                    });

                // 4. Khoảng thời gian (Vietnam time presets + custom range + individual clear)
                let date_active = self.search_filters.date_range.map(DateRange::chip_label);
                let date_label = date_active.as_deref().unwrap_or("Khoảng thời gian");
                let date_btn = chip_button(
                    ui,
                    Icon::Calendar,
                    date_label,
                    date_active.is_some(),
                    Some(Icon::ChevronDown),
                )
                .on_hover_text("Lọc theo ngày nhận (giờ Việt Nam)");
                if date_active.is_some()
                    && widgets::icon_button(ui, Icon::Close, "Bỏ lọc thời gian", 24.0).clicked()
                {
                    self.search_filters.date_range = None;
                    self.date_range_error = None;
                    changed = true;
                }
                egui::Popup::menu(&date_btn)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .width(popup_w)
                    .show(|ui| {
                        ui.label(RichText::new("Khoảng thời gian (giờ Việt Nam)").strong().size(13.0));
                        for preset in DateRange::PRESETS {
                            let selected = self.search_filters.date_range == Some(preset);
                            if ui.selectable_label(selected, preset.chip_label()).clicked() {
                                self.search_filters.date_range = Some(preset);
                                self.date_range_error = None;
                                changed = true;
                                ui.close();
                            }
                        }
                        ui.separator();
                        ui.label(RichText::new("Tùy chọn (dd/mm/yyyy)").weak().small());
                        egui::Grid::new("search-date-custom").num_columns(2).spacing([6.0, 4.0]).show(ui, |ui| {
                            ui.label("Từ ngày");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.date_from_input)
                                    .hint_text("vd: 01/12/2026")
                                    .desired_width(130.0),
                            );
                            ui.end_row();
                            ui.label("Đến ngày");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.date_to_input)
                                    .hint_text("vd: 15/12/2026")
                                    .desired_width(130.0),
                            );
                            ui.end_row();
                        });
                        if let Some(err) = &self.date_range_error {
                            ui.label(RichText::new(err).color(p.danger).small());
                        }
                        ui.horizontal(|ui| {
                            if widgets::button(ui, Kind::Primary, None, "Áp dụng", 28.0).clicked() {
                                match search::parse_custom_range(&self.date_from_input, &self.date_to_input) {
                                    Ok(range) => {
                                        self.search_filters.date_range = Some(range);
                                        self.date_range_error = None;
                                        changed = true;
                                        ui.close();
                                    }
                                    Err(err) => self.date_range_error = Some(err.to_owned()),
                                }
                            }
                            if self.search_filters.date_range.is_some()
                                && widgets::button(ui, Kind::Secondary, None, "Bỏ lọc", 28.0).clicked()
                            {
                                self.search_filters.date_range = None;
                                self.date_range_error = None;
                                changed = true;
                                ui.close();
                            }
                        });
                    });

                // Clear all active chips at once.
                if !self.search_filters.is_empty()
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Xóa bộ lọc").size(12.5).color(p.brand_tint_fg))
                                .frame(false),
                        )
                        .on_hover_text("Bỏ tất cả bộ lọc tìm kiếm")
                        .clicked()
                {
                    self.search_filters.clear_all();
                    self.from_filter_input.clear();
                    self.date_range_error = None;
                    changed = true;
                }
            });
            if !self.search_notices.is_empty() {
                ui.add_space(6.0);
                widgets::banner(ui, Tone::Wait, Some(Icon::Info), |ui| {
                    for note in &self.search_notices {
                        ui.add(egui::Label::new(RichText::new(note).small()).wrap());
                    }
                });
            }
        });
        changed
    }

    /// The left column: "Soạn thư" (with the template menu), the accounts, the folders of the
    /// open account and its labels. Returns `true` when the user chose an action (used to close
    /// the slide-over folder drawer automatically).
    #[allow(clippy::too_many_lines)] // compose button, accounts, folders and labels
    fn sidebar(&mut self, ui: &mut egui::Ui) -> bool {
        let mut kind = None;
        let mut form = None;
        let width = ui.available_width();
        ui.add_enabled_ui(self.account.is_some(), |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::wide_button(ui, Kind::Brand, Some(Icon::Pen), "Soạn thư", 44.0, (width - 50.0).max(80.0))
                    .clicked()
                {
                    kind = Some(DraftKind::New);
                }
                let more = widgets::brand_icon_button(ui, Icon::ChevronDown, "Soạn từ thư mẫu", 44.0);
                egui::Popup::menu(&more).width(280.0).show(|ui| {
                    if widgets::menu_item(ui, Icon::Pen, "Thư trống").clicked() {
                        kind = Some(DraftKind::New);
                    }
                    ui.separator();
                    ui.label(RichText::new("Mẫu cho sinh viên").weak());
                    for t in &self.templates {
                        if widgets::menu_item(ui, Icon::Template, &t.name).clicked() {
                            form = Some(crate::template_fill::TemplateForm::new(t));
                        }
                    }
                    if !self.user_templates.is_empty() {
                        ui.separator();
                        ui.label(RichText::new("Mẫu của tôi").weak());
                        for t in &self.user_templates {
                            let name = if t.subject.is_empty() { "(không tiêu đề)" } else { t.subject.as_str() };
                            if widgets::menu_item(ui, Icon::Template, name).clicked() {
                                kind = Some(DraftKind::FromTemplate { template: t.id });
                            }
                        }
                    }
                });
            });
        });
        let mut acted = false;
        if let Some(kind) = kind {
            self.new_draft(kind);
            acted = true;
        }
        if form.is_some() {
            self.template_form = form;
            acted = true;
        }
        ui.add_space(12.0);

        let mut pick_account = None;
        let mut pick_mailbox = None;
        let mut pick_label = None;
        let mut folder_action = None;
        let mut reconnect = None;
        let now = Instant::now();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for a in &self.accounts {
                let selected = self.account == Some(a.record.id);
                let status = self.sync_display(a.record.id).and_then(|d| texts::sync::sidebar_badge(&d));
                if widgets::account_row(ui, &a.record.address.addr, status, selected).clicked() {
                    pick_account = Some(a.record.id);
                }
                if !selected {
                    continue;
                }
                if sign_in::can_reconnect(a)
                    && let Some(action) = sign_in::reconnect_block(ui, a, self.google_ready, &self.sign_in, now)
                {
                    reconnect = Some((a.record.id, action));
                }
                ui.add_space(4.0);
                for m in &self.mailboxes {
                    let name = folder_name(&m.record);
                    let open = self.mailbox == Some(m.record.id) && self.hits.is_none() && self.label.is_none();
                    let mut row = widgets::nav_row(ui, folder_icon(m.record.role), &name, m.unread, open);
                    if name.chars().count() > 22 {
                        row = row.on_hover_text(&name);
                    }
                    if row.clicked() {
                        pick_mailbox = Some(m.record.id);
                    }
                    row.context_menu(|ui| {
                        if widgets::menu_item(ui, Icon::Plus, "Thư mục con mới…").clicked() {
                            folder_action = Some(FolderAction::New(Some(m.record.id)));
                        }
                        // System folders keep their name and place (the engine refuses anyway).
                        if m.record.role.is_none() {
                            if widgets::menu_item(ui, Icon::Pen, "Đổi tên…").clicked() {
                                folder_action = Some(FolderAction::Rename(m.record.id, m.record.name.clone()));
                            }
                            if widgets::menu_item(ui, Icon::Trash, "Xóa thư mục").clicked() {
                                folder_action = Some(FolderAction::Delete(m.record.id));
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    if ui
                        .add(
                            egui::Button::new((icons::atom(Icon::Plus, 14.0), "Thư mục"))
                                .frame_when_inactive(false)
                                .small(),
                        )
                        .clicked()
                    {
                        folder_action = Some(FolderAction::New(None));
                    }
                });
                if !self.label_names.is_empty() {
                    widgets::section_label(ui, "Nhãn");
                    for (keyword, name) in &self.label_names {
                        let on = self.label.as_ref().is_some_and(|(k, _)| k == keyword);
                        let tip = if on {
                            "Quay lại thư mục đang mở"
                        } else {
                            "Thư có nhãn này trong mọi thư mục"
                        };
                        if widgets::label_row(ui, name, on).on_hover_text(tip).clicked() {
                            pick_label = Some((!on).then(|| (keyword.clone(), name.clone())));
                        }
                    }
                }
                ui.add_space(10.0);
            }
        });
        match reconnect {
            Some((account, ReconnectAction::Start)) => {
                self.start_google(Purpose::Reconnect(account));
                acted = true;
            }
            Some((_, ReconnectAction::Cancel)) => {
                self.cancel_sign_in(None);
                acted = true;
            }
            Some((account, ReconnectAction::EnterPassword)) => {
                if self.account != Some(account) {
                    self.select_account(account);
                }
                self.open_settings();
                if let Some(st) = &mut self.settings {
                    st.tab = crate::settings::Tab::Account;
                }
                acted = true;
            }
            None => {}
        }
        if let Some(a) = pick_account {
            self.select_account(a);
            acted = true;
        }
        if let Some(label) = pick_label {
            self.select_label(label);
            acted = true;
        }
        if let (Some(action), Some(account)) = (folder_action, self.account) {
            acted = true;
            match action {
                FolderAction::New(parent) => {
                    self.folder_dialog = Some(FolderDialog { account, rename: None, parent, name: String::new() });
                }
                FolderAction::Rename(mailbox, name) => {
                    self.folder_dialog = Some(FolderDialog { account, rename: Some(mailbox), parent: None, name });
                }
                FolderAction::Delete(mailbox) => {
                    if self.mailbox == Some(mailbox) {
                        self.mailbox = None;
                    }
                    self.command(Tag::FolderMade, Command::DeleteFolder { account, mailbox });
                }
            }
        }
        if let Some(m) = pick_mailbox {
            self.select_mailbox(m);
            acted = true;
        }
        acted
    }

    /// Bulk action bar shown above the list whenever at least one row is selected.
    fn bulk_action_bar(&self, ui: &mut egui::Ui, count: usize, mark_read: bool) -> (Option<BulkChoice>, bool) {
        let folders: Vec<(MailboxId, String)> =
            self.folder_list().into_iter().filter(|(id, _)| Some(*id) != self.mailbox).collect();
        let labels = self.label_choices();
        let p = Palette::get(ui);
        let mut action = None;
        let mut clear = false;
        egui::Frame::new()
            .fill(p.brand_tint_bg)
            .inner_margin(egui::Margin { left: 12, right: 8, top: 6, bottom: 6 })
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(theme::bold(format!("Đã chọn {count}"), 13.0).color(p.heading));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        if widgets::icon_button(ui, Icon::Close, "Bỏ chọn", 28.0).clicked() {
                            clear = true;
                        }
                        let snooze = widgets::icon_button(ui, Icon::Clock, "Tạm ẩn", 28.0);
                        egui::Popup::menu(&snooze).width(240.0).show(|ui| {
                            let now = self.clock.now_utc();
                            for choice in reading::SnoozeChoice::offered(now) {
                                if ui.button(choice.menu_text(now)).clicked() {
                                    action = Some(BulkChoice::Row(widgets::RowAction::Snooze(choice)));
                                }
                            }
                        });
                        let (read_icon, read_tip) = if mark_read {
                            (Icon::MailOpen, "Đánh dấu đã đọc")
                        } else {
                            (Icon::Mail, "Đánh dấu chưa đọc")
                        };
                        if widgets::icon_button(ui, read_icon, read_tip, 28.0).clicked() {
                            action = Some(BulkChoice::Row(widgets::RowAction::ToggleRead));
                        }
                        if widgets::icon_button(ui, Icon::Trash, "Xóa", 28.0).clicked() {
                            action = Some(BulkChoice::Row(widgets::RowAction::Delete));
                        }
                        if widgets::icon_button(ui, Icon::Archive, "Lưu trữ", 28.0).clicked() {
                            action = Some(BulkChoice::Row(widgets::RowAction::Archive));
                        }
                        if let Some(choice) = bulk_move_and_label(ui, &folders, &labels) {
                            action = Some(choice);
                        }
                    });
                });
            });
        (action, clear)
    }

    /// The middle column: search, the Hộp thư đến tabs or the open label, bulk bar, then the rows.
    #[allow(clippy::too_many_lines)] // search, tabs, open label, bulk bar, hits, grouped/flat rows, paging
    fn list_in(&mut self, ui: &mut egui::Ui, host: ListHost) {
        if self.last_list_host != Some(host) {
            if self.list_scroll_y > 0.0 {
                self.restore_list_scroll = Some(self.list_scroll_y);
            }
            self.last_list_host = Some(host);
        }
        let p = Palette::get(ui);
        let now = self.clock.now_utc();
        let compact = self.density == Density::Compact;
        let first_syncing = self.is_first_syncing();
        let has_server = self.open_mailbox_has_server();
        let mut open_thread = None;
        let mut open_hit = None;
        let mut toggle_check = None;
        let mut row_action: Option<(RowKey, Vec<MessageId>, u64, widgets::RowAction)> = None;
        let mut bulk_action = None;
        let mut clear_selection = false;
        let mut search_server = false;
        let mut fetch_hit = None;
        let mut load_more_clicked = false;
        let mut submit = false;
        let mut typed_changed = false;
        let mut cleared = false;
        egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 12, bottom: 8 }).show(ui, |ui| {
            let (field, clear) = widgets::search_field(ui, &mut self.search, "Tìm thư, người gửi");
            typed_changed = field.changed();
            submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            field.on_hover_text("Gõ không dấu cũng được; kết quả tự cập nhật hoặc nhấn Enter");
            cleared = clear;
        });
        let filter_changed = self.search_filter_bar(ui);
        if cleared {
            self.search.clear();
            self.run_search();
        } else if submit || filter_changed {
            self.run_search();
        } else if typed_changed {
            if self.search.trim().is_empty() && self.search_filters.is_empty() {
                self.clear_search_results();
            } else {
                // Still typing: the server waits for the search this keystroke leads to.
                self.server_search_due = None;
                let due = Instant::now() + SEARCH_DEBOUNCE;
                self.search_pending_at = Some(due);
                ui.ctx().request_repaint_after(SEARCH_DEBOUNCE);
            }
        }
        let searching = self.hits.is_some() || !self.submitted_search.is_empty();
        let inbox_open = self
            .mailboxes
            .iter()
            .any(|m| Some(m.record.id) == self.mailbox && m.record.role == Some(MailboxRole::Inbox));
        if inbox_open && !searching && self.label.is_none() {
            use vietmail_model::Focus;
            let mut changed = false;
            egui::Frame::new().inner_margin(egui::Margin { left: 12, right: 12, top: 0, bottom: 10 }).show(ui, |ui| {
                changed = widgets::segmented(
                    ui,
                    &mut self.focus,
                    &[(Some(Focus::Focused), "Ưu tiên"), (Some(Focus::Other), "Khác"), (None, "Tất cả")],
                );
            });
            if changed {
                self.selected_rows.clear();
                self.load_list();
            }
        }
        if let Some((_, name)) = self.label.clone() {
            let mut close = false;
            egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 12, top: 0, bottom: 8 }).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Mọi thư mục có nhãn").size(13.0).color(p.muted_fg));
                    widgets::pill(ui, Some(Icon::Tag), &name, Tone::Brand);
                    close = widgets::icon_button(ui, Icon::Close, "Quay lại thư mục đang mở", 24.0).clicked();
                });
            });
            if close {
                self.select_label(None);
            }
        }
        let grouped = !searching && self.conversations;
        let selecting = !self.selected_rows.is_empty();
        let bulk_ids = if selecting { bulk_targets(&self.selected_rows, &self.threads, grouped) } else { Vec::new() };
        let bulk_unread: u64 = if !selecting {
            0
        } else if grouped {
            self.threads.iter().filter(|t| self.selected_rows.contains(&RowKey::Thread(t.id))).map(|t| t.unread).sum()
        } else {
            bulk_ids
                .iter()
                .filter(|id| {
                    self.records.get(id).is_some_and(|r| !r.keywords.iter().any(|k| k.as_str() == Keyword::SEEN))
                })
                .count() as u64
        };
        if selecting {
            let (act, clear) = self.bulk_action_bar(ui, self.selected_rows.len(), toggle_read_target(bulk_unread));
            bulk_action = act;
            clear_selection = clear;
        }
        let scroll_id = ("mail-list", self.account, self.mailbox, self.label.as_ref().map(|(k, _)| k.clone()), searching);
        let mut area = egui::ScrollArea::vertical().id_salt(scroll_id).auto_shrink([false, false]);
        if let Some(y) = self.restore_list_scroll.take() {
            area = area.vertical_scroll_offset(y);
        }
        let scroll = area.show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(hits) = &self.hits {
                let visible_hits: Vec<&MessageRecord> =
                    hits.iter().filter(|m| !self.hidden_drafts.contains(&m.id)).collect();
                egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 12, top: 0, bottom: 8 }).show(
                    ui,
                    |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} kết quả cho \u{201c}{}\u{201d}",
                                visible_hits.len(),
                                self.submitted_search
                            ))
                            .size(13.0)
                            .color(p.muted_fg),
                        );
                    },
                );
                for m in visible_hits {
                    let s = MessageSummary::of(m);
                    let date = texts::short_date(s.at, now);
                    let key = RowKey::Message(m.id);
                    let row = widgets::MailRow {
                        who: reading::sender_name(&s.from),
                        avatar: &s.from,
                        subject: &s.subject,
                        snippet: "",
                        date: &date,
                        unread: !s.seen,
                        pinned: s.pinned,
                        flagged: s.flagged,
                        important: s.important,
                        junk: s.junk,
                        count: 1,
                        selected: self.open == [m.id],
                        compact,
                        hover_actions: true,
                        checked: Some(self.selected_rows.contains(&key)),
                        selecting,
                    };
                    let res = ui.push_id(key, |ui| row.show(ui)).inner;
                    if res.toggled_check {
                        toggle_check = Some(key);
                    } else if let Some(act) = res.action {
                        row_action = Some((key, vec![m.id], u64::from(!s.seen), act));
                    } else if res.clicked {
                        open_hit = Some(m.id);
                    }
                }
                let account_offline = self.account.is_some_and(|a| self.is_account_offline(a));
                let can_retry_server = self.account.is_some_and(|a| {
                    self.accounts.iter().any(|v| v.record.id == a && v.status != AccountStatus::Offline)
                });
                egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    match &self.server_search {
                        ServerSearchState::Offline { reason } => {
                            let text = reason.as_deref().unwrap_or(
                                "Ngoại tuyến: chỉ có kết quả trên máy, chưa tìm trên máy chủ.",
                            );
                            ui.add(egui::Label::new(RichText::new(text).color(p.muted_fg)).wrap());
                            if can_retry_server
                                && ui.small_button((icons::atom(Icon::Refresh, 14.0), "Thử tìm trên máy chủ")).clicked()
                            {
                                search_server = true;
                            }
                        }
                        ServerSearchState::Idle if account_offline => {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        "Ngoại tuyến: chỉ có kết quả trên máy, chưa tìm trên máy chủ.",
                                    )
                                    .color(p.muted_fg),
                                )
                                .wrap(),
                            );
                        }
                        ServerSearchState::Idle => {
                            let ask = ui.button((icons::atom(Icon::Globe, 16.0), "Tìm thêm trên máy chủ"));
                            if ask.on_hover_text("Thư cũ hơn khoảng đồng bộ trên máy này").clicked() {
                                search_server = true;
                            }
                        }
                        ServerSearchState::Loading => {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(RichText::new("Đang tìm thêm trên máy chủ…").color(p.muted_fg));
                            });
                        }
                        ServerSearchState::Failed(msg) => {
                            ui.add(egui::Label::new(RichText::new(msg).color(p.danger)).wrap());
                            if can_retry_server
                                && ui.small_button((icons::atom(Icon::Refresh, 14.0), "Thử lại")).clicked()
                            {
                                search_server = true;
                            }
                        }
                        ServerSearchState::Loaded(server) if server.is_empty() => {
                            ui.label(RichText::new("Máy chủ không có thêm kết quả.").color(p.muted_fg));
                        }
                        ServerSearchState::Loaded(server) => {
                            ui.label(
                                RichText::new(format!("Thêm {} thư trên máy chủ:", server.len())).color(p.muted_fg),
                            );
                            for hit in server {
                                ui.horizontal_wrapped(|ui| {
                                    icons::show(ui, Icon::Mail, 16.0, p.muted_fg);
                                    ui.label(format!(
                                        "{} · {} KB",
                                        texts::short_date(hit.received_at, now),
                                        hit.size.div_ceil(1024)
                                    ));
                                    if ui.small_button((icons::atom(Icon::Download, 14.0), "Tải về và mở")).clicked()
                                    {
                                        fetch_hit = Some(hit.clone());
                                    }
                                });
                            }
                        }
                    }
                });
                return;
            }
            if !self.submitted_search.is_empty() {
                ui.add_space(32.0);
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(6.0);
                    ui.label(RichText::new("Đang tìm thư…").color(p.muted_fg));
                });
                return;
            }
            let visible_threads: Vec<&ThreadView> = self
                .threads
                .iter()
                .filter(|t| t.messages.is_empty() || t.messages.iter().any(|id| !self.hidden_drafts.contains(id)))
                .collect();
            if visible_threads.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    if first_syncing && self.label.is_none() {
                        ui.spinner();
                        ui.add_space(6.0);
                        ui.label(RichText::new("Đang tải thư…").color(p.muted_fg));
                    } else {
                        icons::show(ui, Icon::Inbox, 32.0, p.muted_fg);
                        let text =
                            if self.label.is_some() { "Không có thư mang nhãn này." } else { "Không có thư." };
                        ui.label(RichText::new(text).color(p.muted_fg));
                    }
                });
            } else if self.conversations {
                for t in visible_threads {
                    let name = |a: &vietmail_core_types::EmailAddress| {
                        a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.addr.clone())
                    };
                    let who = t.participants.iter().map(name).collect::<Vec<_>>().join(", ");
                    let first = t.participants.first().map(name).unwrap_or_default();
                    let date = texts::short_date(t.latest_at, now);
                    let key = RowKey::Thread(t.id);
                    let row = widgets::MailRow {
                        who: &who,
                        avatar: &first,
                        subject: if t.subject.is_empty() { "(không có tiêu đề)" } else { &t.subject },
                        snippet: &t.snippet,
                        date: &date,
                        unread: t.unread > 0,
                        pinned: t.pinned,
                        flagged: t.flagged,
                        important: t.important,
                        junk: t.junk,
                        count: usize::try_from(t.total).unwrap_or(usize::MAX),
                        selected: self.selected_thread == Some(t.id),
                        compact,
                        hover_actions: true,
                        checked: Some(self.selected_rows.contains(&key)),
                        selecting,
                    };
                    let res = ui.push_id(key, |ui| row.show(ui)).inner;
                    if res.toggled_check {
                        toggle_check = Some(key);
                    } else if let Some(act) = res.action {
                        row_action = Some((key, t.messages.clone(), t.unread, act));
                    } else if res.clicked {
                        open_thread = Some((t.id, t.messages.clone()));
                    }
                }
            } else {
                let mut flat_ids = flatten(&self.threads, &self.records, self.sort);
                flat_ids.retain(|id| !self.hidden_drafts.contains(id));
                if self.pinned_first {
                    flat_ids.sort_by_key(|id| {
                        !self.records.get(id).is_some_and(|r| r.keywords.iter().any(|k| k.as_str() == Keyword::PINNED))
                    });
                }
                for id in flat_ids {
                    let key = RowKey::Message(id);
                    let res = if let Some(record) = self.records.get(&id) {
                        let s = MessageSummary::of(record);
                        let date = texts::short_date(s.at, now);
                        let row = widgets::MailRow {
                            who: reading::sender_name(&s.from),
                            avatar: &s.from,
                            subject: &s.subject,
                            snippet: "",
                            date: &date,
                            unread: !s.seen,
                            pinned: s.pinned,
                            flagged: s.flagged,
                            important: s.important,
                            junk: s.junk,
                            count: 1,
                            selected: self.open == [id],
                            compact,
                            hover_actions: true,
                            checked: Some(self.selected_rows.contains(&key)),
                            selecting,
                        };
                        let r = ui.push_id(key, |ui| row.show(ui)).inner;
                        (r, u64::from(!s.seen))
                    } else if let Some(t) = self.threads.iter().find(|t| t.messages.contains(&id)) {
                        let name = |a: &vietmail_core_types::EmailAddress| {
                            a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.addr.clone())
                        };
                        let first = t.participants.first().map(name).unwrap_or_default();
                        let date = texts::short_date(t.latest_at, now);
                        let row = widgets::MailRow {
                            who: &first,
                            avatar: &first,
                            subject: if t.subject.is_empty() { "(không có tiêu đề)" } else { &t.subject },
                            snippet: "",
                            date: &date,
                            unread: t.unread > 0,
                            pinned: t.pinned,
                            flagged: t.flagged,
                            important: t.important,
                            junk: t.junk,
                            count: 1,
                            selected: self.open == [id],
                            compact,
                            hover_actions: true,
                            checked: Some(self.selected_rows.contains(&key)),
                            selecting,
                        };
                        let r = ui.push_id(key, |ui| row.show(ui)).inner;
                        (r, u64::from(t.unread > 0))
                    } else {
                        continue;
                    };
                    let (r, unread) = res;
                    if r.toggled_check {
                        toggle_check = Some(key);
                    } else if let Some(act) = r.action {
                        row_action = Some((key, vec![id], unread, act));
                    } else if r.clicked {
                        open_hit = Some(id);
                    }
                }
            }
            if self.label.is_none() && has_server && !first_syncing && !self.paging.exhausted {
                if self.paging.in_flight {
                    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Đang tải thư cũ hơn…").size(theme::SIZE_SMALL).color(p.muted_fg),
                            );
                        });
                    });
                } else if self.sort != ThreadSort::DateDesc {
                    egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            if ui.button("Tải thêm thư cũ hơn").clicked() {
                                load_more_clicked = true;
                            }
                        });
                    });
                }
            }
        });

        self.list_scroll_y = scroll.state.clamped_offset().y;
        let at_bottom = scroll.state.clamped_offset().y + scroll.inner_rect.height()
            >= scroll.content_size.y - SCROLL_LOAD_THRESHOLD;
        if at_bottom && !self.paging.was_at_bottom {
            self.paging.armed = true;
        }
        self.paging.was_at_bottom = at_bottom;

        if let (Some(account), Some(mailbox)) = (self.account, self.mailbox) {
            if load_more_clicked && !self.paging.in_flight && !self.paging.exhausted && has_server && !first_syncing {
                if self.threads.len() >= self.paging.local_limit {
                    self.paging.local_limit = self.paging.local_limit.saturating_add(LOCAL_LIMIT_STEP);
                    self.paging.armed = false;
                    self.paging.growing_local = true;
                    self.load_list();
                } else {
                    self.start_load_older(account, mailbox, LOAD_OLDER_PAGE);
                }
            } else if self.paging.retry_after.is_none_or(|t| Instant::now() >= t) {
                let ctx = PagingContext {
                    searching,
                    label_view: self.label.is_some(),
                    sort: self.sort,
                    has_server,
                    first_syncing,
                };
                match next_page(&self.paging, at_bottom, self.threads.len(), ctx) {
                    PageStep::None => {}
                    PageStep::GrowLocal => {
                        self.paging.local_limit = self.paging.local_limit.saturating_add(LOCAL_LIMIT_STEP);
                        self.paging.armed = false;
                        self.paging.growing_local = true;
                        self.load_list();
                    }
                    PageStep::LoadOlder { page_size } => self.start_load_older(account, mailbox, page_size),
                }
            }
        }

        if clear_selection {
            self.selected_rows.clear();
        }
        if let Some(key) = toggle_check
            && !self.selected_rows.remove(&key)
        {
            self.selected_rows.insert(key);
        }
        if let Some(account) = self.account {
            if let Some(act) = bulk_action {
                self.selected_rows.clear();
                match act {
                    BulkChoice::Row(widgets::RowAction::Archive) => self.archive_messages(account, bulk_ids),
                    BulkChoice::Row(widgets::RowAction::Delete) => self.delete_messages(account, bulk_ids),
                    BulkChoice::Row(widgets::RowAction::ToggleRead) => {
                        self.set_messages_read(account, bulk_ids, toggle_read_target(bulk_unread));
                    }
                    BulkChoice::Row(widgets::RowAction::Snooze(choice)) => {
                        self.snooze_messages(account, bulk_ids, choice);
                    }
                    BulkChoice::MoveTo(mailbox) => self.move_messages(account, bulk_ids, mailbox),
                    BulkChoice::Label(label) => self.label_messages(account, bulk_ids, label),
                }
            }
            if let Some((key, ids, unread, act)) = row_action {
                self.apply_row_action(account, key, ids, unread, act);
            }
            if let Some((id, messages)) = open_thread {
                self.open_list_row(account, Some(id), messages);
            }
            if let Some(id) = open_hit {
                self.open_list_row(account, None, vec![id]);
            }
            if search_server {
                self.run_server_search();
            }
            if let Some(hit) = fetch_hit {
                self.command(
                    Tag::ServerOpened { account, revision: self.search_revision },
                    Command::OpenServerHit { account, hit },
                );
            }
        }
    }

    /// The right column: the action bar (on the newest message), the subject, each message of
    /// the conversation, and the quick reply box at the bottom.
    #[cfg_attr(not(test), allow(dead_code))]
    fn reading_pane(&mut self, ui: &mut egui::Ui) {
        self.reading_pane_in(ui, ReadingHost::Central, self.pane == Pane::Off);
    }

    fn reading_pane_in(&mut self, ui: &mut egui::Ui, host: ReadingHost, show_back: bool) {
        if self.last_reading_host != Some(host) {
            if self.reading_scroll_y > 0.0 {
                self.restore_reading_scroll = Some(self.reading_scroll_y);
            }
            self.last_reading_host = Some(host);
        }
        let p = Palette::get(ui);
        let latest = self.open.iter().rev().find_map(|id| self.records.get(id)).cloned();
        let Some(latest) = latest else {
            ui.add_space((ui.available_height() / 2.0 - 40.0).max(0.0));
            ui.vertical_centered(|ui| {
                icons::show(ui, Icon::Mail, 40.0, p.muted_fg);
                ui.label(RichText::new("Chọn một thư để đọc.").color(p.muted_fg));
            });
            return;
        };
        let mut intent = None;
        let mut back = false;
        let folders = self.folder_list();
        let head = MessageSummary::of(&latest);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if show_back
                && widgets::button(ui, Kind::Secondary, Some(Icon::ArrowLeft), "Quay lại", 32.0)
                    .on_hover_text("Quay lại danh sách")
                    .clicked()
            {
                back = true;
            }
            let view = self.views.get(&head.id).and_then(|v| v.as_ref().ok());
            let context = self.read_context(&latest, &folders);
            if let Some(i) = reading::action_bar(ui, &head, view, &context) {
                intent = Some(i);
            }
        });
        if back {
            if self.pane == Pane::Off {
                self.close_reader();
            } else {
                // Keep the open message, selection and any inline reply intact so widening the
                // window immediately restores them.
                self.single_column_reading = false;
            }
            return;
        }
        // A saved draft (also one saved before a restart) opens again in the compose window.
        let draft =
            self.open.iter().rev().filter_map(|id| self.records.get(id)).find(|r| self.is_draft(r)).map(|r| r.id);
        if let Some(message) = draft {
            ui.add_space(8.0);
            let edit = widgets::banner(ui, Tone::Info, Some(Icon::Drafts), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(texts::compose::DRAFT_NOTE);
                    widgets::button(ui, Kind::Primary, Some(Icon::Pen), texts::compose::EDIT, 30.0).clicked()
                })
                .inner
            });
            if edit {
                self.edit_saved_draft(message);
            }
        }
        ui.add_space(8.0);
        let is_draft_thread = self.is_draft(&latest);
        let width = ui.available_width();
        let room = (ui.available_height() - 8.0).max(80.0);
        let mut ai_action = None;
        let mut inline_open = true;
        let mut inline_intent = None;
        let active_inline = self
            .compose
            .as_ref()
            .filter(|c| !c.closing)
            .and_then(|c| c.inline)
            .filter(|t| self.inline_target_valid(*t));
        let pending_inline = self.pending_inline.filter(|t| self.inline_target_valid(*t));
        let templates = if active_inline.is_some() { self.template_choices() } else { Vec::new() };
        let senders: Vec<(AccountId, String)> = if active_inline.is_some() {
            self.accounts.iter().map(|a| (a.record.id, a.record.address.addr.clone())).collect()
        } else {
            Vec::new()
        };
        let cloud_upload = active_inline.is_some_and(|t| {
            self.accounts
                .iter()
                .find(|a| a.record.id == t.account)
                .is_some_and(|a| a.record.capabilities.cloud_upload_limit.is_some())
        });
        let now = self.clock.now_utc();
        let dragging_files = ui.ctx().input(|i| !i.raw.hovered_files.is_empty());
        let open_ids = self.open.clone();
        let mut read_scroll =
            egui::ScrollArea::vertical().id_salt(("reading-pane", &open_ids)).max_height(room).auto_shrink([false, false]);
        if let Some(y) = self.restore_reading_scroll.take() {
            read_scroll = read_scroll.vertical_scroll_offset(y);
        }
        let read_out = read_scroll.show(ui, |ui| {
            // Long words (addresses, links) must wrap, never widen the pane past the window.
            ui.set_max_width(width);
            ui.add(egui::Label::new(theme::bold(&head.subject, theme::SIZE_SUBJECT).color(p.heading)).wrap());
            ui.add_space(12.0);
            ai_action = self.ai_panel.card(ui);
            let several = open_ids.len() > 1;
            for id in &open_ids {
                let Some(record) = self.records.get(id).cloned() else { continue };
                let summary = MessageSummary::of(&record);
                let context = self.read_context(&record, &folders);
                if let Some(i) =
                    reading::message(ui, &summary, self.views.get(id), self.files.get(id), &context, several)
                {
                    intent = Some(i);
                }
                if active_inline.is_some_and(|t| t.message == *id)
                    && let Some(compose) = &mut self.compose
                {
                    ui.add_space(10.0);
                    let env = crate::compose::ComposeEnv {
                        accounts: &senders,
                        templates: &templates,
                        now,
                        dictation: self.speech.dictation.as_ref().filter(|s| s.draft == compose.draft),
                        dictation_unavailable: self.speech.no_recognizer,
                        cloud_upload,
                        dragging_files,
                    };
                    inline_intent = compose.show_inline(ui, &mut inline_open, &env);
                } else if pending_inline.is_some_and(|t| t.message == *id) {
                    ui.add_space(10.0);
                    widgets::card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(texts::compose::OPENING_INLINE).color(p.muted_fg));
                        });
                    });
                }
                ui.add_space(16.0);
            }
            if !is_draft_thread && active_inline.is_none() && pending_inline.is_none() {
                if let Some(i) = reading::reply_strip(ui, head.id) {
                    intent = Some(i);
                }
                ui.add_space(12.0);
            }
        });
        self.reading_scroll_y = read_out.state.clamped_offset().y;
        if !inline_open {
            self.close_compose();
        } else if let Some(ci) = inline_intent {
            self.on_compose_intent(ci);
        }
        if let Some(action) = ai_action {
            self.on_ai_panel(action);
        }
        if let Some((message, i)) = intent {
            self.on_read_intent(message, i);
        }
    }

    fn snoozed_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_snoozed;
        let mut wake = None;
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 24.0).clamp(280.0, 480.0);
        let max_h = (screen.height() - 48.0).clamp(180.0, 360.0);
        egui::Window::new("Thư tạm ẩn")
            .open(&mut open)
            .constrain_to(screen.shrink(8.0))
            .default_size([max_w, max_h.min(240.0)])
            .max_size([max_w, max_h])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    if self.snoozed.is_empty() {
                        ui.label(RichText::new("Không có thư nào đang tạm ẩn.").weak());
                    }
                    for item in &self.snoozed {
                        ui.horizontal_wrapped(|ui| {
                            let subject = if item.message.subject.is_empty() {
                                "(không tiêu đề)"
                            } else {
                                item.message.subject.as_str()
                            };
                            ui.label(RichText::new(subject).strong());
                            ui.label(RichText::new(format!("hiện lại {}", texts::date_time(item.wake_at))).weak());
                            if ui.small_button("Hiện lại ngay").clicked() {
                                wake = Some(item.message.id);
                            }
                        });
                        ui.separator();
                    }
                });
            });
        self.show_snoozed = open;
        if let (Some(message), Some(account)) = (wake, self.account) {
            self.changed("Thư đã trở lại Hộp thư đến.", None, Command::Unsnooze { account, message });
        }
    }

    /// The danger band over everything while mail is forwarded outside the organisation.
    fn forwarding_banner(&mut self, ui: &mut egui::Ui) {
        let mut act = None;
        for alert in &self.alerts {
            let source = match alert.source {
                ForwardingSource::LocalRule => "bộ lọc trong VietMail",
                ForwardingSource::ServerSieve => "quy tắc trên máy chủ (không do VietMail tạo)",
            };
            widgets::banner(ui, Tone::Bad, Some(Icon::ShieldAlert), |ui| {
                ui.label(theme::bold(
                    format!(
                        "Thư của bạn đang tự động chuyển tiếp ra ngoài tổ chức tới {} — {source}.",
                        alert.target_address
                    ),
                    theme::SIZE_BODY,
                ));
                ui.horizontal(|ui| {
                    if widgets::button(ui, Kind::Danger, None, "Tắt chuyển tiếp", 30.0).clicked() {
                        act = Some((alert.target_address.clone(), false));
                    }
                    if widgets::button(ui, Kind::Secondary, None, "Tôi đã đặt, giữ nguyên", 30.0).clicked() {
                        act = Some((alert.target_address.clone(), true));
                    }
                });
            });
        }
        if let (Some((target, keep)), Some(account)) = (act, self.account) {
            self.alerts.retain(|a| a.target_address != target);
            if keep {
                self.changed("Đã xác nhận chuyển tiếp.", None, Command::ConfirmForwarding { account, target });
            } else {
                self.changed("Đã tắt chuyển tiếp.", None, Command::DisableForwarding { account, target });
            }
        }
    }

    /// "Xóa" from the reading pane: into Thùng rác with "Hoàn tác", or for good after one
    /// confirmation ([`delete_plan`]).
    fn delete_messages(&mut self, account: AccountId, ids: Vec<MessageId>) {
        let trash = self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id);
        match delete_plan(self.mailbox, trash) {
            DeletePlan::MoveToTrash(trash) => self.trash_messages(account, ids, trash),
            DeletePlan::Permanent => self.pending_purge = Some((account, ids)),
        }
    }

    /// Moves each message from the folder it is seen in (the open one, else its first) into
    /// `to`, skipping those already there. Returns what moved, for "Hoàn tác".
    fn move_out(&mut self, account: AccountId, ids: Vec<MessageId>, to: MailboxId) -> Vec<FolderMove> {
        let mut moves = Vec::new();
        for message in ids {
            let from = self.records.get(&message).and_then(|r| {
                self.mailbox.filter(|m| r.mailboxes.contains(m)).or_else(|| r.mailboxes.first().copied())
            });
            self.remove_from_reader(message);
            let Some(from) = from.or(self.mailbox).filter(|from| *from != to) else { continue };
            self.changed("", None, Command::MoveMessage { account, message, from, to });
            moves.push(FolderMove { message, from, to });
        }
        moves
    }

    /// A toast offering "Hoàn tác" for the usual few seconds.
    fn undo_toast(&mut self, text: String, undo: UndoAction) {
        self.toasts.push(Toast {
            text,
            error: false,
            until: Instant::now() + Duration::from_secs(u64::from(outbox::undo_send_seconds())),
            undo: Some(undo),
            sending: None,
            detail: None,
            show_detail: false,
        });
    }

    /// Moves `ids` into `trash`, then offers "Hoàn tác" for a few seconds.
    fn trash_messages(&mut self, account: AccountId, ids: Vec<MessageId>, trash: MailboxId) {
        let moves = self.move_out(account, ids, trash);
        let text = match moves.len() {
            0 => return,
            1 => "Đã chuyển thư vào Thùng rác.".to_owned(),
            n => format!("Đã chuyển {n} thư vào Thùng rác."),
        };
        self.undo_toast(text, UndoAction::Trash { account, moves });
    }

    /// "Di chuyển" on selected messages: into `to`, with "Hoàn tác".
    fn move_messages(&mut self, account: AccountId, ids: Vec<MessageId>, to: MailboxId) {
        let name = self.mailboxes.iter().find(|m| m.record.id == to).map(|m| folder_name(&m.record)).unwrap_or_default();
        let moves = self.move_out(account, ids, to);
        let text = match moves.len() {
            0 => return,
            1 => format!("Đã chuyển thư tới {name}."),
            n => format!("Đã chuyển {n} thư tới {name}."),
        };
        self.undo_toast(text, UndoAction::Move { account, moves });
    }

    /// Puts trashed or moved messages back where they were.
    fn undo_trash(&mut self, action: &UndoAction) {
        let (UndoAction::Trash { account, moves } | UndoAction::Move { account, moves }) = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        for m in moves {
            self.changed("", None, Command::MoveMessage { account: *account, message: m.message, from: m.to, to: m.from });
        }
        self.toast("Đã hoàn tác.", false);
    }

    /// Whether the message already carries the label `name` (an IMAP keyword or, on Gmail and
    /// JMAP, a plain folder of that name).
    fn has_label(&self, message: MessageId, name: &str) -> bool {
        let Some(record) = self.records.get(&message) else { return false };
        let keyword = self.label_names.iter().any(|(kw, n)| n == name && record.keywords.iter().any(|k| k.as_str() == kw));
        keyword
            || self
                .mailboxes
                .iter()
                .any(|m| m.record.role.is_none() && m.record.name == name && record.mailboxes.contains(&m.record.id))
    }

    /// The labels the bulk "Gắn nhãn" menu offers: the account's named labels and, where labels
    /// are folders (Gmail, JMAP), its plain folders.
    fn label_choices(&self) -> Vec<String> {
        let folder_labels = self.account.and_then(|a| self.accounts.iter().find(|v| v.record.id == a)).is_some_and(|v| {
            v.record.capabilities.label_model != vietmail_core_types::LabelModel::ImapKeywords
        });
        let mut names: Vec<String> = self.label_names.iter().map(|(_, n)| n.clone()).collect();
        if folder_labels {
            names.extend(self.mailboxes.iter().filter(|m| m.record.role.is_none()).map(|m| m.record.name.clone()));
        }
        names.sort();
        names.dedup();
        names
    }

    /// "Gắn nhãn" on selected messages; "Hoàn tác" takes the label off those that lacked it.
    fn label_messages(&mut self, account: AccountId, ids: Vec<MessageId>, label: String) {
        let label = label.trim().to_owned();
        if label.is_empty() || ids.is_empty() {
            return;
        }
        let messages: Vec<MessageId> = ids.into_iter().filter(|m| !self.has_label(*m, &label)).collect();
        if messages.is_empty() {
            self.toast(format!("Các thư đã chọn đều đã có nhãn {label}."), false);
            return;
        }
        for &message in &messages {
            self.changed("", None, Command::AddLabel { account, message, label: label.clone() });
        }
        let text = match messages.len() {
            1 => format!("Đã gắn nhãn {label}."),
            n => format!("Đã gắn nhãn {label} cho {n} thư."),
        };
        self.undo_toast(text, UndoAction::Label { account, label, messages });
    }

    /// Takes a bulk label back off the messages it was put on.
    fn undo_label(&mut self, action: &UndoAction) {
        let UndoAction::Label { account, label, messages } = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        for &message in messages {
            self.changed("", None, Command::RemoveLabel { account: *account, message, label: label.clone() });
        }
        self.toast("Đã hoàn tác.", false);
    }

    /// Archives `ids` and offers a 5-second "Hoàn tác" toast (`Command::UnarchiveMessage`).
    fn archive_messages(&mut self, account: AccountId, mut ids: Vec<MessageId>) {
        // Only what sits in the open folder: archiving takes mail out of Hộp thư đến, never the
        // user's own replies out of Đã gửi (the engine refuses those anyway).
        if let Some(open) = self.mailbox {
            ids.retain(|m| self.records.get(m).is_none_or(|r| r.mailboxes.contains(&open)));
        }
        if ids.is_empty() {
            return;
        }
        let n = ids.len();
        for &message in &ids {
            self.remove_from_reader(message);
            self.changed("", None, Command::ArchiveMessage { account, message });
        }
        let text = if n == 1 { "Đã lưu trữ.".to_owned() } else { format!("Đã lưu trữ {n} thư.") };
        self.toasts.push(Toast {
            text,
            error: false,
            until: Instant::now() + Duration::from_secs(u64::from(outbox::undo_send_seconds())),
            undo: Some(UndoAction::Archive { account, messages: ids }),
            sending: None,
            detail: None,
            show_detail: false,
        });
    }

    /// Puts archived messages back into Hộp thư đến.
    fn undo_archive(&mut self, action: &UndoAction) {
        let UndoAction::Archive { account, messages } = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        for &message in messages {
            self.changed("", None, Command::UnarchiveMessage { account: *account, message });
        }
        self.toast("Đã hoàn tác.", false);
    }

    /// "Báo thư rác" / "Báo lừa đảo": into Thư rác with "Hoàn tác", which puts the message back
    /// in the folders it was in. The report is only that move and the `$junk` flag.
    fn report_message(&mut self, account: AccountId, message: MessageId, kind: ReportKind) {
        let notjunk = Keyword::new(Keyword::NOTJUNK).ok();
        let before = self.records.get(&message).map(|r| {
            (r.mailboxes.iter().copied().collect::<Vec<_>>(), notjunk.as_ref().is_some_and(|k| r.keywords.contains(k)))
        });
        self.remove_from_reader(message);
        self.changed("", None, Command::ReportMessage { account, message, kind });
        let text = match kind {
            ReportKind::Spam => "Đã báo cáo thư rác.",
            ReportKind::Phishing => "Đã báo cáo lừa đảo.",
        };
        match before {
            Some((mailboxes, notjunk)) if !mailboxes.is_empty() => {
                self.undo_toast(text.to_owned(), UndoAction::Report { account, message, mailboxes, notjunk });
            }
            _ => self.toast(text, false),
        }
    }

    /// Takes a report back: the message returns to its folders, `$junk` off.
    fn undo_report(&mut self, action: &UndoAction) {
        let UndoAction::Report { account, message, mailboxes, notjunk } = action else { return };
        self.toasts.retain(|t| t.undo.as_ref() != Some(action));
        let (account, message, mailboxes, notjunk) = (*account, *message, mailboxes.clone(), *notjunk);
        self.changed("", None, Command::UnreportMessage { account, message, mailboxes, notjunk });
        self.toast("Đã hoàn tác.", false);
    }

    /// Marks `ids` as read (`read = true`) or unread (`read = false`) with one combined toast.
    fn set_messages_read(&mut self, account: AccountId, ids: Vec<MessageId>, read: bool) {
        if ids.is_empty() {
            return;
        }
        if let Ok(seen) = Keyword::new(Keyword::SEEN) {
            for message in ids {
                self.changed("", None, Command::SetKeyword { account, message, keyword: seen.clone(), set: read });
            }
            self.toast(if read { "Đã đánh dấu đã đọc." } else { "Đã đánh dấu chưa đọc." }, false);
        }
    }

    /// Snoozes `ids` until `choice.wake_at(now)` with one combined toast; "Chọn ngày giờ…"
    /// first asks for the time.
    fn snooze_messages(&mut self, account: AccountId, ids: Vec<MessageId>, choice: reading::SnoozeChoice) {
        if ids.is_empty() {
            return;
        }
        if choice == reading::SnoozeChoice::Custom {
            let picker = crate::compose::Picker::starting(self.clock.now_utc());
            self.snooze_pick = Some(SnoozePick { account, messages: ids, picker, error: None });
            return;
        }
        let n = ids.len();
        let wake_at = choice.wake_at(self.clock.now_utc());
        for message in ids {
            self.remove_from_reader(message);
            self.changed("", None, Command::Snooze { account, message, wake_at });
        }
        let when = texts::date_time(wake_at);
        let text = if n == 1 { format!("Đã tạm ẩn đến {when}.") } else { format!("Đã tạm ẩn {n} thư đến {when}.") };
        self.toast(text, false);
    }

    /// Applies a hover-icon action from one list row.
    fn apply_row_action(
        &mut self,
        account: AccountId,
        key: RowKey,
        ids: Vec<MessageId>,
        unread: u64,
        action: widgets::RowAction,
    ) {
        match action {
            widgets::RowAction::Archive => {
                self.selected_rows.remove(&key);
                self.archive_messages(account, ids);
            }
            widgets::RowAction::Delete => {
                self.selected_rows.remove(&key);
                self.delete_messages(account, ids);
            }
            widgets::RowAction::ToggleRead => {
                self.set_messages_read(account, ids, toggle_read_target(unread));
            }
            widgets::RowAction::Snooze(choice) => {
                self.selected_rows.remove(&key);
                self.snooze_messages(account, ids, choice);
            }
        }
    }

    /// "Xóa vĩnh viễn?": asked once, since Thùng rác has nothing to restore from afterwards.
    fn purge_dialog(&mut self, ctx: &egui::Context) {
        let Some((account, ids)) = self.pending_purge.clone() else { return };
        let mut decision = None;
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 24.0).clamp(260.0, 420.0);
        egui::Window::new("Xóa vĩnh viễn?")
            .collapsible(false)
            .resizable(false)
            .constrain_to(screen.shrink(8.0))
            .max_width(max_w)
            .show(ctx, |ui| {
                ui.add(
                    egui::Label::new(if ids.len() == 1 {
                        "Thư sẽ bị xóa vĩnh viễn và không thể khôi phục.".to_owned()
                    } else {
                        format!("{} thư sẽ bị xóa vĩnh viễn và không thể khôi phục.", ids.len())
                    })
                    .wrap(),
                );
                ui.horizontal_wrapped(|ui| {
                    if widgets::button(ui, Kind::Danger, Some(Icon::Trash), "Xóa vĩnh viễn", 32.0).clicked() {
                        decision = Some(true);
                    }
                    if widgets::button(ui, Kind::Secondary, None, "Hủy", 32.0).clicked() {
                        decision = Some(false);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_purge = None;
                let n = ids.len();
                for message in ids {
                    self.remove_from_reader(message);
                    self.changed("", None, Command::DeleteMessage { account, message });
                }
                self.toast(if n == 1 { "Đã xóa vĩnh viễn thư.".to_owned() } else { format!("Đã xóa vĩnh viễn {n} thư.") }, false);
            }
            Some(false) => self.pending_purge = None,
            None => {}
        }
    }

    /// "Tạm ẩn › Chọn ngày giờ…": the send-later calendar, confirmed with "Tạm ẩn".
    fn snooze_pick_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut pick) = self.snooze_pick.take() else { return };
        let now = self.clock.now_utc();
        let mut open = true;
        let mut chosen = None;
        let mut cancel = false;
        egui::Window::new("Tạm ẩn đến…")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .constrain_to(ctx.content_rect().shrink(8.0))
            .show(ctx, |ui| {
                if let Some(confirm) = crate::compose::calendar(ui, &mut pick.picker, now, "Tạm ẩn") {
                    let picker = pick.picker;
                    let at = crate::send_later::at_local(picker.year, picker.month, picker.day, picker.hour, picker.minute);
                    pick.error = at.and_then(|at| crate::send_later::validate_pick(at, now));
                    if confirm && pick.error.is_none() {
                        chosen = at;
                    }
                }
                if let Some(err) = pick.error {
                    ui.label(RichText::new(err).color(Palette::get(ui).danger).small());
                }
                if widgets::button(ui, Kind::Secondary, None, "Hủy", 30.0).clicked() {
                    cancel = true;
                }
            });
        match chosen {
            Some(at) => {
                let SnoozePick { account, messages, .. } = pick;
                self.selected_rows.clear();
                self.snooze_messages(account, messages, reading::SnoozeChoice::At(at));
            }
            None if open && !cancel => self.snooze_pick = Some(pick),
            None => {}
        }
    }

    fn undo_send(&mut self, target: UndoTarget) {
        self.toasts.retain(|t| t.undo != Some(UndoAction::Send(target)));
        self.outbox_tracker.note_user_removed(target.item);
        self.command(
            Tag::Undone { account: target.account, draft: target.draft },
            Command::UndoSend { account: target.account, item: target.item },
        );
    }

    fn open_sent_folder(&mut self, account: AccountId) {
        self.show_outbox = false;
        if self.account == Some(account)
            && let Some(sent) =
                self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Sent)).map(|m| m.record.id)
        {
            self.open_sent_for = None;
            self.select_mailbox(sent);
        } else {
            self.open_sent_for = Some(account);
            if self.account == Some(account) {
                self.query(Tag::Mailboxes(account), Query::Mailboxes { account });
            } else {
                self.select_account(account);
            }
        }
    }

    fn on_uncertain_action(&mut self, action: UncertainAction) {
        let Some(effect) = self.uncertain_sends.apply_action(action) else { return };
        match effect {
            UncertainEffect::OpenSent { account } => self.open_sent_folder(account),
            UncertainEffect::Resolve { account, item, resolution } => {
                let toast = match resolution {
                    ReviewResolution::SendAgain => {
                        let subject = self.outbox_tracker.subject(item).map(str::to_owned);
                        self.outbox_tracker.note_manual_retry(account, item, subject);
                        "Đang gửi lại…".to_owned()
                    }
                    ReviewResolution::Discard => {
                        self.outbox_tracker.note_user_removed(item);
                        "Đã bỏ thư khỏi hộp thư đi.".to_owned()
                    }
                    ReviewResolution::Delivered => {
                        self.outbox_tracker.note_user_removed(item);
                        "Đã ghi nhận.".to_owned()
                    }
                };
                self.command(
                    Tag::ResolveReview { account, item, toast },
                    Command::ResolveReview { account, item, resolution },
                );
            }
        }
    }

    fn outbox_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_outbox;
        let mut act = None;
        let mut uncertain_act = None;
        let now = self.clock.now_utc();
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 24.0).clamp(280.0, 520.0);
        let max_h = (screen.height() - 48.0).clamp(180.0, 380.0);
        egui::Window::new("Hộp thư đi")
            .open(&mut open)
            .constrain_to(screen.shrink(8.0))
            .default_size([max_w, max_h.min(260.0)])
            .max_size([max_w, max_h])
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, true]).show(ui, |ui| {
                    if self.outbox.is_empty() {
                        ui.label(RichText::new("Không có thư nào đang chờ gửi.").weak());
                    }
                    for item in &self.outbox {
                        ui.horizontal_wrapped(|ui| {
                            let subject = self.draft_subjects.get(&item.draft).map_or("(không tiêu đề)", String::as_str);
                            ui.label(RichText::new(subject).strong());
                            let to = item.recipients.iter().map(|r| r.addr.as_str()).collect::<Vec<_>>().join(", ");
                            ui.label(format!("→ {to}"));
                            ui.label(RichText::new(outbox_state(&item.state)).weak());
                            match &item.state {
                                OutboxState::Pending { .. } if let Some(at) = scheduled_for(item, now) => {
                                    ui.label(format!("hẹn gửi {}", texts::date_time(at)));
                                    if ui.small_button("Hủy hẹn giờ").clicked() {
                                        act = Some((item.id, item.draft, 4));
                                    }
                                }
                                OutboxState::Pending { .. } => {
                                    if ui.small_button("Hoàn tác").clicked() {
                                        act = Some((item.id, item.draft, 0));
                                    }
                                }
                                OutboxState::FailedRetryable { .. } => {
                                    if ui.small_button("Gửi lại").clicked() {
                                        act = Some((item.id, item.draft, 1));
                                    }
                                    if ui.small_button("Về bản nháp").clicked() {
                                        act = Some((item.id, item.draft, 0));
                                    }
                                }
                                OutboxState::UncertainNeedsReview { .. } => {
                                    let Some(account) = self.account else { return };
                                    let resolving = self.uncertain_sends.is_resolving(account, item.id);
                                    ui.add_enabled_ui(!resolving, |ui| {
                                        if ui.small_button(outbox::BTN_RESEND).clicked() {
                                            uncertain_act = Some(UncertainAction::Resend { account, item: item.id });
                                        }
                                        if ui.small_button(outbox::BTN_DISCARD).clicked() {
                                            uncertain_act = Some(UncertainAction::Discard { account, item: item.id });
                                        }
                                    });
                                    if ui.small_button(outbox::BTN_OPEN_SENT).clicked() {
                                        uncertain_act = Some(UncertainAction::OpenSent { account, item: item.id });
                                    }
                                }
                                _ => {}
                            }
                        });
                        ui.separator();
                    }
                });
            });
        self.show_outbox = open;
        if let Some(action) = uncertain_act {
            self.on_uncertain_action(action);
        }
        if let (Some((item, draft, what)), Some(account)) = (act, self.account) {
            match what {
                0 => {
                    self.outbox_tracker.note_user_removed(item);
                    self.command(Tag::Undone { account, draft }, Command::UndoSend { account, item });
                }
                1 => {
                    let subject = self.draft_subjects.get(&draft).cloned();
                    self.outbox_tracker.note_manual_retry(account, item, subject);
                    self.changed("Đang gửi lại…", None, Command::RetrySend { account, item });
                }
                4 => {
                    self.outbox_tracker.note_user_removed(item);
                    self.command(Tag::Undone { account, draft }, Command::CancelScheduled { account, item });
                }
                _ => {}
            }
        }
    }

    /// Asked only for a suspicious link: names where it really goes; "Không mở" comes first.
    fn link_dialog(&mut self, ctx: &egui::Context) {
        let Some((href, risk)) = self.pending_link.clone() else { return };
        let mut decision = None;
        let screen = ctx.content_rect();
        let max_w = (screen.width() - 32.0).clamp(260.0, 420.0);
        egui::Window::new("Liên kết đáng ngờ")
            .collapsible(false)
            .resizable(false)
            .constrain_to(screen.shrink(8.0))
            .max_width(max_w)
            .show(ctx, |ui| {
                ui.set_max_width(max_w - 16.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label("Liên kết này mở tới");
                    ui.label(RichText::new(&risk.actual).strong());
                    match &risk.shown {
                        Some(shown) => ui.label(format!(", không phải {shown} như chữ hiển thị trong thư.")),
                        None => ui.label("."),
                    };
                });
                ui.add(egui::Label::new("Chỉ mở khi bạn tin tưởng người gửi và địa chỉ trên.").wrap());
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if widgets::button(ui, Kind::Primary, None, "Không mở", 32.0).clicked() {
                        decision = Some(false);
                    }
                    if widgets::button(ui, Kind::Secondary, None, "Vẫn mở", 32.0).clicked() {
                        decision = Some(true);
                    }
                });
            });
        match decision {
            Some(true) => {
                self.pending_link = None;
                if let Err(e) = open_url(&href) {
                    self.toast(texts::error(&e), true);
                }
            }
            Some(false) => self.pending_link = None,
            None => {}
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        self.expire_toasts(now);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let mut undo = None;
        let mut toggle_detail = None;
        // Inside the window whatever its size: wrapped to a bounded width, the newest few only.
        let screen = ctx.content_rect();
        let width = toast_width(screen.width());
        let shown = visible_toasts(&self.toasts);
        egui::Area::new(egui::Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0])
            .constrain_to(screen.shrink(8.0))
            .show(ctx, |ui| {
                ui.set_max_width(width);
                let p = Palette::get(ui);
                for &idx in &shown {
                    let Some(t) = self.toasts.get(idx) else { continue };
                    // Errors: the `vs-bad` message; others: an inverse surface (dark on light).
                    let (fill, fg, line, icon) = if t.error {
                        (p.bad_bg, p.bad_fg, p.danger, Icon::Alert)
                    } else if p.dark {
                        (p.muted, p.heading, p.brand, Icon::Check)
                    } else {
                        (p.heading, p.bg, p.brand_accent, Icon::Check)
                    };
                    let frame = egui::Frame::new()
                        .fill(fill)
                        .stroke(egui::Stroke::new(1.0, if p.dark { p.border } else { fill }))
                        .corner_radius(theme::radius(theme::R))
                        .inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 10 });
                    frame.show(ui, |ui| {
                        ui.set_max_width(width - 24.0);
                        ui.horizontal_wrapped(|ui| {
                            icons::show(ui, icon, 16.0, line);
                            ui.add(egui::Label::new(RichText::new(&t.text).color(fg)).wrap());
                            if let Some(u) = &t.undo {
                                let ms = t.until.saturating_duration_since(now).as_millis();
                                let secs = ms.div_ceil(1000).clamp(1, u128::from(outbox::undo_send_seconds()));
                                let label = format!("Hoàn tác ({secs}s)");
                                if widgets::button(ui, Kind::Secondary, Some(Icon::Undo), &label, 28.0).clicked() {
                                    undo = Some(u.clone());
                                }
                            } else if t.detail.is_some()
                                && ui
                                    .small_button(RichText::new(if t.show_detail { "Ẩn chi tiết" } else { "Chi tiết" }).color(fg))
                                    .clicked()
                            {
                                toggle_detail = Some(idx);
                            }
                        });
                        if t.show_detail
                            && let Some(detail) = &t.detail
                        {
                            ui.add_space(4.0);
                            ui.label(RichText::new(detail).monospace().small().color(fg));
                        }
                    });
                    ui.add_space(6.0);
                }
            });
        if let Some(idx) = toggle_detail
            && let Some(t) = self.toasts.get_mut(idx)
        {
            t.show_detail = !t.show_detail;
            if t.show_detail {
                t.until = Instant::now() + Duration::from_secs(12);
            }
        }
        match undo {
            Some(UndoAction::Send(target)) => self.undo_send(target),
            Some(action @ (UndoAction::Trash { .. } | UndoAction::Move { .. })) => self.undo_trash(&action),
            Some(action @ UndoAction::Sweep { .. }) => self.undo_sweep(&action),
            Some(action @ UndoAction::Label { .. }) => self.undo_label(&action),
            Some(action @ UndoAction::Archive { .. }) => self.undo_archive(&action),
            Some(action @ UndoAction::Report { .. }) => self.undo_report(&action),
            Some(action @ UndoAction::DiscardDraft { .. }) => self.undo_discard_draft(&action),
            None => {}
        }
    }
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.draw(ui);
        self.open_clicked_links(&ctx);
    }
}

impl DesktopApp {
    /// Draws the window's content: the first-run screen or the mailbox, and the windows over it.
    fn draw(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.handle(&ctx);
        if let Some(command) = self.desktop_close(ctx.input(|i| i.viewport().close_requested())) {
            ctx.send_viewport_cmd(command);
        }
        // A sign-in the host is committing can no longer be cancelled: "Hủy" gives way to
        // "Đang hoàn tất…".
        let finishing = self.oauth_job.as_ref().is_some_and(BrowserJob::committing);
        self.sign_in.finishing = finishing && self.sign_in.waiting().is_some();
        if let Some(form) = &mut self.account_form {
            form.finishing = finishing && form.waiting();
        }

        if self.accounts_loaded && !self.first_run() && ctx.input(|i| i.key_pressed(egui::Key::F5)) {
            self.trigger_refresh();
        }
        if self.first_run() {
            match sign_in::welcome(ui, self.google_ready, &self.sign_in, Instant::now()) {
                Some(WelcomeAction::Google) => self.start_google(Purpose::Add),
                Some(WelcomeAction::Cancel) => self.cancel_sign_in(None),
                Some(WelcomeAction::Demo) => self.seed_demo(),
                Some(choice @ (WelcomeAction::OtherAccount | WelcomeAction::GmailPassword)) => {
                    self.open_account_form();
                    if let Some(form) = &mut self.account_form {
                        form.show_password_form(if choice == WelcomeAction::GmailPassword {
                            account_form::Preset::Gmail
                        } else {
                            account_form::Preset::Imap
                        });
                    }
                }
                None => {}
            }
        } else if self.accounts_loaded {
            #[cfg(any(windows, target_os = "macos"))]
            if let Some((account, message)) = vietmail_platform_win::notifier::take_activation() {
                self.activate(account, message);
            }
            self.mailbox_ui(ui, &ctx);
        } else {
            // The first account list is on its way (a moment): neither the first-run screen nor
            // an empty mailbox flashes meanwhile.
            egui::CentralPanel::default().frame(egui::Frame::new().fill(Palette::of(self.dark).bg)).show(ui, |ui| {
                ui.centered_and_justified(|ui| ui.spinner());
            });
        }
        self.windows(&ctx);
    }

    /// Opens the links clicked in this frame (`Ui::hyperlink_to`) in the system browser. eframe
    /// would only do so with its `links` feature, which is off here: without this they do nothing.
    fn open_clicked_links(&mut self, ctx: &egui::Context) {
        let mut urls = Vec::new();
        ctx.output_mut(|o| {
            o.commands.retain(|command| match command {
                egui::OutputCommand::OpenUrl(open) => {
                    urls.push(open.url.clone());
                    false
                }
                _ => true,
            });
        });
        for url in urls {
            if let Err(e) = open_url(&url) {
                self.toast(texts::error(&e), true);
            }
        }
    }

    /// The header, the sidebar (docked or slide-over drawer), the conversation list and the
    /// reading pane.
    fn mailbox_ui(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let p = Palette::of(self.dark);
        let screen = ctx.content_rect();
        let layout = compute_layout(screen.size(), self.pane);
        if layout.sidebar_docked {
            self.sidebar_drawer = false;
        }
        egui::Panel::top("header")
            .exact_size(HEADER_HEIGHT)
            .frame(egui::Frame::new().fill(p.card))
            .show(ui, |ui| self.header(ui));
        if !self.alerts.is_empty() {
            egui::Panel::top("forwarding")
                .frame(egui::Frame::new().fill(p.card).inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| self.forwarding_banner(ui));
        }
        if !self.uncertain_sends.is_empty() {
            let mut action = None;
            egui::Panel::top("uncertain-send")
                .frame(egui::Frame::new().fill(p.card).inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    action = self.uncertain_sends.banner(ui);
                });
            if let Some(action) = action {
                self.on_uncertain_action(action);
            }
        }
        let sidebar_frame =
            egui::Frame::new().fill(p.card).inner_margin(egui::Margin { left: 12, right: 12, top: 16, bottom: 12 });
        let width = screen.width();
        let narrow = width < 1100.0;
        if layout.sidebar_docked {
            egui::Panel::left("folders")
                .resizable(true)
                .default_size(if narrow { SIDEBAR_MIN_WIDTH } else { 224.0 })
                .min_size(SIDEBAR_MIN_WIDTH)
                .max_size((width * 0.26).max(SIDEBAR_MIN_WIDTH))
                .frame(sidebar_frame)
                .show(ui, |ui| {
                    let _ = self.sidebar(ui);
                });
        }
        let list_frame = egui::Frame::new().fill(p.card);
        let reading = |margin: egui::Margin| egui::Frame::new().fill(p.bg).inner_margin(margin);
        let side_margin = if width < TWO_COL_MIN_WIDTH {
            12
        } else if narrow {
            20
        } else {
            32
        };
        let remaining_width = if layout.sidebar_docked {
            (width - SIDEBAR_MIN_WIDTH).max(LIST_MIN_WIDTH)
        } else {
            width
        };
        match layout.effective_pane {
            EffectivePane::Right => {
                let list_max = (remaining_width - READING_MIN_WIDTH).max(LIST_MIN_WIDTH).min(width * 0.44);
                let list_default = (if narrow { 300.0_f32 } else { 360.0_f32 }).clamp(LIST_MIN_WIDTH, list_max);
                egui::Panel::left("list")
                    .resizable(true)
                    .default_size(list_default)
                    .min_size(LIST_MIN_WIDTH)
                    .max_size(list_max)
                    .frame(list_frame)
                    .show(ui, |ui| self.list_in(ui, ListHost::LeftPanel));
                egui::CentralPanel::default()
                    .frame(reading(egui::Margin::symmetric(side_margin, 20)))
                    .show(ui, |ui| self.reading_pane_in(ui, ReadingHost::Central, false));
            }
            EffectivePane::Bottom => {
                let avail_h = ui.available_height().max(320.0);
                let min_split = 140.0;
                let max_reading = (avail_h - min_split).max(min_split);
                let default_reading = (avail_h * 0.48).clamp(min_split, 380.0_f32.min(max_reading));
                egui::Panel::bottom("reading")
                    .resizable(true)
                    .default_size(default_reading)
                    .min_size(min_split)
                    .max_size(max_reading)
                    .frame(reading(egui::Margin::symmetric(side_margin.min(24), 14)))
                    .show(ui, |ui| self.reading_pane_in(ui, ReadingHost::BottomPanel, false));
                egui::CentralPanel::default()
                    .frame(list_frame)
                    .show(ui, |ui| self.list_in(ui, ListHost::Central));
            }
            EffectivePane::Single => {
                let show_reader = !self.open.is_empty() && (self.pane == Pane::Off || self.single_column_reading);
                if show_reader {
                    // List is hidden in single-column reading view; clear its host so returning
                    // restores the saved scroll offset.
                    self.last_list_host = None;
                    egui::CentralPanel::default()
                        .frame(reading(egui::Margin::symmetric(side_margin, 16)))
                        .show(ui, |ui| self.reading_pane_in(ui, ReadingHost::Central, true));
                } else {
                    self.last_reading_host = None;
                    egui::CentralPanel::default()
                        .frame(list_frame)
                        .show(ui, |ui| self.list_in(ui, ListHost::Central));
                }
            }
        }
        if !layout.sidebar_docked && self.sidebar_drawer {
            self.sidebar_drawer_overlay(ctx);
        }
    }

    /// Slide-over folder drawer shown when the sidebar is collapsed behind the header menu button.
    fn sidebar_drawer_overlay(&mut self, ctx: &egui::Context) {
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.sidebar_drawer = false;
            return;
        }
        let p = Palette::of(self.dark);
        let screen = ctx.content_rect();
        let top = screen.top() + HEADER_HEIGHT;
        let drawer_w = (screen.width() - 48.0).clamp(SIDEBAR_MIN_WIDTH, 280.0).min(screen.width());
        let drawer_rect =
            egui::Rect::from_min_max(egui::pos2(screen.left(), top), egui::pos2(screen.left() + drawer_w, screen.bottom()));
        let scrim_rect =
            egui::Rect::from_min_max(egui::pos2(drawer_rect.right(), top), egui::pos2(screen.right(), screen.bottom()));
        if scrim_rect.width() > 0.0 && scrim_rect.height() > 0.0 {
            egui::Area::new(egui::Id::unique("sidebar-drawer-scrim"))
                .fixed_pos(scrim_rect.min)
                .order(egui::Order::Foreground)
                .constrain(false)
                .show(ctx, |ui| {
                    let (rect, res) = ui.allocate_exact_size(scrim_rect.size(), egui::Sense::click());
                    ui.painter().rect_filled(rect, 0.0, egui::Color32::from_black_alpha(96));
                    if res.clicked() {
                        self.sidebar_drawer = false;
                    }
                });
        }
        let mut close = false;
        let mut acted = false;
        let frame = egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, p.border))
            .inner_margin(egui::Margin { left: 12, right: 12, top: 10, bottom: 12 });
        egui::Area::new(egui::Id::unique("sidebar-drawer"))
            .fixed_pos(drawer_rect.min)
            .order(egui::Order::Foreground)
            .constrain(false)
            .show(ctx, |ui| {
                frame.show(ui, |ui| {
                    let inner = egui::vec2((drawer_rect.width() - 24.0).max(160.0), (drawer_rect.height() - 22.0).max(120.0));
                    ui.set_min_size(inner);
                    ui.set_max_size(inner);
                    ui.horizontal(|ui| {
                        ui.label(theme::bold("Thư mục", 14.0).color(p.heading));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if widgets::icon_button(ui, Icon::Close, "Đóng danh sách thư mục", 28.0).clicked() {
                                close = true;
                            }
                        });
                    });
                    ui.add_space(6.0);
                    acted = self.sidebar(ui);
                });
            });
        if close || acted {
            self.sidebar_drawer = false;
        }
    }

    /// The templates "…" › Mẫu thư offers: the student ones, then the account's own.
    fn template_choices(&self) -> Vec<(String, DraftKind)> {
        let student = self.templates.iter().map(|t| {
            (t.name.clone(), DraftKind::StudentTemplate { template: t.id.clone(), fields: std::collections::BTreeMap::new() })
        });
        let own = self.user_templates.iter().map(|t| {
            let name = if t.subject.is_empty() { "(không tiêu đề)".to_owned() } else { t.subject.clone() };
            (name, DraftKind::FromTemplate { template: t.id })
        });
        student.chain(own).collect()
    }

    /// Files dropped on the app while a compose window is open are attached to it (a minimized
    /// window opens again).
    fn drop_files_on_compose(&mut self, ctx: &egui::Context) {
        let Some(c) = &mut self.compose else { return };
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if dropped.is_empty() || c.busy || c.closing {
            return;
        }
        if c.inline.is_none() && c.mode == crate::compose::WindowMode::Minimized {
            c.mode = crate::compose::WindowMode::Normal;
        }
        let (account, draft) = (c.account, c.draft);
        for file in dropped {
            let path = file.path();
            let filename = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match std::fs::read(path) {
                Ok(data) => self.attach(account, draft, filename, data),
                Err(e) => self.toast(format!("Không đọc được {filename}: {e}"), true),
            }
        }
    }

    /// The windows over the main screen (compose, add account, outbox, settings…) and toasts.
    fn windows(&mut self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.drop_files_on_compose(&ctx);
        if let Some(form) = &mut self.template_form
            && let Some(answer) = form.show(&ctx)
        {
            self.template_form = None;
            if let crate::template_fill::FormAnswer::Open(kind) = answer {
                self.new_draft(kind);
            }
        }
        let floating_compose = self.compose.as_ref().is_some_and(|c| c.inline.is_none());
        let templates = if floating_compose { self.template_choices() } else { Vec::new() };
        if floating_compose && let Some(compose) = &mut self.compose {
            let mut open = true;
            let senders: Vec<(AccountId, String)> =
                self.accounts.iter().map(|a| (a.record.id, a.record.address.addr.clone())).collect();
            let cloud_upload = self
                .accounts
                .iter()
                .find(|a| a.record.id == compose.account)
                .is_some_and(|a| a.record.capabilities.cloud_upload_limit.is_some());
            let env = crate::compose::ComposeEnv {
                accounts: &senders,
                templates: &templates,
                now: self.clock.now_utc(),
                dictation: self.speech.dictation.as_ref().filter(|s| s.draft == compose.draft),
                dictation_unavailable: self.speech.no_recognizer,
                cloud_upload,
                dragging_files: ctx.input(|i| !i.raw.hovered_files.is_empty()),
            };
            let intent = compose.show(&ctx, &mut open, &env);
            if !open {
                // Closing discards untouched fresh drafts or stores edits with sync kick.
                self.close_compose();
            } else if let Some(intent) = intent {
                self.on_compose_intent(intent);
            }
        }
        if let Some(c) = &self.compose
            && let Some(wait) = c.autosave_wait(Instant::now())
        {
            ctx.request_repaint_after(wait);
        }
        if let Some(form) = &mut self.account_form {
            let mut open = true;
            let action = form.show(&ctx, &mut open);
            if !open {
                // Closing the dialog stops only its own browser sign-in, not a reconnect.
                if form.waiting() {
                    self.cancel_sign_in(None);
                }
                self.account_form = None;
            } else {
                match action {
                    Some(FormAction::OpenGoogleHelp(url)) => {
                        if open_url(url).is_err() {
                            form.error = Some(format!("Không mở được trình duyệt. Hãy truy cập {url}"));
                        }
                    }
                    Some(FormAction::Submit) => self.add_account(),
                    Some(FormAction::CancelSignIn) => self.cancel_sign_in(Some("Đã hủy đăng nhập qua trình duyệt.")),
                    Some(FormAction::GoogleSignIn) => self.start_google(Purpose::Add),
                    Some(FormAction::ImportGoogleJson) => self.import_google_client(),
                    None => {}
                }
            }
        }
        if self.show_snoozed {
            self.snoozed_window(&ctx);
        }
        if self.show_outbox {
            self.outbox_window(&ctx);
        }
        let folders = self.folder_list();
        let now = self.clock.now_utc();
        let ai_finishing = self.ai_link.as_ref().is_some_and(|(_, _, job)| job.committing());
        let shared = self.settings.as_ref().map_or(0, |st| self.shared_mailboxes(st.account));
        if let Some(st) = &mut self.settings {
            st.ai.finishing = ai_finishing;
            st.shared_mailboxes = shared;
            let mut open = true;
            let intent = st.show(&ctx, &mut open, &folders, now);
            let new_password = st.app_password.take_saved();
            if let Some(account) = new_password {
                self.password_updated(account);
            }
            if !open {
                self.settings = None;
            } else if let Some(intent) = intent {
                self.on_settings_intent(intent);
            }
        }
        self.folder_window(&ctx);
        self.link_dialog(&ctx);
        self.purge_dialog(&ctx);
        self.sweep_dialog(&ctx);
        self.snooze_pick_dialog(&ctx);
        self.show_speech(&ctx);
        self.toasts(&ctx);
        self.persist_prefs();
    }
}

fn role_order(role: Option<MailboxRole>) -> u8 {
    match role {
        Some(MailboxRole::Inbox) => 0,
        Some(MailboxRole::Drafts) => 1,
        Some(MailboxRole::Sent) => 2,
        Some(MailboxRole::Archive) => 3,
        Some(MailboxRole::Templates) => 4,
        Some(MailboxRole::Junk) => 5,
        Some(MailboxRole::Trash) => 6,
        None => 7,
    }
}

fn folder_name(m: &vietmail_ports::MailboxRecord) -> String {
    match m.role {
        Some(MailboxRole::Inbox) => "Hộp thư đến".into(),
        Some(MailboxRole::Drafts) => "Thư nháp".into(),
        Some(MailboxRole::Sent) => "Đã gửi".into(),
        Some(MailboxRole::Archive) => "Lưu trữ".into(),
        Some(MailboxRole::Templates) => "Mẫu".into(),
        Some(MailboxRole::Junk) => "Thư rác".into(),
        Some(MailboxRole::Trash) => "Thùng rác".into(),
        None => m.name.clone(),
    }
}

/// The line icon of a folder.
fn folder_icon(role: Option<MailboxRole>) -> Icon {
    match role {
        Some(MailboxRole::Inbox) => Icon::Inbox,
        Some(MailboxRole::Drafts) => Icon::Drafts,
        Some(MailboxRole::Sent) => Icon::Send,
        Some(MailboxRole::Archive) => Icon::Archive,
        Some(MailboxRole::Templates) => Icon::Template,
        Some(MailboxRole::Junk) => Icon::Junk,
        Some(MailboxRole::Trash) => Icon::Trash,
        None => Icon::Folder,
    }
}

/// When a scheduled item goes out (held by the server or by this client), if later than a
/// minute after `now`; undo-window items are not scheduled.
fn scheduled_for(item: &OutboxItem, now: UtcTimestamp) -> Option<UtcTimestamp> {
    let at = match (&item.state, item.hold_until) {
        (_, Some(hold)) => hold,
        (OutboxState::Pending { send_at }, None) => *send_at,
        _ => return None,
    };
    (at.as_millis() > now.as_millis().saturating_add(60_000)).then_some(at)
}

fn outbox_state(s: &OutboxState) -> String {
    match s {
        OutboxState::Pending { send_at } => format!("chờ gửi lúc {}", texts::date_time(*send_at)),
        OutboxState::Dispatching { .. } => "đang gửi…".into(),
        OutboxState::Sent { at } => format!("đã gửi {}", texts::date_time(*at)),
        OutboxState::FailedRetryable { reason, .. } if outbox::is_transient(reason) => {
            "đang chờ kết nối để tự gửi lại".into()
        }
        OutboxState::FailedRetryable { reason, .. } => format!("chưa gửi được: {}", texts::error(reason)),
        OutboxState::UncertainNeedsReview { .. } => outbox::UNCERTAIN_PROMPT.into(),
    }
}

fn texts_salutation(p: vietmail_model::SalutationPart) -> &'static str {
    match p {
        vietmail_model::SalutationPart::Greeting => "lời chào",
        vietmail_model::SalutationPart::SelfIntroduction => "lời giới thiệu bản thân",
        vietmail_model::SalutationPart::Closing => "lời kết",
    }
}

/// The system browser for an OAuth sign-in (Windows and macOS).
fn system_browser() -> Result<&'static dyn BrowserLauncher, ErrorCode> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        Ok(&vietmail_platform_win::browser::SystemBrowser)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Err(ErrorCode::PlatformFailure { service: vietmail_core_types::PlatformService::Browser })
    }
}

/// Opens a link in the system browser (Windows and macOS); elsewhere the link is only shown.
fn open_url(href: &str) -> Result<(), ErrorCode> {
    #[cfg(any(windows, target_os = "macos"))]
    {
        vietmail_platform_win::browser::SystemBrowser.open_url(href)
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = href;
        Err(ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::Browser })
    }
}

/// What the conversation list asks the engine for: with a label open (its display name), the
/// label's conversations across the account, outside Junk and Trash; otherwise the open folder's,
/// on the chosen Hộp thư đến tab. `None` when there is nothing to list yet.
#[must_use]
pub fn thread_list_query(
    account: AccountId,
    mailbox: Option<MailboxId>,
    label: Option<&str>,
    sort: ThreadSort,
    pinned_first: bool,
    focus: Option<vietmail_model::Focus>,
    page: Page,
) -> Option<(Tag, Query)> {
    if let Some(label) = label {
        let query = Query::ThreadsByLabel { account, label: label.to_owned(), sort, pinned_first, page };
        return Some((Tag::LabelThreads(account, label.to_owned()), query));
    }
    let mailbox = mailbox?;
    Some((Tag::Threads(account, mailbox), Query::Threads { account, mailbox, sort, pinned_first, page, focus }))
}

/// Now, for callers that need it outside the app (kept on the engine's clock type).
#[must_use]
pub fn now() -> UtcTimestamp {
    SystemClock::new().now_utc()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use vietmail_engine::{Draft, DraftContent};
    use vietmail_host::HostOptions;
    use vietmail_host::seed::MemorySecrets;

    /// The desktop app over the sample mailbox in `dir`, on its own engine runtime, with the
    /// first account open.
    struct Rig {
        app: DesktopApp,
        ctx: egui::Context,
        runtime: Arc<tokio::runtime::Runtime>,
        host: Arc<Host>,
        account: AccountId,
    }

    impl Rig {
        fn open(dir: &std::path::Path) -> Self {
            crate::sample::seed_if_empty(dir, now()).unwrap();
            let runtime =
                Arc::new(tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap());
            let options = HostOptions {
                data_dir: dir.to_owned(),
                secrets: Arc::new(MemorySecrets::default()),
                crypto: None,
                trust: vietmail_net::tls::TrustAnchors::Platform,
                background: false,
                spell_checker: None,
            };
            let host = Arc::new(runtime.block_on(Host::open(options)).unwrap());
            let ctx = egui::Context::default();
            let veco = VecoState::at_launch(|_| None);
            let app = DesktopApp::new(&ctx, Arc::clone(&runtime), Arc::clone(&host), dir.to_owned(), Vec::new(), veco);
            let mut rig = Self { app, ctx, runtime, host, account: AccountId::new() };
            rig.until(|app| app.account.is_some());
            rig.account = rig.app.account.unwrap();
            rig
        }

        /// Delivers the engine's answers until `done` holds.
        fn until(&mut self, done: impl Fn(&DesktopApp) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done(&self.app) {
                assert!(Instant::now() < deadline, "the engine did not answer in time");
                self.app.handle(&self.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn compose(&mut self) -> &mut Compose {
            self.app.compose.as_mut().expect("a compose window")
        }

        fn new_draft(&mut self) -> DraftId {
            let before = self.app.compose.as_ref().map(|c| c.draft);
            self.app.new_draft(DraftKind::New);
            self.until(|app| app.compose.as_ref().is_some_and(|c| Some(c.draft) != before));
            self.compose().draft
        }

        /// Vietnamese recipients, Cc, Bcc and body, and a file with an accented name.
        fn fill(&mut self) {
            let draft = self.compose().draft;
            let c = self.compose();
            c.to.push(vietmail_core_types::EmailAddress::with_name("Trần Thị Bình", "binh.tran@vietsoft.vn"));
            c.cc.push(vietmail_core_types::EmailAddress::new("le.minh@vietsoft.vn"));
            // Still being typed (not a chip yet) when saved: kept all the same.
            c.bcc.input = "kiem.toan@vietsoft.vn".into();
            c.subject = "Báo cáo quý IV".into();
            c.text = "Chào chị Bình,\nEm gửi báo cáo đính kèm.".into();
            let account = self.account;
            self.app.attach(account, draft, "Báo cáo tháng 12.pdf".into(), b"%PDF-1.4 bao cao".to_vec());
        }

        fn stored(&self, draft: DraftId) -> Draft {
            let query = Query::Draft { account: self.account, draft };
            match self.runtime.block_on(self.host.engine().query(query)).unwrap() {
                QueryResult::Draft { draft: Some(d) } => d,
                other => panic!("{other:?}"),
            }
        }
    }

    fn assert_filled(content: &DraftContent) {
        assert_eq!(content.to.first().map(|a| a.addr.as_str()), Some("binh.tran@vietsoft.vn"));
        assert_eq!(content.cc.first().map(|a| a.addr.as_str()), Some("le.minh@vietsoft.vn"));
        assert_eq!(content.bcc.first().map(|a| a.addr.as_str()), Some("kiem.toan@vietsoft.vn"));
        assert_eq!(content.subject, "Báo cáo quý IV");
        assert!(content.text.starts_with("Chào chị Bình,"));
        let files: Vec<&str> = content.attachments.iter().map(|a| a.filename.as_str()).collect();
        assert_eq!(files, ["Báo cáo tháng 12.pdf"]);
    }

    #[test]
    fn desktop_exit_waits_for_attachments_and_stays_open_on_save_error() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        rig.fill();
        assert!(matches!(rig.app.desktop_close(true), Some(egui::ViewportCommand::CancelClose)));
        assert!(rig.app.desktop_close(false).is_none());
        rig.until(|app| app.compose.is_none());
        assert_filled(&rig.stored(draft).content);
        assert!(matches!(rig.app.desktop_close(false), Some(egui::ViewportCommand::Close)));

        rig.new_draft();
        rig.compose().draft = DraftId::new();
        rig.compose().text = "Giữ lại nội dung".into();
        assert!(matches!(rig.app.desktop_close(true), Some(egui::ViewportCommand::CancelClose)));
        rig.until(|app| app.compose.as_ref().is_some_and(|c| !c.busy));
        assert!(rig.app.desktop_close(false).is_none());
        assert!(!rig.app.quit_after_save);
        assert_eq!(rig.compose().text, "Giữ lại nội dung");
    }

    #[test]
    fn closing_the_window_stores_cc_bcc_and_a_file_still_uploading() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        rig.fill();
        // X right away, while the file is still being stored.
        rig.app.close_compose();
        assert!(rig.app.compose.as_ref().is_some_and(|c| c.closing), "stays open until the edits are stored");
        rig.until(|app| app.compose.is_none());
        assert_filled(&rig.stored(draft).content);

        // A reopened untouched window closes at once and stores nothing new.
        let msg = rig.stored(draft).message.expect("a copy in Thư nháp");
        let at = rig.stored(draft).updated_at;
        rig.app.edit_saved_draft(msg);
        rig.until(|app| app.compose.is_some());
        rig.app.close_compose();
        assert!(rig.app.compose.is_none());
        assert_eq!(rig.app.pending_discards, 0);
        assert_eq!(rig.stored(draft).updated_at, at);
    }

    #[test]
    fn a_failed_save_on_close_keeps_the_window_and_its_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.new_draft();
        let c = rig.compose();
        c.cc.push(vietmail_core_types::EmailAddress::new("le.minh@vietsoft.vn"));
        // A draft the engine does not know: the save fails.
        c.draft = DraftId::new();
        rig.app.close_compose();
        rig.until(|app| app.compose.as_ref().is_some_and(|c| !c.busy));
        let c = rig.compose();
        assert!(!c.closing && c.has_unsaved_changes());
        assert_eq!(c.cc.addresses(), [vietmail_core_types::EmailAddress::new("le.minh@vietsoft.vn")]);
    }

    #[test]
    fn closing_the_reader_discards_unconfirmed_ai_consent() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.app.account.unwrap();
        let provider =
            ActiveProvider { kind: vietmail_core_types::AiProviderKind::GeminiOAuth, model: "gemini-4-neon".into() };
        let message = MessageId::new();
        rig.app.open = vec![message];
        rig.app.ai_panel.ask(AiRequest {
            account,
            message,
            address: String::new(),
            action: AiAction::Summarize,
            provider: provider.clone(),
            messages: 1,
        });
        rig.app.close_reader();
        assert!(rig.app.ai_panel.answer(true, Some(account), Some(&provider)).is_none());
    }

    #[test]
    fn pending_draft_open_blocks_a_second_request_before_the_composer_exists() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.app.new_draft(DraftKind::New);
        assert!(rig.app.opening_draft);
        rig.app.new_draft(DraftKind::New);
        assert!(rig.app.toasts.iter().any(|t| t.text == texts::compose::WAIT));
        rig.until(|app| app.compose.is_some());
        assert!(!rig.app.opening_draft);
    }

    #[test]
    fn opening_another_draft_stores_the_open_one_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let first = rig.new_draft();
        rig.fill();
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));
        rig.app.new_draft(DraftKind::New);
        assert!(rig.compose().busy, "read-only until the other draft arrives");
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.draft != first));
        assert_filled(&rig.stored(first).content);

        // While the open draft is still busy, nothing replaces it.
        let second = rig.compose().draft;
        rig.compose().busy = true;
        rig.app.new_draft(DraftKind::New);
        std::thread::sleep(Duration::from_millis(200));
        rig.app.handle(&rig.ctx);
        assert_eq!(rig.compose().draft, second);
    }

    #[test]
    fn undo_stays_with_the_sender_when_the_selected_account_changes_before_the_reply() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.new_draft();
        rig.fill();
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: false });
        assert!(rig.app.compose.is_none(), "compose closes immediately on Gửi");
        assert!(rig.app.toasts.iter().any(|t| t.text == outbox::TOAST_SENDING));
        rig.app.select_account(AccountId::new());
        rig.until(|app| app.sending_drafts.is_empty());
        let Some(UndoAction::Send(undo)) = rig.app.toasts.iter().find_map(|toast| toast.undo.clone()) else {
            panic!("an undo-send toast")
        };
        assert_eq!(undo.account, rig.account);
    }

    #[test]
    fn a_second_send_while_the_first_is_pending_sends_once() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        rig.fill();
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: false });
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: true });
        rig.app.on_compose_intent(ComposeIntent::Save);
        rig.until(|app| app.sending_drafts.is_empty());
        let query = Query::Outbox { account: rig.account };
        let QueryResult::Outbox { items } = rig.runtime.block_on(rig.host.engine().query(query)).unwrap() else {
            panic!()
        };
        assert_eq!(items.iter().filter(|i| i.draft == draft).count(), 1);
    }

    #[test]
    fn gmail_style_send_closes_immediately_and_undo_restores_full_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        rig.fill();
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));

        // Pressing Gửi closes compose immediately and shows "Đang gửi…".
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: false });
        assert!(rig.app.compose.is_none());
        assert!(rig.app.toasts.iter().any(|t| t.text == outbox::TOAST_SENDING));

        // Once queued in the fixed 5-second undo window, toast switches to "Đã gửi" + Hoàn tác.
        rig.until(|app| app.sending_drafts.is_empty());
        assert!(!rig.app.toasts.iter().any(|t| t.text == outbox::TOAST_SENDING));
        let undo_toast = rig.app.toasts.iter().find(|t| t.undo.is_some()).expect("undo toast");
        assert_eq!(undo_toast.text, outbox::TOAST_SENT);
        let Some(UndoAction::Send(target)) = undo_toast.undo.clone() else { panic!("an undo-send toast") };
        assert_eq!((target.account, target.draft), (rig.account, draft));

        // Even if the UI's cached outbox list hasn't refreshed yet, Hoàn tác reopens the full draft.
        rig.app.outbox.clear();
        rig.app.undo_send(target);
        rig.until(|app| app.compose.is_some());
        let c = rig.compose();
        assert_eq!(c.draft, draft);
        assert_filled(&c.content());

        let QueryResult::Outbox { items } =
            rig.runtime.block_on(rig.host.engine().query(Query::Outbox { account: rig.account })).unwrap()
        else {
            panic!()
        };
        assert!(items.is_empty(), "undone message is withdrawn from the outbox");
    }

    #[test]
    fn uncertain_send_open_sent_navigates_to_sent_folder_and_keeps_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.until(|app| app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Sent)));
        let sent_id = rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Sent)).unwrap().record.id;
        assert_ne!(rig.app.mailbox, Some(sent_id));

        let item = OutboxItemId::new();
        rig.app.on_event(&DomainEvent::OutboxNeedsReview { account: rig.account, item });
        assert_eq!(rig.app.uncertain_sends.items().len(), 1);

        rig.app.on_uncertain_action(UncertainAction::OpenSent { account: rig.account, item });
        assert_eq!(rig.app.mailbox, Some(sent_id), "Mở Đã gửi opens the Sent folder");
        assert_eq!(rig.app.uncertain_sends.items().len(), 1, "prompt stays until the user chooses Gửi lại or Bỏ thư");
    }

    #[test]
    fn a_new_profile_opens_the_inbox_on_uu_tien_and_remembers_the_tab() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut rig = Rig::open(dir.path());
            assert_eq!(rig.app.focus, Some(vietmail_model::Focus::Focused), "decision 8.3: Ưu tiên by default");
            assert!(Prefs::saved(dir.path()), "the first run records its tab");
            rig.app.focus = None;
            rig.app.persist_prefs();
            let Rig { app, runtime, host, .. } = rig;
            drop(app);
            drop(host);
            Arc::try_unwrap(runtime).expect("the app let go of the runtime").shutdown_timeout(Duration::from_secs(5));
        }
        let rig = Rig::open(dir.path());
        assert_eq!(rig.app.focus, None, "Tất cả, as the user left it");
    }

    #[test]
    fn sap_xep_and_thu_ghim_len_dau_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        {
            let mut rig = Rig::open(dir.path());
            assert_eq!((rig.app.sort, rig.app.pinned_first), (ThreadSort::DateDesc, true), "today's defaults");
            rig.app.sort = ThreadSort::Subject;
            rig.app.pinned_first = false;
            rig.app.persist_prefs();
            let Rig { app, runtime, host, .. } = rig;
            drop(app);
            drop(host);
            Arc::try_unwrap(runtime).expect("the app let go of the runtime").shutdown_timeout(Duration::from_secs(5));
        }
        let rig = Rig::open(dir.path());
        assert_eq!((rig.app.sort, rig.app.pinned_first), (ThreadSort::Subject, false), "as the user left them");
    }

    #[test]
    fn a_saved_draft_opens_again_from_thu_nhap_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (draft, message) = {
            let mut rig = Rig::open(dir.path());
            let draft = rig.new_draft();
            rig.fill();
            rig.app.close_compose();
            rig.until(|app| app.compose.is_none());
            let message = rig.stored(draft).message.expect("a copy in Thư nháp");
            let Rig { app, runtime, host, .. } = rig;
            drop(app);
            drop(host);
            Arc::try_unwrap(runtime).expect("the app let go of the runtime").shutdown_timeout(Duration::from_secs(5));
            (draft, message)
        };

        let mut rig = Rig::open(dir.path());
        let query = Query::Message { account: rig.account, message };
        let QueryResult::Message { message: Some(record) } =
            rig.runtime.block_on(rig.host.engine().query(query)).unwrap()
        else {
            panic!("the Thư nháp copy is still there")
        };
        assert!(rig.app.is_draft(&record), "the reading pane offers Sửa bản nháp");
        rig.app.edit_saved_draft(message);
        rig.until(|app| app.compose.is_some());
        let c = rig.compose();
        assert_eq!(c.draft, draft);
        assert!(!c.has_unsaved_changes());
        assert_filled(&c.content());
    }

    /// A search hit open in the reader, filed outside the folder on screen (so outside its
    /// page), changes on another device: the hit row and the reader follow, and "chưa đọc"
    /// set there is not undone by the refresh.
    #[test]
    fn open_search_hit_outside_the_folder_page_follows_flag_changes_made_elsewhere() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.mailbox.is_some());
        let shown = rig.app.mailbox.unwrap();
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let engine = |q: Query| runtime.block_on(host.engine().query(q)).unwrap();
        let QueryResult::Mailboxes { mailboxes } = engine(Query::Mailboxes { account }) else { panic!() };
        let target = mailboxes
            .iter()
            .filter(|m| m.record.id != shown)
            .find_map(|m| {
                let page = Page { offset: 0, limit: 50 };
                let QueryResult::Messages { messages } =
                    engine(Query::Messages { account, mailbox: m.record.id, page })
                else {
                    panic!()
                };
                messages.into_iter().find(|r| !r.mailboxes.contains(&shown) && r.subject.split_whitespace().count() > 1)
            })
            .expect("a sample message outside the open folder");
        let word = target.subject.split_whitespace().max_by_key(|w| w.chars().count()).unwrap().to_owned();
        let has = |r: &MessageRecord, k: &str| r.keywords.iter().any(|x| x.as_str() == k);

        rig.app.search = word;
        rig.app.run_search();
        rig.until(|app| app.hits.as_ref().is_some_and(|h| h.iter().any(|m| m.id == target.id)));
        rig.app.read(account, vec![target.id]);
        rig.until(|app| app.records.get(&target.id).is_some_and(|r| has(r, Keyword::SEEN)));

        // Another device: unread and starred.
        let set = |keyword: &str, on: bool| {
            let c =
                Command::SetKeyword { account, message: target.id, keyword: Keyword::new(keyword).unwrap(), set: on };
            runtime.block_on(host.engine().execute(c)).unwrap();
        };
        set(Keyword::SEEN, false);
        set(Keyword::FLAGGED, true);
        // What a completed sync's event does (the sample account has no server to sync with).
        rig.app.dirty = true;
        let fresh = |app: &DesktopApp| {
            let hit = app.hits.as_ref().and_then(|h| h.iter().find(|m| m.id == target.id));
            let open = app.records.get(&target.id);
            [hit, open].into_iter().all(|r| r.is_some_and(|r| has(r, Keyword::FLAGGED) && !has(r, Keyword::SEEN)))
        };
        rig.until(fresh);
        // Later refreshes keep it unread, on screen and in the store.
        let settle = Instant::now() + Duration::from_millis(600);
        while Instant::now() < settle {
            rig.app.dirty = true;
            rig.app.handle(&rig.ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        rig.until(fresh);
        let QueryResult::Message { message: Some(stored) } = engine(Query::Message { account, message: target.id })
        else {
            panic!()
        };
        assert!(!has(&stored, Keyword::SEEN), "the refresh did not mark it read again");
    }

    impl Rig {
        /// Searches the longest word of a sample message's subject in the open folder: that
        /// message is among the hits.
        fn search_a_message(&mut self) -> MessageRecord {
            self.until(|app| app.mailbox.is_some());
            let (account, mailbox) = (self.account, self.app.mailbox.unwrap());
            let page = Page { offset: 0, limit: 50 };
            let QueryResult::Messages { messages } =
                self.runtime.block_on(self.host.engine().query(Query::Messages { account, mailbox, page })).unwrap()
            else {
                panic!()
            };
            let target = messages.into_iter().find(|r| r.subject.split_whitespace().count() > 1).unwrap();
            self.app.search = target.subject.split_whitespace().max_by_key(|w| w.chars().count()).unwrap().to_owned();
            self.app.run_search();
            self.until(|app| app.hits.as_ref().is_some_and(|h| h.iter().any(|m| m.id == target.id)));
            target
        }
    }

    /// Every message of an open conversation follows a new "Ảnh từ xa" choice, for all mail or
    /// for its sender, at once; what was kept of messages not open is read again when opened.
    #[test]
    fn open_messages_follow_a_changed_remote_image_choice() {
        use vietmail_engine::RemoteImagesStatus::{Ask, SenderBlocked, Shown};
        use vietmail_engine::{RemoteImagesMode, SecurityPolicy};
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.mailbox.is_some());
        let mailbox = rig.app.mailbox.unwrap();
        let page = Page { offset: 0, limit: 50 };
        let QueryResult::Messages { messages } =
            rig.runtime.block_on(rig.host.engine().query(Query::Messages { account, mailbox, page })).unwrap()
        else {
            panic!()
        };
        for m in &messages {
            rig.app.records.insert(m.id, m.clone());
        }
        let ids: Vec<MessageId> = messages
            .iter()
            .filter(|m| m.from.first().is_some_and(|f| f.addr == "binh.tran@vietsoft.vn"))
            .map(|m| m.id)
            .collect();
        assert!(ids.len() >= 2, "the sample has several messages of one sender");
        let status = |app: &DesktopApp, id: &MessageId| {
            app.views.get(id).and_then(|v| v.as_ref().ok()).map(|v| v.remote_images.status)
        };
        rig.app.read(account, ids.clone());
        rig.until(|app| ids.iter().all(|id| status(app, id).is_some()));
        let elsewhere = MessageId::new();
        rig.app.views.insert(elsewhere, Err(String::new()));

        // Each is a change from the one before (asking is the default): saves are not to overlap.
        for (remote_images, expected) in [(RemoteImagesMode::Always, Shown), (RemoteImagesMode::Ask, Ask)] {
            rig.app.settings = Some(Settings::new(account, "an.nguyen@vietsoft.vn".into()));
            rig.app.on_settings_intent(SettingsIntent::SavePolicy(SecurityPolicy { remote_images, ..Default::default() }));
            rig.until(|app| ids.iter().all(|id| status(app, id) == Some(expected)));
        }
        assert!(!rig.app.views.contains_key(&elsewhere));

        rig.app.on_read_intent(ids[0], ReadIntent::SenderImages { allow: false });
        rig.until(|app| ids.iter().all(|id| status(app, id) == Some(SenderBlocked)));
    }

    /// Engine jobs run side by side, so the answer to a search asked before a flag changed can
    /// arrive after the newer one: it must not bring the old flag back, in the hit row or in
    /// the reader.
    #[test]
    fn a_late_answer_to_an_older_search_request_does_not_revert_newer_flags() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let target = rig.search_a_message();
        let flagged = |r: &MessageRecord| r.keywords.iter().any(|k| k.as_str() == Keyword::FLAGGED);
        assert!(!flagged(&target), "the sample message starts without a star");
        rig.app.open = vec![target.id];
        let older = (rig.app.search_revision, rig.app.search_request, rig.app.hits.clone().unwrap());

        let star = Command::SetKeyword {
            account,
            message: target.id,
            keyword: Keyword::new(Keyword::FLAGGED).unwrap(),
            set: true,
        };
        rig.runtime.block_on(rig.host.engine().execute(star)).unwrap();
        rig.app.refresh();
        let fresh = |app: &DesktopApp| {
            let hit = app.hits.as_ref().and_then(|h| h.iter().find(|m| m.id == target.id));
            [hit, app.records.get(&target.id)].into_iter().all(|r| r.is_some_and(flagged))
        };
        rig.until(fresh);

        let (revision, request, messages) = older;
        rig.app.on_done(Tag::Search { revision, request }, Done::Query(QueryResult::Messages { messages }));
        assert!(fresh(&rig.app), "the older answer was dropped");
    }

    /// A sync pass that changed nothing, another account's mail or outbox progress refreshes
    /// the screen without asking the active search again; a change to the open account's mail
    /// asks it again.
    #[test]
    fn only_events_that_change_the_open_accounts_mail_ask_the_active_search_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.search_a_message();
        let updated = vietmail_engine::SyncReport { updated_messages: 1, ..Default::default() };
        let other = AccountId::new();
        let deliver = |rig: &mut Rig, event: DomainEvent| {
            let asked = rig.app.search_request;
            rig.app.on_event(&event);
            rig.app.last_refresh = Instant::now().checked_sub(REFRESH_DEBOUNCE).unwrap();
            rig.app.handle(&rig.ctx);
            assert!(!rig.app.dirty && !rig.app.dirty_quiet, "{event:?}: the screen was refreshed");
            rig.app.search_request != asked
        };
        let quiet = [
            DomainEvent::SyncCompleted { account, report: vietmail_engine::SyncReport::default() },
            DomainEvent::SyncCompleted { account: other, report: updated },
            DomainEvent::MessageArrived { account: other, message: MessageId::new() },
            DomainEvent::AuthRequired { account },
            DomainEvent::OutboxStateChanged {
                account,
                item: OutboxItemId::new(),
                state: Some(OutboxState::Dispatching { started_at: UtcTimestamp::from_millis(0) }),
            },
        ];
        for event in quiet {
            assert!(!deliver(&mut rig, event));
        }
        let changed = [
            DomainEvent::SyncCompleted { account, report: updated },
            DomainEvent::MessageArrived { account, message: MessageId::new() },
            DomainEvent::OutboxStateChanged { account: other, item: OutboxItemId::new(), state: None },
        ];
        for event in changed {
            assert!(deliver(&mut rig, event));
        }
        assert!(rig.app.hits.is_some(), "the hits stay on screen meanwhile");
    }

    fn starred(record: &MessageRecord) -> MessageRecord {
        let mut r = record.clone();
        r.keywords.insert(Keyword::new(Keyword::FLAGGED).unwrap());
        r
    }

    fn is_starred(record: Option<&MessageRecord>) -> bool {
        record.is_some_and(|r| r.keywords.iter().any(|k| k.as_str() == Keyword::FLAGGED))
    }

    /// A folder page, one message and a search, asked by refreshes before and after a change,
    /// can answer in any order: the record from the newest request stays, in the reader and the
    /// hit row, and a newer answer still replaces it.
    #[test]
    fn late_answers_from_any_source_do_not_replace_a_newer_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let target = rig.search_a_message();
        assert!(!is_starred(Some(&target)), "the sample message starts without a star");
        let (mailbox, revision) = (rig.app.mailbox.unwrap(), rig.app.search_revision);
        rig.app.open = vec![target.id];
        let shown = |app: &DesktopApp| {
            let hit = app.hits.as_ref().and_then(|h| h.iter().find(|m| m.id == target.id));
            (is_starred(app.records.get(&target.id)), is_starred(hit))
        };

        // Asked in this order; the one message, asked after the star, answers first.
        let (page, search, single) = (rig.app.next_fetch(), rig.app.next_fetch(), rig.app.next_fetch());
        rig.app.search_request = search;
        let one = |m: &MessageRecord| Done::Query(QueryResult::Message { message: Some(m.clone()) });
        let many = |m: &MessageRecord| Done::Query(QueryResult::Messages { messages: vec![m.clone()] });
        rig.app.on_done(Tag::Record(account, single), one(&starred(&target)));
        assert_eq!(shown(&rig.app), (true, true));
        rig.app.on_done(Tag::Records(account, mailbox, page), many(&target));
        assert_eq!(shown(&rig.app), (true, true), "the older folder page");
        rig.app.on_done(Tag::Search { revision, request: search }, many(&target));
        assert_eq!(shown(&rig.app), (true, true), "the older search");
        rig.app.on_done(Tag::Record(account, page), one(&target));
        assert_eq!(shown(&rig.app), (true, true), "an older single read");

        // The star removed elsewhere, read by a newer request: shown.
        let newer = rig.app.next_fetch();
        rig.app.on_done(Tag::Records(account, mailbox, newer), many(&target));
        assert_eq!(shown(&rig.app), (false, false));
    }

    /// Events keep asking the search again before it answers: the answer to an earlier request
    /// is still shown rather than waiting for one that is never the newest.
    #[test]
    fn a_search_asked_again_before_it_answers_still_shows_results() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let target = rig.search_a_message();
        let revision = rig.app.search_revision;
        rig.app.search_again();
        let first = rig.app.search_request;
        rig.app.search_again();
        let answer = Done::Query(QueryResult::Messages { messages: vec![starred(&target)] });
        rig.app.on_done(Tag::Search { revision, request: first }, answer);
        let hits = rig.app.hits.as_ref().unwrap();
        assert!(hits.len() == 1 && is_starred(hits.first()), "the earlier answer is shown");
    }

    /// A message opened before its record was loaded is marked read once, even when a newer
    /// record from the folder page arrives before the answer to its own request.
    #[test]
    fn a_message_opened_before_its_record_is_marked_read_once_whatever_answers_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.mailbox.is_some() && !app.records.is_empty());
        let mailbox = rig.app.mailbox.unwrap();
        let seen = |r: &MessageRecord| r.keywords.iter().any(|k| k.as_str() == Keyword::SEEN);
        let target = rig.app.records.values().find(|r| !seen(r)).cloned().expect("an unread sample message");
        rig.app.records.remove(&target.id);
        rig.app.record_fetch.remove(&target.id);

        rig.app.read(account, vec![target.id]);
        assert!(rig.app.mark_read_on_arrival.contains(&target.id));
        let newer = rig.app.next_fetch();
        rig.app.on_done(
            Tag::Records(account, mailbox, newer),
            Done::Query(QueryResult::Messages { messages: vec![target.clone()] }),
        );
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let stored = move || {
            let q = Query::Message { account, message: target.id };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!()
            };
            r
        };
        let deadline = Instant::now() + Duration::from_secs(30);
        while !seen(&stored()) {
            assert!(Instant::now() < deadline, "marked read");
            rig.app.handle(&rig.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rig.app.mark_read_on_arrival.is_empty());

        // "Chưa đọc" set on another device stays through later refreshes.
        let unseen = Command::SetKeyword {
            account,
            message: target.id,
            keyword: Keyword::new(Keyword::SEEN).unwrap(),
            set: false,
        };
        rig.runtime.block_on(rig.host.engine().execute(unseen)).unwrap();
        let settle = Instant::now() + Duration::from_millis(600);
        while Instant::now() < settle {
            rig.app.dirty = true;
            rig.app.handle(&rig.ctx);
            std::thread::sleep(Duration::from_millis(20));
        }
        rig.until(|app| app.records.get(&target.id).is_some_and(|r| !seen(r)));
        assert!(!seen(&stored()), "not marked read again");
    }

    #[test]
    fn delete_goes_to_trash_unless_trash_is_open_or_missing() {
        let (inbox, trash) = (MailboxId::new(), MailboxId::new());
        assert_eq!(delete_plan(Some(inbox), Some(trash)), DeletePlan::MoveToTrash(trash));
        assert_eq!(delete_plan(None, Some(trash)), DeletePlan::MoveToTrash(trash));
        assert_eq!(delete_plan(Some(trash), Some(trash)), DeletePlan::Permanent);
        assert_eq!(delete_plan(Some(inbox), None), DeletePlan::Permanent);
    }

    /// "Xóa" moves the open conversation into Thùng rác, never deleting it for good, and
    /// "Hoàn tác" puts it back; inside Thùng rác it asks before deleting for good.
    #[test]
    fn delete_moves_the_conversation_into_trash_and_undo_brings_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.mailbox.is_some()
                && !app.records.is_empty()
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Trash))
        });
        let open = rig.app.mailbox.unwrap();
        let trash =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id).unwrap();
        let target = rig.app.records.values().find(|r| r.mailboxes.contains(&open)).map(|r| r.id).expect("a message");
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let folders = move || {
            let q = Query::Message { account, message: target };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!("the message is still stored")
            };
            r.mailboxes
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not apply the move");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        rig.app.open = vec![target];
        rig.app.on_read_intent(target, ReadIntent::Delete);
        assert!(rig.app.open.is_empty() && rig.app.pending_purge.is_none());
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("Hoàn tác");
        assert_eq!(undo, UndoAction::Trash { account, moves: vec![FolderMove { message: target, from: open, to: trash }] });
        wait(&mut rig, &|| {
            let f = folders();
            f.contains(&trash) && !f.contains(&open)
        });

        rig.app.undo_trash(&undo);
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        wait(&mut rig, &|| {
            let f = folders();
            f.contains(&open) && !f.contains(&trash)
        });

        rig.app.mailbox = Some(trash);
        rig.app.on_read_intent(target, ReadIntent::Delete);
        assert_eq!(rig.app.pending_purge, Some((account, vec![target])));
    }

    /// "Dọn thư › Xóa tất cả" counts first and asks; once confirmed, everything from that sender
    /// in the folder goes to Thùng rác and "Hoàn tác" brings it all back. With no folder open it
    /// says why instead of doing nothing.
    #[test]
    fn sweep_asks_with_a_count_and_undo_brings_the_mail_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.mailbox.is_some()
                && !app.records.is_empty()
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Trash))
        });
        let open = rig.app.mailbox.unwrap();
        let trash =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id).unwrap();
        let target =
            rig.app.records.values().find(|r| r.mailboxes.contains(&open) && !r.from.is_empty()).cloned().unwrap();
        let sender = target.from[0].addr.to_ascii_lowercase();
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let theirs_in = move |mailbox: MailboxId| {
            let q = Query::Messages { account, mailbox, page: vietmail_ports::Page { offset: 0, limit: 1000 } };
            let QueryResult::Messages { messages } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!()
            };
            messages.into_iter().filter(|m| m.from.iter().any(|f| f.addr.eq_ignore_ascii_case(&sender))).count()
        };
        let before = theirs_in(open);
        assert!(before >= 1);

        // No folder (a label view): a plain explanation, nothing asked or moved.
        rig.app.mailbox = None;
        rig.app.on_read_intent(target.id, ReadIntent::Sweep { mode: vietmail_model::SweepMode::MoveAll });
        assert!(rig.app.toasts.iter().any(|t| t.text == sweep::NEEDS_FOLDER));
        rig.app.mailbox = Some(open);

        rig.app.on_read_intent(target.id, ReadIntent::Sweep { mode: vietmail_model::SweepMode::MoveAll });
        rig.until(|app| app.pending_sweep.is_some());
        let ask = rig.app.pending_sweep.take().unwrap();
        assert_eq!(ask.count, before, "the question says how many move");
        assert_eq!(theirs_in(open), before, "nothing moves before the yes");

        rig.app.confirm_sweep(ask);
        rig.until(|app| app.toasts.iter().any(|t| matches!(t.undo, Some(UndoAction::Sweep { .. }))));
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).unwrap();
        let UndoAction::Sweep { moves, rule: None, .. } = &undo else { panic!("{undo:?}") };
        assert_eq!(moves.len(), before);
        assert!(moves.iter().all(|m| m.from == open && m.to == trash));
        assert_eq!(theirs_in(open), 0);

        rig.app.undo_sweep(&undo);
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        let deadline = Instant::now() + Duration::from_secs(30);
        while theirs_in(open) != before {
            assert!(Instant::now() < deadline, "the engine did not move the mail back");
            rig.app.handle(&rig.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// "Báo thư rác" moves the message into Thư rác and offers "Hoàn tác", which puts it back in
    /// the folder it left with `$junk` off.
    #[test]
    fn report_spam_offers_undo_that_puts_the_message_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.mailbox.is_some()
                && !app.records.is_empty()
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Junk))
        });
        let open = rig.app.mailbox.unwrap();
        let junk =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Junk)).map(|m| m.record.id).unwrap();
        let target = rig.app.records.values().find(|r| r.mailboxes.contains(&open)).cloned().expect("a message");
        let (runtime, host, id) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host), target.id);
        let stored = move || {
            let q = Query::Message { account, message: id };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!("the message is still stored")
            };
            r
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not apply the change");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let junk_kw = Keyword::new(Keyword::JUNK).unwrap();

        rig.app.on_read_intent(target.id, ReadIntent::ReportSpam);
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("Hoàn tác");
        let UndoAction::Report { mailboxes, .. } = &undo else { panic!("{undo:?}") };
        assert_eq!(mailboxes, &target.mailboxes.iter().copied().collect::<Vec<_>>());
        wait(&mut rig, &|| stored().mailboxes.contains(&junk));

        rig.app.undo_report(&undo);
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        wait(&mut rig, &|| {
            let r = stored();
            r.mailboxes.contains(&open) && !r.mailboxes.contains(&junk) && !r.keywords.contains(&junk_kw)
        });
    }

    fn accounts(rig: &Rig) -> Vec<vietmail_engine::AccountView> {
        let QueryResult::Accounts { accounts } =
            rig.runtime.block_on(rig.host.engine().query(Query::Accounts)).unwrap()
        else {
            panic!()
        };
        accounts
    }

    /// Every sync asks for the quick actions again: the answer must not replace what is being
    /// edited in Cài đặt.
    #[test]
    fn a_sync_keeps_the_quick_action_being_edited() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.app.open_settings();
        let account = rig.account;
        let answer = |rig: &mut Rig| {
            rig.app.on_done(Tag::QuickSteps(account), Done::Query(QueryResult::QuickSteps { steps: Vec::new() }));
        };
        answer(&mut rig);
        let edited = vietmail_model::QuickStep {
            name: "Thao tác 1".into(),
            actions: vec![vietmail_model::QuickAction::MarkRead],
        };
        let st = rig.app.settings.as_mut().unwrap();
        assert_eq!(st.quick_steps, Some(Vec::new()), "the saved ones fill the window once");
        st.quick_steps.as_mut().unwrap().push(edited.clone());
        answer(&mut rig);
        assert_eq!(rig.app.settings.as_ref().unwrap().quick_steps, Some(vec![edited]));
    }

    /// egui only asks for a clicked link to be opened: the app takes the request and answers
    /// for it (here an address that is refused, so that no browser opens).
    #[test]
    fn a_clicked_link_is_opened_by_the_app() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.app.toasts.clear();
        let mut link = egui::Rect::NOTHING;
        let mut frame = |rig: &mut Rig, events: Vec<egui::Event>| {
            let mut out = rig.ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
                link = ui.hyperlink_to("Mở cài đặt Gmail", "file:///khong-mo").rect;
                rig.app.open_clicked_links(ui.ctx());
            });
            out.textures_delta.clear();
            assert!(!out.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(_))));
            link.center()
        };
        let _ = frame(&mut rig, Vec::new());
        let at = frame(&mut rig, Vec::new());
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut rig, vec![egui::Event::PointerMoved(at)]);
        let _ = frame(&mut rig, vec![button(true)]);
        assert!(rig.app.toasts.is_empty(), "nothing clicked yet");
        let _ = frame(&mut rig, vec![button(false)]);
        assert!(matches!(rig.app.toasts.as_slice(), [t] if t.error), "the click reached the app");
    }

    /// Ngắt kết nối through the confirmation: nothing happens before "Xác nhận"; then the
    /// account stays, offline, with its mail on this machine, and the toast says so.
    #[test]
    fn a_confirmed_disconnect_keeps_local_mail_and_says_the_server_is_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.my_address().is_some());
        let address = rig.app.my_address().unwrap();
        rig.app.open_settings();
        let st = rig.app.settings.as_mut().unwrap();
        assert_eq!(st.removal_step(crate::settings::RemovalStep::Ask), None);
        std::thread::sleep(Duration::from_millis(100));
        rig.app.handle(&rig.ctx);
        assert!(accounts(&rig).iter().any(|a| a.record.id == account), "nothing removed before the confirmation");

        let intent = rig.app.settings.as_mut().unwrap().removal_step(crate::settings::RemovalStep::Confirm).unwrap();
        assert_eq!(intent, SettingsIntent::RemoveAccount { purge: false });
        rig.app.on_settings_intent(intent);
        let done = crate::settings::removal_done(&address, false);
        rig.until(|app| app.toasts.iter().any(|t| t.text == done));
        assert!(rig.app.settings.is_none());
        let view = accounts(&rig).into_iter().find(|a| a.record.id == account).expect("kept on this machine");
        assert_eq!(view.status, vietmail_engine::AccountStatus::Offline);
        let page = Page { offset: 0, limit: 5 };
        let QueryResult::Mailboxes { mailboxes } =
            rig.runtime.block_on(rig.host.engine().query(Query::Mailboxes { account })).unwrap()
        else {
            panic!()
        };
        let kept = mailboxes.iter().any(|m| {
            let q = Query::Messages { account, mailbox: m.record.id, page };
            matches!(rig.runtime.block_on(rig.host.engine().query(q)), Ok(QueryResult::Messages { messages }) if !messages.is_empty())
        });
        assert!(kept, "the mail stays on this machine");
    }

    #[test]
    fn a_confirmed_purge_deletes_the_account_from_this_machine() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.my_address().is_some());
        let address = rig.app.my_address().unwrap();
        rig.app.open_settings();
        let st = rig.app.settings.as_mut().unwrap();
        st.purge = true;
        st.removal_step(crate::settings::RemovalStep::Ask);
        let intent = st.removal_step(crate::settings::RemovalStep::Confirm).unwrap();
        rig.app.on_settings_intent(intent);
        let done = crate::settings::removal_done(&address, true);
        rig.until(|app| app.toasts.iter().any(|t| t.text == done));
        assert!(accounts(&rig).iter().all(|a| a.record.id != account));
    }

    /// Cài đặt › Trợ lý AI › "Dùng công cụ đã chọn": the command-line tool is saved for the
    /// account without any key and shown as chosen, but never offered to the mail actions.
    #[test]
    fn a_signed_in_command_line_tool_is_saved_without_a_key_and_not_offered_to_mail_actions() {
        use vietmail_core_types::{AiProviderConfig, AiProviderKind};
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.app.open_settings();
        rig.until(|app| app.ai.get(&account).is_some_and(|(_, s)| *s != AiStatus::Loading));
        let config = AiProviderConfig::new(AiProviderKind::CodexCli, "");
        rig.app.on_settings_intent(SettingsIntent::Ai(AiIntent::UseCli { config }));
        rig.until(|app| matches!(app.ai.get(&account), Some((_, AiStatus::Cli(_)))));
        let Some((_, AiStatus::Cli(active))) = rig.app.ai.get(&account) else { panic!() };
        assert_eq!(active.kind, AiProviderKind::CodexCli);
        assert_eq!(rig.app.ai_ready(), None, "no reading-pane or rewrite action is offered with it");
        let st = rig.app.settings.as_ref().unwrap();
        assert_eq!(st.note.as_ref().map(|n| n.0.as_str()), Some(texts::ai_cli::SAVED));
        assert!(matches!(st.ai.status, AiStatus::Cli(_)));
    }

    /// A key and Claude Code are alternatives: switching to Claude Code keeps the key, Claude
    /// Code then answers the mail actions, and switching back needs no key typed again.
    #[test]
    fn claude_code_and_a_key_are_alternatives_and_switching_back_keeps_the_key() {
        use vietmail_core_types::{AiProviderConfig, AiProviderKind};
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.app.open_settings();
        rig.until(|app| app.ai.get(&account).is_some_and(|(_, s)| *s != AiStatus::Loading));
        let deepseek = AiProviderConfig::new(AiProviderKind::DeepSeek, "deepseek-flash");
        let key = Some(vietmail_engine::AiApiKey::new("sk-deepseek-test".into()));
        rig.app.on_settings_intent(SettingsIntent::Ai(AiIntent::SaveKey { config: deepseek.clone(), key }));
        rig.until(|app| app.ai_ready().is_some_and(|p| p.kind == AiProviderKind::DeepSeek));

        let claude = AiProviderConfig::new(AiProviderKind::ClaudeCli, "");
        rig.app.on_settings_intent(SettingsIntent::Ai(AiIntent::UseCli { config: claude }));
        rig.until(|app| app.ai_ready().is_some_and(|p| p.kind == AiProviderKind::ClaudeCli));
        assert!(rig.app.ai_warm_target().is_none(), "no conversation open: no process waits");

        // "Dùng lại DeepSeek": no key typed.
        rig.app.on_settings_intent(SettingsIntent::Ai(AiIntent::SaveKey { config: deepseek, key: None }));
        rig.until(|app| app.ai_ready().is_some_and(|p| p.kind == AiProviderKind::DeepSeek));
    }

    /// A compose window keeps Claude Code waiting, and the answer to the box's request goes
    /// into the mail as one undoable change.
    #[test]
    fn writing_with_claude_code_keeps_it_waiting_and_puts_the_answer_in_the_mail() {
        use vietmail_core_types::{AiComposeMode, AiProviderConfig, AiProviderKind};
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.app.open_settings();
        rig.until(|app| app.ai.get(&account).is_some_and(|(_, s)| *s != AiStatus::Loading));
        let claude = AiProviderConfig::new(AiProviderKind::ClaudeCli, "");
        rig.app.on_settings_intent(SettingsIntent::Ai(AiIntent::UseCli { config: claude }));
        rig.until(|app| app.ai_ready().is_some_and(|p| p.kind == AiProviderKind::ClaudeCli));
        rig.app.settings = None;
        assert_eq!(rig.app.ai_warm_target(), None, "nothing open");

        let draft = rig.new_draft();
        assert_eq!(rig.app.ai_warm_target(), Some((account, String::new())), "writing a mail");
        rig.app.tick_compose();
        let env = crate::ai_compose::AssistEnv { account, draft, encrypted: false, replying: false };
        let c = rig.compose();
        assert!(c.assist.offered());
        c.text.clear();
        c.assist.send("viết lời chào", "", None, &env);
        // Taken here so no tool runs in the test; the app hands the answer back by its tag.
        let job = c.assist.take_job().unwrap();
        let text = "Chào anh,\nEm gửi anh báo cáo tuần này.".to_owned();
        let answer = CommandResult::AiComposed { text: text.clone(), mode: AiComposeMode::Write };
        rig.app.on_done(Tag::Assisted { draft, request: job.request }, Done::Command(answer));
        let c = rig.compose();
        assert_eq!(c.text, text);
        assert!(c.has_unsaved_changes(), "autosave stores it");
        assert!(c.assist.undo(&mut c.text) && c.text.is_empty(), "one undo step");

        rig.compose().mode = crate::compose::WindowMode::Minimized;
        assert_eq!(rig.app.ai_warm_target(), None, "a minimized window is not being written");
    }

    /// The answer names the account it removed: a window or account the user moved to in the
    /// meantime is left as it is.
    #[test]
    fn a_removal_answer_only_closes_what_belonged_to_the_removed_account() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let removed = rig.account;
        let other = AccountId::new();
        rig.app.account = Some(other);
        rig.app.settings = Some(Settings::new(other, "khac@gmail.com".into()));
        let tag = Tag::AccountRemoved { account: removed, address: "an@gmail.com".into(), purge: false };
        rig.app.on_done(tag.clone(), Done::Command(CommandResult::Done));
        assert_eq!(rig.app.account, Some(other));
        assert!(rig.app.settings.as_ref().is_some_and(|st| st.account == other));
        assert!(rig.app.toasts.iter().any(|t| t.text == crate::settings::removal_done("an@gmail.com", false)));

        rig.app.account = Some(removed);
        rig.app.settings = Some(Settings::new(removed, "an@gmail.com".into()));
        rig.app.open = vec![MessageId::new()];
        rig.app.on_done(tag, Done::Command(CommandResult::Done));
        assert!(rig.app.account.is_none() && rig.app.settings.is_none() && rig.app.open.is_empty());
    }

    #[test]
    fn narrow_windows_keep_header_icons_and_drop_their_words() {
        // 1280 px fits every labelled button, with or without the V-Eco pill.
        assert!(!header_compact(1280.0, false));
        assert!(!header_compact(1280.0, true));
        // ~960 px: icons only, words in tooltips, so nothing is clipped.
        assert!(header_compact(960.0, false));
        assert!(header_compact(1100.0, true));
        assert!(toast_width(960.0) <= 420.0 && toast_width(320.0) <= 296.0);
    }

    #[test]
    fn next_page_grows_local_or_loads_older_and_respects_all_guards() {
        let base_ctx = PagingContext {
            searching: false,
            label_view: false,
            sort: ThreadSort::DateDesc,
            has_server: true,
            first_syncing: false,
        };
        let mut p = OlderPaging::new(Some((AccountId::new(), MailboxId::new())));

        // Enough local results -> grow local limit before hitting the server.
        assert_eq!(next_page(&p, true, INITIAL_LOCAL_LIMIT, base_ctx), PageStep::GrowLocal);
        assert_eq!(next_page(&p, true, INITIAL_LOCAL_LIMIT + 10, base_ctx), PageStep::GrowLocal);
        // Fewer than local_limit -> local data exhausted, fetch older from server.
        assert_eq!(
            next_page(&p, true, INITIAL_LOCAL_LIMIT - 1, base_ctx),
            PageStep::LoadOlder { page_size: LOAD_OLDER_PAGE }
        );
        assert_eq!(next_page(&p, true, 0, base_ctx), PageStep::LoadOlder { page_size: LOAD_OLDER_PAGE });

        // Not at bottom -> None.
        assert_eq!(next_page(&p, false, 10, base_ctx), PageStep::None);
        // View guards -> None.
        assert_eq!(next_page(&p, true, 10, PagingContext { searching: true, ..base_ctx }), PageStep::None);
        assert_eq!(next_page(&p, true, 10, PagingContext { label_view: true, ..base_ctx }), PageStep::None);
        assert_eq!(
            next_page(&p, true, 10, PagingContext { sort: ThreadSort::DateAsc, ..base_ctx }),
            PageStep::None
        );
        assert_eq!(
            next_page(&p, true, 10, PagingContext { sort: ThreadSort::Sender, ..base_ctx }),
            PageStep::None
        );
        assert_eq!(next_page(&p, true, 10, PagingContext { has_server: false, ..base_ctx }), PageStep::None);
        assert_eq!(next_page(&p, true, 10, PagingContext { first_syncing: true, ..base_ctx }), PageStep::None);

        // State guards -> None.
        p.in_flight = true;
        assert_eq!(next_page(&p, true, 10, base_ctx), PageStep::None);
        p.in_flight = false;
        p.exhausted = true;
        assert_eq!(next_page(&p, true, 10, base_ctx), PageStep::None);
        p.exhausted = false;
        // Disarmed (e.g. after loaded == 0 && more_on_server): must not loop.
        p.armed = false;
        assert_eq!(next_page(&p, true, 10, base_ctx), PageStep::None);
    }

    #[test]
    fn progressive_due_fires_every_one_and_a_half_seconds() {
        let start = Instant::now();
        assert!(!progressive_due(start, start));
        assert!(!progressive_due(start, start + Duration::from_millis(1499)));
        assert!(progressive_due(start, start + Duration::from_millis(1500)));
        assert!(progressive_due(start, start + Duration::from_secs(3)));
    }

    fn stub_record(id: MessageId, sender: &str, subject: &str, at_ms: i64) -> MessageRecord {
        MessageRecord {
            id,
            mailboxes: std::collections::BTreeSet::new(),
            keywords: std::collections::BTreeSet::new(),
            thread: None,
            server_thread_id: None,
            received_at: UtcTimestamp::from_millis(at_ms),
            sent_at: Some(UtcTimestamp::from_millis(at_ms)),
            subject: subject.into(),
            from: vec![vietmail_core_types::EmailAddress {
                name: Some(sender.into()),
                addr: format!("{}@example.vn", sender.to_lowercase().replace(' ', ".")),
            }],
            to: Vec::new(),
            cc: Vec::new(),
            rfc_message_id: None,
            in_reply_to: Vec::new(),
            references: Vec::new(),
            size: 128,
            has_attachment: false,
            encrypted: false,
            bulk: false,
            body: None,
        }
    }

    fn stub_thread(messages: Vec<MessageId>, latest_ms: i64) -> ThreadView {
        ThreadView {
            id: vietmail_core_types::ThreadId::new(),
            total: messages.len() as u64,
            unread: 0,
            messages,
            participants: Vec::new(),
            pinned: false,
            flagged: false,
            important: false,
            junk: false,
            subject: String::new(),
            latest_at: UtcTimestamp::from_millis(latest_ms),
            snippet: String::new(),
        }
    }

    #[test]
    fn flatten_orders_messages_deduplicates_and_keeps_older_at_bottom() {
        let (m1, m2, m3, m4) = (MessageId::new(), MessageId::new(), MessageId::new(), MessageId::new());
        let mut records = HashMap::new();
        records.insert(m1, stub_record(m1, "Cường", "Báo cáo", 1_000));
        records.insert(m2, stub_record(m2, "Anh", "Zalo", 2_000));
        records.insert(m3, stub_record(m3, "Bình", "Án lệ", 3_000));
        // A 3-message thread plus a second thread repeating m2 (must deduplicate).
        let t1 = stub_thread(vec![m1, m2, m3], 3_000);
        let t2 = stub_thread(vec![m2], 2_000);
        let threads = vec![t1.clone(), t2];

        assert_eq!(flatten(&threads, &records, ThreadSort::DateDesc), vec![m3, m2, m1]);
        assert_eq!(flatten(&threads, &records, ThreadSort::DateAsc), vec![m1, m2, m3]);
        assert_eq!(flatten(&threads, &records, ThreadSort::Sender), vec![m2, m3, m1]);
        assert_eq!(flatten(&threads, &records, ThreadSort::Subject), vec![m1, m2, m3]);

        // Loading an older message appends at the end in DateDesc so the visible top never jumps.
        records.insert(m4, stub_record(m4, "Dũng", "Cũ hơn", 500));
        let with_older = vec![t1, stub_thread(vec![m4], 500)];
        let flat = flatten(&with_older, &records, ThreadSort::DateDesc);
        assert_eq!(flat, vec![m3, m2, m1, m4], "newer prefix stays fixed at the top and older appends at the bottom");
    }

    #[test]
    fn bulk_targets_and_toggle_read_target_cover_grouped_flat_and_search() {
        let (m1, m2, m3, m4) = (MessageId::new(), MessageId::new(), MessageId::new(), MessageId::new());
        let t1 = stub_thread(vec![m1, m2], 2_000);
        let t2 = stub_thread(vec![m2, m3], 3_000);
        let threads = vec![t1.clone(), t2.clone()];

        // Grouped: expands selected threads to all their messages without duplicates.
        let sel_grouped: HashSet<RowKey> = [RowKey::Thread(t1.id), RowKey::Thread(t2.id)].into_iter().collect();
        assert_eq!(bulk_targets(&sel_grouped, &threads, true), vec![m1, m2, m3]);

        // Flat: returns only the selected message IDs.
        let sel_flat: HashSet<RowKey> = [RowKey::Message(m1), RowKey::Message(m3)].into_iter().collect();
        assert_eq!(bulk_targets(&sel_flat, &threads, false), vec![m1, m3]);

        // Search hit (not in `threads`): still included.
        let sel_hit: HashSet<RowKey> = [RowKey::Message(m4)].into_iter().collect();
        assert_eq!(bulk_targets(&sel_hit, &threads, false), vec![m4]);

        // Toggle read target: unread > 0 -> mark read (true), else mark unread (false).
        assert!(!toggle_read_target(0));
        assert!(toggle_read_target(1));
        assert!(toggle_read_target(5));
    }

    #[test]
    fn older_loaded_updates_paging_ignores_stale_folder_and_handles_errors() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.mailbox.is_some() && !app.threads.is_empty());
        let inbox = rig.app.mailbox.unwrap();
        let other = MailboxId::new();

        // Simulate in-flight LoadOlder for inbox.
        rig.app.paging = OlderPaging::new(Some((account, inbox)));
        rig.app.paging.in_flight = true;
        rig.app.paging.armed = false;
        let limit_before = rig.app.paging.local_limit;

        // Stale answer from another folder is ignored.
        rig.app.on_done(
            Tag::Older(account, other),
            Done::Command(CommandResult::OlderLoaded { loaded: 5, more_on_server: false }),
        );
        assert!(rig.app.paging.in_flight, "stale folder result must not clear current in_flight");
        assert!(!rig.app.paging.exhausted);
        assert_eq!(rig.app.paging.local_limit, limit_before);

        // Real answer with loaded = 3, more_on_server = false.
        rig.app.on_done(
            Tag::Older(account, inbox),
            Done::Command(CommandResult::OlderLoaded { loaded: 3, more_on_server: false }),
        );
        assert!(!rig.app.paging.in_flight);
        assert!(rig.app.paging.exhausted);
        assert_eq!(rig.app.paging.local_limit, limit_before + 3);
        let ctx = PagingContext {
            searching: false,
            label_view: false,
            sort: ThreadSort::DateDesc,
            has_server: true,
            first_syncing: false,
        };
        assert_eq!(next_page(&rig.app.paging, true, rig.app.threads.len(), ctx), PageStep::None);

        // loaded == 0 && more_on_server == true leaves armed = false so it never loops.
        rig.app.paging = OlderPaging::new(Some((account, inbox)));
        rig.app.paging.in_flight = true;
        rig.app.on_done(
            Tag::Older(account, inbox),
            Done::Command(CommandResult::OlderLoaded { loaded: 0, more_on_server: true }),
        );
        assert!(!rig.app.paging.in_flight && !rig.app.paging.exhausted && !rig.app.paging.armed);
        assert_eq!(next_page(&rig.app.paging, true, rig.app.threads.len(), ctx), PageStep::None);

        // InvalidInput marks exhausted silently (no toast).
        rig.app.toasts.clear();
        rig.app.paging = OlderPaging::new(Some((account, inbox)));
        rig.app.paging.in_flight = true;
        rig.app.on_error(
            Tag::Older(account, inbox),
            &ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Mailbox },
        );
        assert!(rig.app.paging.exhausted && !rig.app.paging.in_flight && rig.app.toasts.is_empty());

        // Transient failure: first time arms without toast, second time shows an error toast.
        rig.app.paging = OlderPaging::new(Some((account, inbox)));
        rig.app.paging.in_flight = true;
        rig.app.on_error(Tag::Older(account, inbox), &ErrorCode::NetworkUnavailable);
        assert!(rig.app.paging.armed && !rig.app.paging.in_flight && rig.app.toasts.is_empty());
        rig.app.paging.in_flight = true;
        rig.app.on_error(Tag::Older(account, inbox), &ErrorCode::NetworkUnavailable);
        assert!(rig.app.paging.armed && rig.app.toasts.iter().any(|t| t.error));
    }

    #[test]
    fn f5_refreshes_quietly_and_first_sync_reloads_progressively_without_toast() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.mailbox.is_some() && !app.threads.is_empty());
        rig.app.toasts.clear();

        // F5 / trigger_refresh reloads quietly with no success toast.
        let fetches_before = rig.app.fetches;
        rig.app.trigger_refresh();
        assert!(rig.app.fetches > fetches_before, "refresh queried the list again");
        assert!(rig.app.toasts.is_empty(), "refresh does not show a success toast");
        // Successful SyncNow via Tag::Changed { toast: "" } also produces no toast.
        rig.app.on_done(
            Tag::Changed { toast: String::new(), reread: None },
            Done::Command(CommandResult::Synced { report: vietmail_engine::SyncReport::default() }),
        );
        assert!(rig.app.toasts.is_empty());

        // First sync: periodically triggers quiet reload without re-running active search.
        rig.search_a_message();
        rig.app.dirty = false;
        rig.app.dirty_quiet = false;
        let search_before = rig.app.search_request;
        let fetches_before = rig.app.fetches;
        rig.app.syncing.push((account, "test@vietsoft.vn".into()));
        rig.app.last_progressive = Instant::now().checked_sub(PROGRESSIVE_REFRESH).unwrap();
        rig.app.last_refresh = Instant::now().checked_sub(REFRESH_DEBOUNCE).unwrap();
        rig.app.handle(&rig.ctx);
        assert!(rig.app.fetches > fetches_before, "progressive reload fetched the list");
        assert_eq!(rig.app.search_request, search_before, "progressive reload does not re-run search");

        // Finishing FirstSync removes syncing entry with no "Đã đồng bộ" toast.
        rig.app.toasts.clear();
        rig.app.on_done(
            Tag::FirstSync(account),
            Done::Command(CommandResult::Synced {
                report: vietmail_engine::SyncReport { new_messages: 12, ..Default::default() },
            }),
        );
        assert!(rig.app.syncing.is_empty());
        assert!(rig.app.toasts.is_empty(), "FirstSync no longer shows a synced toast");
    }

    #[test]
    fn archive_from_reading_pane_and_list_offers_undo_that_restores_to_inbox() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.mailbox.is_some()
                && !app.records.is_empty()
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Inbox))
        });
        let inbox =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)).map(|m| m.record.id).unwrap();
        let target = rig.app.records.values().find(|r| r.mailboxes.contains(&inbox)).map(|r| r.id).expect("a message");
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let folders = move || {
            let q = Query::Message { account, message: target };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!("the message is still stored")
            };
            r.mailboxes
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not apply archive/unarchive");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // 1. Reading-pane archive produces 5-second Hoàn tác toast and UnarchiveMessage brings it back.
        rig.app.open = vec![target];
        rig.app.on_read_intent(target, ReadIntent::Archive);
        assert!(rig.app.open.is_empty());
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("archive undo toast");
        assert_eq!(undo, UndoAction::Archive { account, messages: vec![target] });
        wait(&mut rig, &|| !folders().contains(&inbox));

        rig.app.undo_archive(&undo);
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        wait(&mut rig, &|| folders().contains(&inbox));

        // 2. List hover/bulk archive reuses the same UndoAction::Archive flow.
        rig.app.toasts.clear();
        rig.app.apply_row_action(account, RowKey::Message(target), vec![target], 0, widgets::RowAction::Archive);
        let undo2 = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("list archive undo toast");
        assert_eq!(undo2, UndoAction::Archive { account, messages: vec![target] });
        wait(&mut rig, &|| !folders().contains(&inbox));

        rig.app.undo_archive(&undo2);
        wait(&mut rig, &|| folders().contains(&inbox));
    }

    #[test]
    fn bulk_move_and_label_apply_to_every_selected_message_and_undo() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.records.len() >= 2
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Inbox))
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Junk))
        });
        let role = |app: &DesktopApp, role| {
            app.mailboxes.iter().find(|m| m.record.role == Some(role)).map(|m| m.record.id).unwrap()
        };
        let (inbox, junk) = (role(&rig.app, MailboxRole::Inbox), role(&rig.app, MailboxRole::Junk));
        let mut ids: Vec<MessageId> =
            rig.app.records.values().filter(|r| r.mailboxes.contains(&inbox)).map(|r| r.id).collect();
        ids.sort();
        let (a, b) = (ids[0], ids[1]);
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let stored = move |message| {
            let q = Query::Message { account, message };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!("the message is still stored")
            };
            r
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not apply the bulk action");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // Di chuyển: both go to Thư rác, one "Hoàn tác" brings both back.
        rig.app.move_messages(account, vec![a, b], junk);
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("Hoàn tác");
        assert_eq!(
            undo,
            UndoAction::Move {
                account,
                moves: vec![FolderMove { message: a, from: inbox, to: junk }, FolderMove { message: b, from: inbox, to: junk }]
            }
        );
        assert!(rig.app.toasts.iter().any(|t| t.text.starts_with("Đã chuyển 2 thư tới ")));
        wait(&mut rig, &|| [a, b].iter().all(|m| stored(*m).mailboxes.contains(&junk)));
        rig.app.undo_trash(&undo);
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        wait(&mut rig, &|| [a, b].iter().all(|m| stored(*m).mailboxes == [inbox].into()));

        // Gắn nhãn: a first, then a and b; "Hoàn tác" only takes it off b, which lacked it.
        let label = "Dự án Hà Nội";
        let keyword = vietmail_model::label_keyword(label).unwrap();
        let labelled = |m| stored(m).keywords.contains(&keyword);
        rig.app.toasts.clear();
        rig.app.label_messages(account, vec![a], label.to_owned());
        wait(&mut rig, &|| labelled(a));
        rig.app.reload(false);
        rig.until(|app| app.has_label(a, label));
        assert!(rig.app.label_choices().iter().any(|l| l == label), "offered in the bulk menu from now on");

        rig.app.toasts.clear();
        rig.app.label_messages(account, vec![a, b], label.to_owned());
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("Hoàn tác");
        assert_eq!(undo, UndoAction::Label { account, label: label.to_owned(), messages: vec![b] });
        wait(&mut rig, &|| labelled(b));
        rig.app.undo_label(&undo);
        wait(&mut rig, &|| !labelled(b));
        assert!(labelled(a), "the label a already had stays");

        // Everything already labelled: nothing to undo, just a note.
        rig.app.toasts.clear();
        rig.app.label_messages(account, vec![a], label.to_owned());
        assert!(rig.app.toasts.iter().all(|t| t.undo.is_none()));
        assert!(rig.app.toasts.iter().any(|t| t.text.contains("đã có nhãn")));
    }

    #[test]
    fn a_confirmed_rewrite_saves_the_draft_then_asks_the_engine_and_reports_its_answer() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let draft = rig.new_draft();
        rig.compose().text = "Em chao co, em xin nop bai muon.".into();
        // No AI set up: nothing is offered.
        rig.app.tick_compose();
        assert_eq!(rig.compose().server_schedule, None, "the sample account cannot hold scheduled mail");
        assert!(!rig.compose().rewrite.offered());
        let provider = ActiveProvider { kind: vietmail_core_types::AiProviderKind::OpenAi, model: "gpt".into() };
        rig.app.ai.insert(account, (0, AiStatus::Ready(provider)));
        rig.app.tick_compose();
        assert!(rig.compose().rewrite.offered());
        let text = rig.compose().text.clone();
        rig.compose().rewrite.choose(&text, false);
        rig.compose().rewrite.answer(true, account, draft, &text);
        assert!(rig.compose().rewrite.busy());
        rig.app.tick_compose();
        // The engine has no key for this account: the rewrite fails, the text stays.
        rig.until(|app| app.compose.as_ref().is_some_and(|c| !c.rewrite.busy()));
        assert_eq!(rig.compose().text, text);
        assert_eq!(rig.stored(draft).content.text, text, "the latest text was saved before asking");
    }

    #[test]
    fn a_send_scheduled_on_this_machine_says_it_needs_vietmail_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.new_draft();
        rig.compose().to.push(vietmail_core_types::EmailAddress::new("binh.tran@vietsoft.vn"));
        rig.compose().subject = "Hẹn gửi".into();
        rig.compose().text = "Nội dung".into();
        let at = crate::send_later::at_local(2031, 1, 2, 8, 0).unwrap();
        rig.app.on_compose_intent(ComposeIntent::SendAt { at });
        rig.until(|app| app.compose.is_none());
        let toast = rig.app.toasts.iter().find(|t| t.text.starts_with("Đã hẹn gửi")).expect("a toast");
        assert!(toast.text.contains("02/01/2031 08:00"), "{}", toast.text);
        assert!(toast.text.contains(crate::send_later::ONLY_WHILE_OPEN), "{}", toast.text);
    }

    #[test]
    fn tao_thu_in_the_student_template_form_opens_the_draft_with_the_typed_fields() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        theme::install(&rig.ctx, false);
        rig.until(|app| !app.templates.is_empty());
        let info = rig.app.templates.iter().find(|t| t.id == "xin-phep-nghi").unwrap().clone();
        let mut form = crate::template_fill::TemplateForm::new(&info);
        form.set("ho_ten", "Nguyễn Văn An");
        rig.app.template_form = Some(form);
        let frame = |rig: &mut Rig, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut out = rig.ctx.run_ui(input, |ui| rig.app.windows(&ui.ctx().clone()));
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let _ = frame(&mut rig, Vec::new());
        let texts = frame(&mut rig, Vec::new());
        assert!(texts.iter().any(|(t, _)| t == "Mã số sinh viên"), "the form lists the fields");
        let at = texts.iter().find(|(t, _)| t == crate::template_fill::CREATE).expect("Tạo thư").1.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(&mut rig, vec![egui::Event::PointerMoved(at)]);
        let _ = frame(&mut rig, vec![button(true)]);
        let _ = frame(&mut rig, vec![button(false)]);
        assert!(rig.app.template_form.is_none(), "the form closes");
        rig.until(|app| app.compose.is_some());
        let c = rig.compose();
        assert!(c.subject.ends_with("Nguyễn Văn An - [Mã số sinh viên]"), "{}", c.subject);
        assert!(c.text.contains("Em là Nguyễn Văn An,"), "{}", c.text);
    }

    #[test]
    fn no_recognizer_for_dictation_explains_and_greys_out_the_menu_item() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        assert!(!rig.app.speech.no_recognizer);
        rig.app.dictation_error(draft, &ErrorCode::MicrophonePermissionDenied);
        assert!(!rig.app.speech.no_recognizer, "a permission problem can be fixed: the item stays");
        let missing = ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SpeechRecognition };
        rig.app.dictation_error(draft, &missing);
        assert!(rig.app.speech.no_recognizer);
        assert!(rig.app.toasts.iter().any(|t| t.text == texts::DICTATION_NO_VIETNAMESE));
    }

    #[test]
    fn opening_settings_connects_the_own_keys_panel() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.app.open_settings();
        assert!(rig.app.settings.as_ref().is_some_and(|s| s.own_keys.available()));
    }

    #[test]
    fn a_clicked_notification_opens_its_message_and_ignores_unknown_accounts() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.until(|app| app.mailbox.is_some() && !app.threads.is_empty());
        let account = rig.account;
        let before = (rig.app.account, rig.app.mailbox, rig.app.open.clone());
        rig.app.activate(AccountId::new(), Some(MessageId::new()));
        assert_eq!((rig.app.account, rig.app.mailbox, rig.app.open.clone()), before, "unknown account: nothing moves");

        let message = *rig.app.threads[0].messages.last().unwrap();
        let other = rig.app.mailboxes.iter().find(|m| m.record.role != Some(MailboxRole::Inbox)).unwrap().record.id;
        rig.app.select_mailbox(other);
        rig.app.activate(account, Some(message));
        assert_eq!(rig.app.open, vec![message]);
        let inbox = rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)).map(|m| m.record.id);
        assert_eq!(rig.app.mailbox, inbox, "opened in the Inbox");
    }

    #[test]
    fn a_saved_app_password_clears_the_sign_in_warning() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let active = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            active,
            "an@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::AuthRequired,
        ));
        rig.app.on_event(&DomainEvent::AuthRequired { account: active });
        assert!(!rig.app.can_sync_now(active));
        rig.app.password_updated(active);
        assert!(rig.app.can_sync_now(active), "the account syncs again with the new password");
    }

    #[test]
    fn woken_snoozes_are_toasted_together() {
        assert_eq!(woke_up_text(&[]), None);
        assert_eq!(
            woke_up_text(&[Some("Hợp đồng quý I".into())]).as_deref(),
            Some("Thư \u{201c}Hợp đồng quý I\u{201d} đã quay lại Hộp thư đến.")
        );
        assert_eq!(woke_up_text(&[None]).as_deref(), Some("Một thư tạm ẩn đã quay lại Hộp thư đến."));
        assert_eq!(
            woke_up_text(&[Some("A".into()), None, Some("B".into())]).as_deref(),
            Some("3 thư tạm ẩn đã quay lại Hộp thư đến.")
        );
    }

    #[test]
    fn snooze_schedules_quick_and_picked_times_and_toasts_the_return() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| app.records.len() >= 2);
        let mut ids: Vec<MessageId> = rig.app.records.keys().copied().collect();
        ids.sort();
        let (a, b) = (ids[0], ids[1]);
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let snoozed = move || {
            let q = Query::Snoozed { account };
            let QueryResult::Snoozed { items } = runtime.block_on(host.engine().query(q)).unwrap() else { panic!() };
            items.into_iter().map(|v| (v.message.id, v.wake_at)).collect::<HashMap<_, _>>()
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not snooze");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        // "Cuối tuần" from the reading pane.
        let now = rig.app.clock.now_utc();
        let weekend = reading::SnoozeChoice::Weekend.wake_at(now);
        rig.app.on_read_intent(a, ReadIntent::Snooze { choice: reading::SnoozeChoice::Weekend });
        wait(&mut rig, &|| snoozed().get(&a) == Some(&weekend));

        // "Chọn ngày giờ…" asks first; the picked time is what gets stored.
        rig.app.snooze_messages(account, vec![b], reading::SnoozeChoice::Custom);
        let pick = rig.app.snooze_pick.clone().expect("the calendar opens");
        assert_eq!(pick.messages, [b]);
        assert_eq!(pick.picker, crate::compose::Picker::starting(now));
        assert!(!snoozed().contains_key(&b), "nothing is snoozed before a time is picked");
        let picked = crate::send_later::at_local(2031, 1, 2, 17, 45).unwrap();
        rig.app.snooze_pick = None;
        rig.app.snooze_messages(account, pick.messages, reading::SnoozeChoice::At(picked));
        assert!(rig.app.toasts.iter().any(|t| t.text == "Đã tạm ẩn đến 02/01/2031 17:45."));
        wait(&mut rig, &|| snoozed().get(&b) == Some(&picked));

        // The engine says a snoozed message woke up: one toast naming it.
        rig.app.toasts.clear();
        rig.until(|app| app.snoozed.iter().any(|v| v.message.id == a));
        let subject = rig.app.snoozed.iter().find(|v| v.message.id == a).map(|v| v.message.subject.clone()).unwrap();
        rig.app.on_event(&DomainEvent::SnoozeWokeUp { account, message: a });
        rig.app.handle(&rig.ctx);
        let texts: Vec<&str> = rig.app.toasts.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, [format!("Thư \u{201c}{}\u{201d} đã quay lại Hộp thư đến.", subject.trim())]);
    }

    #[test]
    fn list_delete_reuses_trash_undo_and_asks_before_purging_in_trash() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| {
            app.mailbox.is_some()
                && !app.records.is_empty()
                && app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Trash))
        });
        let inbox = rig.app.mailbox.unwrap();
        let trash =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id).unwrap();
        let target = rig.app.records.values().find(|r| r.mailboxes.contains(&inbox)).map(|r| r.id).expect("a message");
        let (runtime, host) = (Arc::clone(&rig.runtime), Arc::clone(&rig.host));
        let folders = move || {
            let q = Query::Message { account, message: target };
            let QueryResult::Message { message: Some(r) } = runtime.block_on(host.engine().query(q)).unwrap() else {
                panic!("the message is still stored")
            };
            r.mailboxes
        };
        let wait = |rig: &mut Rig, done: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(30);
            while !done() {
                assert!(Instant::now() < deadline, "the engine did not apply list delete");
                rig.app.handle(&rig.ctx);
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        rig.app.selected_rows.insert(RowKey::Message(target));
        rig.app.apply_row_action(account, RowKey::Message(target), vec![target], 0, widgets::RowAction::Delete);
        assert!(!rig.app.selected_rows.contains(&RowKey::Message(target)));
        let undo = rig.app.toasts.iter().find_map(|t| t.undo.clone()).expect("Hoàn tác");
        assert_eq!(undo, UndoAction::Trash { account, moves: vec![FolderMove { message: target, from: inbox, to: trash }] });
        wait(&mut rig, &|| {
            let f = folders();
            f.contains(&trash) && !f.contains(&inbox)
        });

        rig.app.undo_trash(&undo);
        wait(&mut rig, &|| {
            let f = folders();
            f.contains(&inbox) && !f.contains(&trash)
        });

        // In Trash, list delete asks for permanent purge confirmation.
        rig.app.mailbox = Some(trash);
        rig.app.apply_row_action(account, RowKey::Message(target), vec![target], 0, widgets::RowAction::Delete);
        assert_eq!(rig.app.pending_purge, Some((account, vec![target])));
    }

    #[test]
    fn undo_action_expiry_emits_discard_draft_once_and_undo_prevents_it() {
        let now = Instant::now();
        let account = AccountId::new();
        let draft = DraftId::new();
        let discard = UndoAction::DiscardDraft {
            account,
            draft,
            message: Some(MessageId::new()),
            content: Box::new(DraftContent::default()),
        };
        let send = UndoAction::Send(UndoTarget { account, item: OutboxItemId::new(), draft });
        let make = |until: Instant, undo: UndoAction| Toast {
            text: "t".into(),
            error: false,
            until,
            undo: Some(undo),
            sending: None,
            detail: None,
            show_detail: false,
        };

        // Before expiry: nothing fires.
        let mut toasts = vec![make(now + Duration::from_secs(5), discard.clone()), make(now + Duration::from_secs(5), send)];
        assert!(drain_expired_toasts(&mut toasts, now).is_empty());
        assert_eq!(toasts.len(), 2);

        // After expiry: DiscardDraft fires once; Send has no expire command.
        let expired = drain_expired_toasts(&mut toasts, now + Duration::from_secs(6));
        let cmds: Vec<Command> = expired.into_iter().filter_map(UndoAction::expire).collect();
        assert_eq!(cmds, vec![Command::DiscardDraft { account, draft }]);
        assert!(toasts.is_empty());
        assert!(drain_expired_toasts(&mut toasts, now + Duration::from_secs(10)).is_empty());

        // Undone before expiry: toast removed -> never fires DiscardDraft.
        let mut toasts = vec![make(now + Duration::from_secs(5), discard.clone())];
        toasts.retain(|t| t.undo.as_ref() != Some(&discard));
        assert!(drain_expired_toasts(&mut toasts, now + Duration::from_secs(10)).is_empty());
    }

    #[test]
    fn autosave_stores_content_without_manual_save_and_without_toast() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();
        rig.app.toasts.clear();

        let c = rig.compose();
        c.to.push(vietmail_core_types::EmailAddress::new("binh.tran@vietsoft.vn"));
        c.subject = "Tự động lưu".into();
        c.text = "Nội dung vừa gõ xong.".into();
        c.touch(Instant::now().checked_sub(crate::compose::AUTOSAVE_IDLE).unwrap());

        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.saved_at.is_some() && !c.autosaving));
        let c = rig.compose();
        assert!(!c.busy && !c.has_unsaved_changes() && !c.autosave_error && c.needs_sync_kick);
        assert!(rig.app.toasts.is_empty(), "autosave shows no toast: {:?}", rig.app.toasts.len());
        let stored = rig.stored(draft);
        assert_eq!(stored.content.subject, "Tự động lưu");
        assert_eq!(stored.content.text, "Nội dung vừa gõ xong.");

        // InvalidTransition (draft already in outbox) is ignored silently.
        rig.compose().autosaving = true;
        rig.app.on_error(
            Tag::Autosaved { draft },
            &ErrorCode::InvalidTransition { from: "outbox".into(), to: "draft".into() },
        );
        assert!(!rig.compose().autosaving && !rig.compose().autosave_error && rig.app.toasts.is_empty());

        // Other errors show the inline footer flag without spamming a toast.
        rig.compose().autosaving = true;
        rig.app.on_error(Tag::Autosaved { draft }, &ErrorCode::NetworkUnavailable);
        assert!(!rig.compose().autosaving && rig.compose().autosave_error && rig.app.toasts.is_empty());
    }

    #[test]
    fn closing_a_fresh_untouched_draft_leaves_nothing_stored() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let list_drafts = |rig: &Rig| -> Vec<Draft> {
            let QueryResult::Drafts { drafts } =
                rig.runtime.block_on(rig.host.engine().query(Query::Drafts { account })).unwrap()
            else {
                panic!()
            };
            drafts
        };
        assert!(list_drafts(&rig).is_empty());

        // Fresh blank draft closed immediately -> silently discarded, no toast, no stored draft.
        rig.new_draft();
        rig.app.toasts.clear();
        rig.app.close_compose();
        assert!(rig.app.compose.is_none());
        rig.until(|app| app.pending_discards == 0);
        assert!(list_drafts(&rig).is_empty());
        assert!(rig.app.toasts.is_empty(), "silent discard shows no toast");

        // Fresh reply draft (with prefilled recipient, subject and quote) closed untouched -> discarded too.
        rig.until(|app| !app.records.is_empty());
        let msg = *rig.app.records.keys().next().unwrap();
        rig.app.new_draft(DraftKind::Reply { message: msg, all: false });
        rig.until(|app| app.compose.is_some());
        rig.app.close_compose();
        assert!(rig.app.compose.is_none());
        rig.until(|app| app.pending_discards == 0);
        assert!(list_drafts(&rig).is_empty());
    }

    #[test]
    fn sending_during_autosave_sends_the_latest_content() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let draft = rig.new_draft();

        let c = rig.compose();
        c.to.push(vietmail_core_types::EmailAddress::new("binh.tran@vietsoft.vn"));
        c.subject = "Báo cáo".into();
        c.text = "Nội dung cũ".into();
        c.touch(Instant::now().checked_sub(crate::compose::AUTOSAVE_IDLE).unwrap());

        // Kick off background autosave (do not drain yet so `autosaving` is true).
        rig.app.tick_autosave(&rig.ctx, Instant::now());
        assert!(rig.compose().autosaving);

        // User edits further and presses Gửi while autosave is in flight.
        rig.compose().text = "Nội dung mới nhất".into();
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: false });
        assert!(
            matches!(rig.compose().queued_intent, Some(ComposeIntent::Send { acknowledge: false })),
            "send waits for the in-flight autosave"
        );

        // Once autosave settles, the queued Send runs with the newest body.
        rig.until(|app| app.compose.is_none() && app.sending_drafts.is_empty());
        assert!(rig.app.toasts.iter().any(|t| matches!(t.undo, Some(UndoAction::Send(_)))));
        assert_eq!(rig.stored(draft).content.text, "Nội dung mới nhất");
    }

    #[test]
    fn discard_with_undo_hides_row_and_restores_full_reply_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        rig.until(|app| !app.records.is_empty());
        let original = *rig.app.records.keys().next().unwrap();

        rig.app.new_draft(DraftKind::Reply { message: original, all: false });
        rig.until(|app| app.compose.is_some());
        let draft = rig.compose().draft;
        let in_reply_to = rig.stored(draft).in_reply_to.clone();
        assert!(in_reply_to.is_some(), "reply draft carries In-Reply-To");
        let draft_msg = rig.compose().message.expect("draft message in Thư nháp");

        rig.compose().text = "Em phản hồi kèm tài liệu.".into();
        rig.app.attach(account, draft, "Tai lieu.pdf".into(), b"%PDF-1.4".to_vec());
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));

        // Discard closes immediately, hides row, shows 5s undo toast, does NOT delete yet.
        rig.app.on_compose_intent(ComposeIntent::Discard);
        assert!(rig.app.compose.is_none());
        assert!(rig.app.hidden_drafts.contains(&draft_msg));
        let toast = rig.app.toasts.iter().find(|t| matches!(t.undo, Some(UndoAction::DiscardDraft { .. }))).expect("discard undo toast");
        assert_eq!(toast.text, texts::compose::DISCARDED);
        let undo = toast.undo.clone().unwrap();
        assert_eq!(rig.stored(draft).id, draft, "engine still keeps draft during undo window");

        // Hoàn tác unhides row and restores body, attachment and reply metadata.
        rig.app.undo_discard_draft(&undo);
        assert!(!rig.app.hidden_drafts.contains(&draft_msg));
        rig.until(|app| app.compose.is_some());
        let c = rig.compose();
        assert_eq!(c.draft, draft);
        assert!(!c.fresh, "restored draft is not treated as fresh");
        assert_eq!(c.text, "Em phản hồi kèm tài liệu.");
        assert_eq!(c.attachments.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["Tai lieu.pdf"]);
        assert_eq!(rig.stored(draft).in_reply_to, in_reply_to);
    }

    #[test]
    fn discard_expiry_and_desktop_close_send_discard_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let list_drafts = |rig: &Rig| -> Vec<Draft> {
            let QueryResult::Drafts { drafts } =
                rig.runtime.block_on(rig.host.engine().query(Query::Drafts { account })).unwrap()
            else {
                panic!()
            };
            drafts
        };

        // 1. Toast expiry dispatches DiscardDraft.
        let first = rig.new_draft();
        rig.compose().text = "Nháp bỏ đi".into();
        rig.app.on_compose_intent(ComposeIntent::Discard);
        assert!(list_drafts(&rig).iter().any(|d| d.id == first));
        for t in &mut rig.app.toasts {
            if matches!(t.undo, Some(UndoAction::DiscardDraft { .. })) {
                t.until = Instant::now().checked_sub(Duration::from_secs(1)).unwrap();
            }
        }
        rig.until(|app| app.pending_discards == 0 && app.toasts.is_empty());
        assert!(list_drafts(&rig).is_empty(), "expired discard removed the draft");
        assert!(rig.app.hidden_drafts.is_empty());

        // 2. Closing the desktop app while a discard toast is pending flushes DiscardDraft before exit.
        let second = rig.new_draft();
        rig.compose().text = "Nháp bỏ trước khi thoát".into();
        rig.app.on_compose_intent(ComposeIntent::Discard);
        assert!(list_drafts(&rig).iter().any(|d| d.id == second));
        assert!(matches!(rig.app.desktop_close(true), Some(egui::ViewportCommand::CancelClose)));
        rig.until(|app| app.pending_discards == 0);
        assert!(matches!(rig.app.desktop_close(false), Some(egui::ViewportCommand::Close)));
        assert!(list_drafts(&rig).is_empty(), "desktop_close flushed pending discard before exit");
    }

    #[test]
    fn clicking_a_row_in_thu_nhap_opens_compose_without_opening_reader() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;

        let draft = rig.new_draft();
        rig.fill();
        rig.app.close_compose();
        rig.until(|app| app.compose.is_none());
        let draft_msg = rig.stored(draft).message.expect("draft copy in Thư nháp");

        rig.until(|app| app.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Drafts)));
        let drafts_mb =
            rig.app.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Drafts)).unwrap().record.id;
        rig.app.select_mailbox(drafts_mb);
        rig.until(|app| app.threads.iter().any(|t| t.messages.contains(&draft_msg)) && app.records.contains_key(&draft_msg));
        let thread = rig.app.threads.iter().find(|t| t.messages.contains(&draft_msg)).unwrap().clone();

        assert!(rig.app.open.is_empty());
        assert!(rig.app.is_draft(rig.app.records.get(&draft_msg).unwrap()), "quick_reply_box is suppressed for drafts");
        rig.app.open_list_row(account, Some(thread.id), thread.messages.clone());
        rig.until(|app| app.compose.is_some());
        assert!(rig.app.open.is_empty(), "clicking a draft does not open the reading pane");
        assert_eq!(rig.compose().draft, draft);
        assert_filled(&rig.compose().content());
    }

    fn stub_account_view(
        id: AccountId,
        addr: &str,
        provider: vietmail_core_types::ProviderKind,
        status: AccountStatus,
    ) -> AccountView {
        let mut record = AccountRecord::new(vietmail_core_types::EmailAddress::new(addr), provider);
        record.id = id;
        AccountView { record, status, unread: 0 }
    }

    #[test]
    fn sync_state_transitions_require_reliable_signals_and_avoid_toast_spam() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.until(|app| app.mailbox.is_some());
        let offline_account = rig.account;

        // Sample mailbox starts Offline: F5 refreshes local views quietly without starting a
        // doomed SyncNow or showing an error toast.
        assert_eq!(
            rig.app.sync_display(offline_account),
            Some(texts::sync::SyncDisplay::Offline { can_reconnect_google: false })
        );
        assert!(!rig.app.can_sync_now(offline_account));
        rig.app.toasts.clear();
        let reqs_before = rig.app.sync_requests;
        rig.app.trigger_refresh();
        assert_eq!(rig.app.sync_requests, reqs_before, "offline account does not dispatch SyncNow");
        assert!(rig.app.toasts.is_empty());

        // Add an Active Gmail account: before any reliable SyncCompleted signal, it is Pending
        // with no fake timestamp.
        let active = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            active,
            "an@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::Active,
        ));
        rig.app.account = Some(active);
        assert_eq!(rig.app.sync_display(active), Some(texts::sync::SyncDisplay::Pending));
        assert!(rig.app.can_sync_now(active));

        // Manual refresh (Làm mới / F5) enters Syncing; a second press while in flight does not
        // issue a duplicate SyncNow.
        rig.app.trigger_refresh();
        let first_req = rig.app.sync_requests;
        assert!(first_req > reqs_before);
        assert_eq!(
            rig.app.sync_display(active),
            Some(texts::sync::SyncDisplay::Syncing { last_success: None })
        );
        assert!(!rig.app.can_sync_now(active), "in-flight manual sync prevents duplicate SyncNow");
        rig.app.trigger_refresh();
        assert_eq!(rig.app.sync_requests, first_req);

        // Reliable SyncCompleted settles Syncing -> Synced with a real timestamp and zero toasts.
        rig.app.toasts.clear();
        rig.app.on_event(&DomainEvent::SyncCompleted {
            account: active,
            report: vietmail_engine::SyncReport { ops_pending: 1, ..Default::default() },
        });
        let first_synced_at = match rig.app.sync_display(active) {
            Some(texts::sync::SyncDisplay::Synced { last_success, ops_pending: 1 }) => last_success,
            other => panic!("expected Synced with real timestamp, got {other:?}"),
        };
        assert!(rig.app.toasts.is_empty(), "successful sync never spams a toast");
        assert!(rig.app.can_sync_now(active));

        // Transient NetworkUnavailable: immediate NetworkOffline state (preserving last_success),
        // toast ONLY once on the 3rd consecutive failure, silent on 1, 2, 4, 5.
        for attempt in 1..=5 {
            rig.app.on_event(&DomainEvent::SyncFailed { account: active, error: ErrorCode::NetworkUnavailable });
            assert_eq!(
                rig.app.sync_display(active),
                Some(texts::sync::SyncDisplay::NetworkOffline { last_success: Some(first_synced_at) })
            );
            let expected_toasts = usize::from(attempt >= TRANSIENT_SYNC_FAILURES_SHOWN);
            assert_eq!(rig.app.toasts.len(), expected_toasts, "attempt {attempt}");
        }
        // Retry via existing refresh/F5 IS supported from NetworkOffline.
        assert!(rig.app.can_sync_now(active));
        rig.app.trigger_refresh();
        let retry_req = rig.app.sync_requests;
        assert_eq!(
            rig.app.sync_display(active),
            Some(texts::sync::SyncDisplay::Syncing { last_success: Some(first_synced_at) })
        );
        // If retry fails, ManualSync error returns to NetworkOffline without adding a duplicate toast.
        let toasts_before = rig.app.toasts.len();
        rig.app.on_error(Tag::ManualSync { account: active, request: retry_req }, &ErrorCode::NetworkUnavailable);
        assert_eq!(rig.app.toasts.len(), toasts_before, "ManualSync error does not duplicate SyncFailed toast");
        assert_eq!(
            rig.app.sync_display(active),
            Some(texts::sync::SyncDisplay::NetworkOffline { last_success: Some(first_synced_at) })
        );

        // Recovery clears failure state and resets the toast streak.
        rig.app.on_event(&DomainEvent::SyncCompleted {
            account: active,
            report: vietmail_engine::SyncReport::default(),
        });
        assert!(matches!(rig.app.sync_display(active), Some(texts::sync::SyncDisplay::Synced { ops_pending: 0, .. })));

        // Non-transient error (e.g. protocol violation): toasts ONCE for the streak, not on every retry.
        rig.app.toasts.clear();
        let sync_err = ErrorCode::ProtocolViolation { protocol: vietmail_core_types::Protocol::Imap };
        rig.app.on_event(&DomainEvent::SyncFailed { account: active, error: sync_err.clone() });
        rig.app.on_event(&DomainEvent::SyncFailed { account: active, error: sync_err.clone() });
        assert_eq!(rig.app.toasts.len(), 1, "identical non-transient error does not spam toasts");
        assert!(matches!(
            rig.app.sync_display(active),
            Some(texts::sync::SyncDisplay::Error { error, last_success: Some(_) }) if *error == sync_err
        ));
        assert!(rig.app.can_sync_now(active), "retry via F5 stays supported on sync error");

        // AuthRequired: disables SyncNow retry until reauth/resume and transitions back on ResumeAccount.
        rig.app.toasts.clear();
        rig.app.on_event(&DomainEvent::AuthRequired { account: active });
        assert!(rig.app.toasts.is_empty(), "AuthRequired event does not spam duplicate toast");
        assert_eq!(
            rig.app.sync_display(active),
            Some(texts::sync::SyncDisplay::AuthRequired {
                can_reconnect_google: true,
                last_success: rig.app.sync_states.get(&active).and_then(|s| s.last_synced_at),
            })
        );
        assert!(!rig.app.can_sync_now(active), "AuthRequired parks manual SyncNow until reauth");
        rig.app.on_done(Tag::AccountResumed(active), Done::Command(CommandResult::Done));
        assert!(rig.app.can_sync_now(active), "ResumeAccount restores sync capability");
        assert!(matches!(rig.app.sync_display(active), Some(texts::sync::SyncDisplay::Synced { .. })));
    }

    #[test]
    fn sync_state_is_isolated_across_account_switches_and_removal() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.until(|app| app.mailbox.is_some());
        let acc_a = AccountId::new();
        let acc_b = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            acc_a,
            "a@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::Active,
        ));
        rig.app.accounts.push(stub_account_view(
            acc_b,
            "b@vietsoft.vn",
            vietmail_core_types::ProviderKind::GenericImap,
            AccountStatus::Active,
        ));

        // Account A completes sync; Account B stays Pending (no cross-account timestamp leak).
        rig.app.account = Some(acc_a);
        rig.app.on_event(&DomainEvent::SyncCompleted {
            account: acc_a,
            report: vietmail_engine::SyncReport::default(),
        });
        assert!(matches!(rig.app.sync_display(acc_a), Some(texts::sync::SyncDisplay::Synced { .. })));
        assert_eq!(rig.app.sync_display(acc_b), Some(texts::sync::SyncDisplay::Pending));

        // Start manual sync on Account B, then switch back to Account A: states stay isolated.
        rig.app.account = Some(acc_b);
        rig.app.trigger_refresh();
        let req_b = rig.app.sync_requests;
        assert_eq!(rig.app.sync_display(acc_b), Some(texts::sync::SyncDisplay::Syncing { last_success: None }));
        rig.app.select_account(acc_a);
        assert!(matches!(rig.app.sync_display(acc_a), Some(texts::sync::SyncDisplay::Synced { .. })));
        assert_eq!(rig.app.sync_display(acc_b), Some(texts::sync::SyncDisplay::Syncing { last_success: None }));

        // Background failure on Account B affects only Account B and names B in its toast.
        rig.app.toasts.clear();
        for _ in 0..TRANSIENT_SYNC_FAILURES_SHOWN {
            rig.app.on_event(&DomainEvent::SyncFailed { account: acc_b, error: ErrorCode::NetworkUnavailable });
        }
        assert!(matches!(rig.app.sync_display(acc_a), Some(texts::sync::SyncDisplay::Synced { .. })));
        assert_eq!(rig.app.sync_display(acc_b), Some(texts::sync::SyncDisplay::NetworkOffline { last_success: None }));
        assert!(
            rig.app.toasts.iter().any(|t| t.error && t.text.contains("b@vietsoft.vn")),
            "background sync failure names the failing account"
        );

        // Removing Account B clears its sync state; a late ManualSync reply does not resurrect it.
        rig.app.on_done(
            Tag::AccountRemoved { account: acc_b, address: "b@vietsoft.vn".into(), purge: true },
            Done::Command(CommandResult::Done),
        );
        assert!(!rig.app.sync_states.contains_key(&acc_b));
        rig.app.on_done(
            Tag::ManualSync { account: acc_b, request: req_b },
            Done::Command(CommandResult::Synced { report: vietmail_engine::SyncReport::default() }),
        );
        assert!(!rig.app.sync_states.contains_key(&acc_b), "late reply for removed account is ignored");
        assert!(matches!(rig.app.sync_display(acc_a), Some(texts::sync::SyncDisplay::Synced { .. })));
    }

    #[test]
    fn header_renders_compact_sync_state_in_narrow_and_normal_widths() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        rig.until(|app| app.mailbox.is_some());
        theme::install(&rig.ctx, false);
        let active = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            active,
            "an@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::Active,
        ));
        rig.app.account = Some(active);
        rig.app.on_event(&DomainEvent::SyncCompleted {
            account: active,
            report: vietmail_engine::SyncReport::default(),
        });

        let render_texts = |rig: &mut Rig, width: f32| -> Vec<(String, egui::Rect)> {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, 720.0))),
                ..Default::default()
            };
            let mut output = rig.ctx.run_ui(input, |ui| {
                egui::Panel::top("test-header").exact_size(44.0).show(ui, |ui| {
                    rig.app.header(ui);
                });
            });
            let mut texts = Vec::new();
            for clipped in &output.shapes {
                if let egui::Shape::Text(t) = &clipped.shape {
                    texts.push((t.galley.text().to_owned(), t.visual_bounding_rect()));
                }
            }
            output.textures_delta.clear();
            texts
        };

        // Synced state: visible inside viewport bounds in both narrow (960 px) and normal (1280 px).
        let narrow = render_texts(&mut rig, 960.0);
        let narrow_pill = narrow.iter().find(|(t, _)| t.starts_with("Đồng bộ ")).expect("compact synced pill");
        assert!(narrow_pill.1.left() >= 0.0 && narrow_pill.1.right() <= 960.0, "narrow pill fits: {:?}", narrow_pill.1);
        assert_eq!(narrow.iter().filter(|(t, _)| t == "Làm mới").count(), 0, "narrow drops button words");

        let normal = render_texts(&mut rig, 1280.0);
        let normal_pill = normal.iter().find(|(t, _)| t.starts_with("Đã đồng bộ ")).expect("normal synced pill");
        assert!(normal_pill.1.left() >= 0.0 && normal_pill.1.right() <= 1280.0, "normal pill fits: {:?}", normal_pill.1);
        assert_eq!(normal.iter().filter(|(t, _)| t == "Làm mới").count(), 1, "single Refresh control, no duplicate");

        // AuthRequired state: visible in both narrow and normal widths.
        rig.app.on_event(&DomainEvent::AuthRequired { account: active });
        let narrow_auth = render_texts(&mut rig, 960.0);
        assert!(narrow_auth.iter().any(|(t, r)| t == "Cần đăng nhập" && r.left() >= 0.0 && r.right() <= 960.0));
        let normal_auth = render_texts(&mut rig, 1280.0);
        assert!(normal_auth.iter().any(|(t, r)| t == "Cần đăng nhập lại" && r.left() >= 0.0 && r.right() <= 1280.0));
    }

    fn seed_reply_to_message(rig: &Rig, account: AccountId) -> MessageId {
        use vietmail_host::seed::SeedMessage;
        let seed = rig.host.seed();
        let inbox = seed.mailbox(account, MailboxRole::Inbox).unwrap();
        let raw = concat!(
            "From: =?UTF-8?B?TmfGsOG7nWkgZ+G7rWk=?= <sender@example.vn>\r\n",
            "Reply-To: Support <support@example.vn>\r\n",
            "To: An Nguyen <an.nguyen@vietsoft.vn>, Colleague <colleague@vietsoft.vn>\r\n",
            "Cc: Team <team@vietsoft.vn>, an.nguyen@vietsoft.vn\r\n",
            "Subject: =?UTF-8?B?S+G6vyBob+G6oWNoIHR14bqnbg==?=\r\n",
            "Message-ID: <reply-to-test@example.vn>\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n\r\n",
            "Noi dung thu goc.\r\n"
        );
        let msg = SeedMessage {
            from: "sender@example.vn",
            subject: "Kế hoạch tuần",
            received_at: now(),
            raw: raw.as_bytes(),
            keywords: &[Keyword::SEEN],
        };
        seed.message(account, inbox, &msg).unwrap()
    }

    #[test]
    fn inline_reply_opens_under_message_honors_reply_to_and_reply_all_excludes_self() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let msg = seed_reply_to_message(&rig, account);

        // Configure a reply signature on the account.
        let sigs = vietmail_engine::Signatures {
            new_message: Some(vietmail_engine::SignatureBlock { text: "Chữ ký mới".into(), html: String::new() }),
            reply_forward: Some(vietmail_engine::SignatureBlock { text: "An Nguyễn — Trả lời".into(), html: String::new() }),
        };
        rig.runtime
            .block_on(rig.host.engine().execute(Command::SetSignatures { account, signatures: sigs }))
            .unwrap();

        let list_drafts = |rig: &Rig| -> Vec<Draft> {
            let QueryResult::Drafts { drafts } =
                rig.runtime.block_on(rig.host.engine().query(Query::Drafts { account })).unwrap()
            else {
                panic!()
            };
            drafts
        };

        rig.until(|app| app.mailbox.is_some());
        rig.app.read(account, vec![msg]);
        rig.until(|app| app.records.contains_key(&msg));

        // 1. Reply opens inline under `msg`, uses Reply-To, inserts reply signature and quoted history.
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: false });
        rig.until(|app| app.compose.is_some());
        let first_draft = {
            let c = rig.compose();
            assert_eq!(c.inline, Some(InlineTarget { account, message: msg, all: false }));
            let to: Vec<String> = c.to.addresses().into_iter().map(|a| a.addr).collect();
            assert_eq!(to, vec!["support@example.vn"], "Reply honors Reply-To over From");
            assert!(c.cc.addresses().is_empty());
            assert_eq!(c.signature, "An Nguyễn — Trả lời");
            assert!(c.history.contains("Noi dung thu goc."), "quoted text preserved: {:?}", c.history);
            c.draft
        };
        assert_eq!(list_drafts(&rig).len(), 1);

        // Clicking Reply again for the same target keeps the exact same single draft.
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: false });
        assert_eq!(rig.compose().draft, first_draft);
        assert_eq!(list_drafts(&rig).len(), 1);

        // 2. Switching to Reply All discards the untouched Reply draft and excludes own address.
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: true });
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.inline == Some(InlineTarget { account, message: msg, all: true })));
        let c = rig.compose();
        let to: Vec<String> = c.to.addresses().into_iter().map(|a| a.addr).collect();
        let cc: Vec<String> = c.cc.addresses().into_iter().map(|a| a.addr).collect();
        assert_eq!(to, vec!["support@example.vn", "colleague@vietsoft.vn"]);
        assert_eq!(cc, vec!["team@vietsoft.vn"]);
        assert!(
            !to.iter().chain(&cc).any(|a| a.eq_ignore_ascii_case(crate::sample::SAMPLE_ADDRESS)),
            "Reply All must exclude own address: to={to:?}, cc={cc:?}"
        );
        assert!(c.show_cc, "Cc row visible when Reply All carries Cc");
        assert_eq!(list_drafts(&rig).len(), 1, "untouched first reply was discarded, only one draft exists");
    }

    #[test]
    fn inline_reply_expand_keeps_one_draft_recipients_reply_to_signature_attachments_and_5s_undo() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let msg = seed_reply_to_message(&rig, account);
        let sigs = vietmail_engine::Signatures {
            new_message: None,
            reply_forward: Some(vietmail_engine::SignatureBlock { text: "Trân trọng, An".into(), html: String::new() }),
        };
        rig.runtime
            .block_on(rig.host.engine().execute(Command::SetSignatures { account, signatures: sigs }))
            .unwrap();

        rig.until(|app| app.mailbox.is_some());
        rig.app.read(account, vec![msg]);
        rig.until(|app| app.records.contains_key(&msg));
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: true });
        rig.until(|app| app.compose.is_some());

        let draft = rig.compose().draft;
        {
            let c = rig.compose();
            c.text = "Em đã nhận và bổ sung tệp.".into();
            c.reply_to = "an.alt@vietsoft.vn".into();
            c.touch(Instant::now());
        }
        rig.app.attach(account, draft, "Ke hoach.pdf".into(), b"%PDF-1.4 ke hoach".to_vec());
        rig.until(|app| app.compose.as_ref().is_some_and(|c| c.uploads == 0));

        // Expand inline reply to floating compose: exact same single draft, nothing lost.
        rig.app.on_compose_intent(ComposeIntent::Expand);
        {
            let c = rig.compose();
            assert_eq!(c.inline, None, "now in floating compose");
            assert_eq!(c.mode, crate::compose::WindowMode::Normal);
            assert_eq!(c.draft, draft, "same DraftId after expand");
            let to: Vec<String> = c.to.addresses().into_iter().map(|a| a.addr).collect();
            let cc: Vec<String> = c.cc.addresses().into_iter().map(|a| a.addr).collect();
            assert_eq!(to, vec!["support@example.vn", "colleague@vietsoft.vn"]);
            assert_eq!(cc, vec!["team@vietsoft.vn"]);
            assert_eq!(c.reply_to, "an.alt@vietsoft.vn");
            assert_eq!(c.signature, "Trân trọng, An");
            assert_eq!(c.text, "Em đã nhận và bổ sung tệp.");
            assert!(c.history.contains("Noi dung thu goc."));
            assert_eq!(c.attachments.iter().map(|a| a.filename.as_str()).collect::<Vec<_>>(), ["Ke hoach.pdf"]);
        }

        let QueryResult::Drafts { drafts } =
            rig.runtime.block_on(rig.host.engine().query(Query::Drafts { account })).unwrap()
        else {
            panic!()
        };
        assert_eq!(drafts.len(), 1, "expand never creates a duplicate draft");
        assert_eq!(drafts[0].id, draft);

        // Sending from the expanded draft preserves the 5-second undo window.
        rig.app.on_compose_intent(ComposeIntent::Send { acknowledge: false });
        assert!(rig.app.compose.is_none());
        rig.until(|app| app.sending_drafts.is_empty());
        let undo_toast = rig.app.toasts.iter().find(|t| matches!(t.undo, Some(UndoAction::Send(_)))).expect("5s undo toast");
        assert_eq!(undo_toast.text, outbox::TOAST_SENT);
        let stored = rig.stored(draft);
        assert_eq!(stored.content.reply_to, vec![vietmail_core_types::EmailAddress::new("an.alt@vietsoft.vn")]);
        assert_eq!(stored.content.attachments.len(), 1);
    }

    #[test]
    fn inline_reply_prevents_stale_recipients_across_selection_and_account_changes() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let acc_a = rig.account;
        let msg1 = seed_reply_to_message(&rig, acc_a);
        rig.until(|app| app.mailbox.is_some() && !app.records.is_empty());
        let msg2 = rig.app.records.keys().copied().find(|id| *id != msg1).expect("another sample message");

        // Seed a second account in the same store.
        let (acc_b, _) = rig.host.seed().account("binh.tran@vietsoft.vn").unwrap();
        let list_drafts = |rig: &Rig, account: AccountId| -> Vec<Draft> {
            let QueryResult::Drafts { drafts } =
                rig.runtime.block_on(rig.host.engine().query(Query::Drafts { account })).unwrap()
            else {
                panic!()
            };
            drafts
        };

        // Case A: Untouched inline reply on msg1 is silently discarded when selecting msg2.
        rig.app.read(acc_a, vec![msg1]);
        rig.until(|app| app.records.contains_key(&msg1));
        rig.app.on_read_intent(msg1, ReadIntent::Reply { all: false });
        rig.until(|app| app.compose.is_some());
        rig.app.read(acc_a, vec![msg2]);
        assert!(rig.app.compose.is_none(), "untouched inline reply dismissed immediately on selection change");
        rig.until(|app| app.pending_discards == 0);
        assert!(list_drafts(&rig, acc_a).is_empty(), "no orphan draft left behind");

        // Case B: Edited inline reply on msg1 saves to Account A and never leaks when switching to Account B.
        rig.app.read(acc_a, vec![msg1]);
        rig.app.on_read_intent(msg1, ReadIntent::Reply { all: false });
        rig.until(|app| app.compose.is_some());
        let edited_draft = rig.compose().draft;
        rig.compose().text = "Nội dung cần lưu của tài khoản A".into();
        rig.compose().touch(Instant::now());
        rig.app.select_account(acc_b);
        assert_eq!(rig.app.account, Some(acc_b));
        assert!(
            rig.app.compose.as_ref().is_none_or(|c| c.closing && !rig.app.inline_target_valid(c.inline.unwrap())),
            "old account's inline reply is never valid under Account B"
        );
        rig.until(|app| app.compose.is_none());
        let saved = rig.stored(edited_draft);
        assert!(saved.content.text.starts_with("Nội dung cần lưu của tài khoản A"));
        assert!(list_drafts(&rig, acc_b).is_empty());

        // Case C: Selection changes while CreateDraft is still in flight -> stale reply discarded silently.
        rig.app.select_account(acc_a);
        rig.until(|app| app.mailbox.is_some());
        rig.app.read(acc_a, vec![msg1]);
        rig.app.on_read_intent(msg1, ReadIntent::Reply { all: false });
        assert!(rig.app.opening_draft);
        assert_eq!(rig.app.pending_inline, Some(InlineTarget { account: acc_a, message: msg1, all: false }));
        // Switch away to msg2 BEFORE the async CreateDraft reply arrives.
        rig.app.read(acc_a, vec![msg2]);
        assert_eq!(rig.app.pending_inline, None);
        rig.until(|app| !app.opening_draft && app.pending_discards == 0);
        assert!(rig.app.compose.is_none(), "stale in-flight inline reply must never open under msg2");
        assert_eq!(list_drafts(&rig, acc_a).len(), 1, "only the previously saved edited_draft remains");
    }

    #[test]
    fn reading_pane_renders_inline_reply_under_selected_message_without_floating_duplicate() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let msg = seed_reply_to_message(&rig, account);
        theme::install(&rig.ctx, false);

        rig.until(|app| app.mailbox.is_some());
        rig.app.read(account, vec![msg]);
        rig.until(|app| app.records.contains_key(&msg) && app.views.contains_key(&msg));

        let draw = |rig: &mut Rig, include_windows: bool| -> Vec<String> {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 720.0))),
                ..Default::default()
            };
            let mut out = rig.ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    rig.app.reading_pane(ui);
                });
                if include_windows {
                    rig.app.windows(ui.ctx());
                }
            });
            let texts = out
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            out.textures_delta.clear();
            texts
        };

        // Before replying: reply strip offers Trả lời / Trả lời tất cả; no Mở rộng yet.
        let before = draw(&mut rig, true);
        assert!(before.iter().any(|t| t == "Trả lời"), "reply strip shows Trả lời: {before:?}");
        assert!(!before.iter().any(|t| t == texts::compose::EXPAND));

        // Open inline reply under msg: inline card renders with Mở rộng and Reply-To recipient,
        // and windows() does NOT render a duplicate floating compose window.
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: false });
        rig.until(|app| app.compose.is_some());
        let after = draw(&mut rig, true);
        assert!(after.iter().any(|t| t == texts::compose::EXPAND), "inline card exposes Mở rộng: {after:?}");
        assert!(after.iter().any(|t| t == "Support"), "inline card shows Reply-To recipient chip: {after:?}");
        assert_eq!(
            after.iter().filter(|t| t.as_str() == texts::compose::SEND).count(),
            1,
            "inline reply must not duplicate floating compose Send button: {after:?}"
        );

        // Expand into floating compose: reading pane returns to reply strip, windows() draws floating compose.
        // Run two frames so the newly created floating `egui::Area` completes its sizing pass.
        rig.app.on_compose_intent(ComposeIntent::Expand);
        let _ = draw(&mut rig, true);
        let expanded = draw(&mut rig, true);
        assert!(!expanded.iter().any(|t| t == texts::compose::EXPAND));
        assert_eq!(
            expanded.iter().filter(|t| t.as_str() == texts::compose::SEND).count(),
            1,
            "floating compose renders exactly one Send button after expand: {expanded:?}"
        );
    }

    fn render_full_frame(rig: &mut Rig, width: f32, height: f32, ppp: f32) -> Vec<(String, egui::Rect)> {
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(width, height))),
            ..Default::default()
        };
        if let Some(vp) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            vp.native_pixels_per_point = Some(ppp);
        }
        let mut out = rig.ctx.run_ui(input, |ui| {
            let ctx = ui.ctx().clone();
            rig.app.mailbox_ui(ui, &ctx);
            rig.app.windows(&ctx);
        });
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            if let egui::Shape::Text(t) = &clipped.shape {
                let vis = t.visual_bounding_rect().intersect(clipped.clip_rect);
                if vis.width() > 0.0 && vis.height() > 0.0 {
                    texts.push((t.galley.text().to_owned(), vis));
                }
            }
        }
        out.textures_delta.clear();
        texts
    }

    #[test]
    fn adaptive_layout_breakpoints_respect_pane_choice_and_viewport_sizes() {
        // Wide viewports: 1366x768 @ 100% and 125% (1092.8x614.4) keep three columns for Pane::Right.
        assert_eq!(
            compute_layout(egui::vec2(1366.0, 768.0), Pane::Right),
            AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Right }
        );
        assert_eq!(
            compute_layout(egui::vec2(1366.0 / 1.25, 768.0 / 1.25), Pane::Right),
            AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Right }
        );
        // Medium viewports: 960x640 @ 100%, 1366x768 @ 150% (910.7x512), 960x640 @ 125% (768x512)
        // collapse the folder sidebar into a drawer while keeping list + reading pane side by side.
        for size in [egui::vec2(960.0, 640.0), egui::vec2(1366.0 / 1.5, 768.0 / 1.5), egui::vec2(960.0 / 1.25, 640.0 / 1.25)] {
            assert_eq!(
                compute_layout(size, Pane::Right),
                AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Right },
                "two columns at {size:?}"
            );
        }
        // Very narrow viewports: 960x640 @ 150% (640x426.7) and 420x480 switch to single column.
        for size in [egui::vec2(960.0 / 1.5, 640.0 / 1.5), egui::vec2(420.0, 480.0)] {
            assert_eq!(
                compute_layout(size, Pane::Right),
                AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Single },
                "single column at {size:?}"
            );
        }
        // Pane::Bottom stays in force whenever both width and height have room, and collapses cleanly otherwise.
        assert_eq!(
            compute_layout(egui::vec2(960.0, 640.0), Pane::Bottom),
            AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Bottom }
        );
        assert_eq!(
            compute_layout(egui::vec2(1366.0 / 1.5, 768.0 / 1.5), Pane::Bottom),
            AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Bottom }
        );
        assert_eq!(
            compute_layout(egui::vec2(960.0 / 1.5, 640.0 / 1.5), Pane::Bottom),
            AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Single }
        );
        // Pane::Off keeps single-pane reading/list, docking folders when wide enough.
        assert_eq!(
            compute_layout(egui::vec2(960.0, 640.0), Pane::Off),
            AdaptiveLayout { sidebar_docked: true, effective_pane: EffectivePane::Single }
        );
        assert_eq!(
            compute_layout(egui::vec2(640.0, 480.0), Pane::Off),
            AdaptiveLayout { sidebar_docked: false, effective_pane: EffectivePane::Single }
        );
    }

    #[test]
    fn adaptive_layout_renders_within_bounds_across_sizes_and_windows_scaling() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let msg = seed_reply_to_message(&rig, account);
        theme::install(&rig.ctx, false);
        rig.until(|app| app.mailbox.is_some() && !app.threads.is_empty());
        rig.app.read(account, vec![msg]);
        rig.until(|app| app.records.contains_key(&msg) && app.views.contains_key(&msg));

        // Wide (1366x768 @ 100% and @ 125%): three columns (folders + list + reading pane).
        for (w, h, ppp) in [(1366.0, 768.0, 1.0), (1366.0 / 1.25, 768.0 / 1.25, 1.25)] {
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let texts = render_full_frame(&mut rig, w, h, ppp);
            assert!(
                texts.iter().any(|(t, r)| t == "Soạn thư" && r.left() >= 0.0 && r.right() <= w),
                "docked sidebar visible at {w}x{h} ({ppp}x)"
            );
            assert!(
                texts.iter().any(|(t, r)| t == "Kế hoạch tuần" && r.right() <= w && r.bottom() <= h),
                "reading pane visible at {w}x{h} ({ppp}x)"
            );
            assert!(
                !texts.iter().any(|(t, _)| t == "Quay lại"),
                "no Back button in multi-column right pane at {w}x{h}"
            );
        }

        // Two columns (960x640 @ 100%, 1366x768 @ 150%, 960x640 @ 125%): sidebar collapsed,
        // reachable via drawer, reading pane still visible beside list.
        for (w, h, ppp) in [(960.0, 640.0, 1.0), (1366.0 / 1.5, 768.0 / 1.5, 1.5), (960.0 / 1.25, 640.0 / 1.25, 1.25)] {
            rig.app.sidebar_drawer = false;
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let closed = render_full_frame(&mut rig, w, h, ppp);
            assert!(
                !closed.iter().any(|(t, _)| t == "Soạn thư"),
                "sidebar collapsed at {w}x{h} ({ppp}x)"
            );
            assert!(
                closed.iter().any(|(t, r)| t == "Kế hoạch tuần" && r.left() >= 0.0 && r.right() <= w),
                "reading pane visible at {w}x{h} ({ppp}x)"
            );

            // Opening the folder drawer reveals "Soạn thư" and folders cleanly inside viewport bounds.
            rig.app.sidebar_drawer = true;
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let open = render_full_frame(&mut rig, w, h, ppp);
            let compose_btn = open.iter().find(|(t, _)| t == "Soạn thư").expect("drawer shows Soạn thư");
            assert!(
                compose_btn.1.left() >= 0.0 && compose_btn.1.right() <= w && compose_btn.1.bottom() <= h,
                "drawer compose button inside viewport at {w}x{h}: {:?}",
                compose_btn.1
            );
        }

        // Single column (960x640 @ 150% = 640x426.7, and 420x480 minimum): open message shows clear
        // Back button; returning to list shows list rows within bounds.
        rig.app.sidebar_drawer = false;
        for (w, h, ppp) in [(960.0 / 1.5, 640.0 / 1.5, 1.5), (420.0, 480.0, 1.0)] {
            rig.app.single_column_reading = true;
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let reader = render_full_frame(&mut rig, w, h, ppp);
            let back = reader.iter().find(|(t, _)| t == "Quay lại").expect("single-column Back button");
            assert!(
                back.1.left() >= 0.0 && back.1.right() <= w && back.1.top() >= 0.0 && back.1.bottom() <= h,
                "Back button inside viewport at {w}x{h}: {:?}",
                back.1
            );
            assert!(
                reader.iter().any(|(t, r)| t == "Kế hoạch tuần" && r.right() <= w && r.bottom() <= h),
                "message subject visible at {w}x{h}"
            );

            // Returning to list shows list view without Back button.
            rig.app.single_column_reading = false;
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let list = render_full_frame(&mut rig, w, h, ppp);
            assert!(!list.iter().any(|(t, _)| t == "Quay lại"), "list view has no Back button at {w}x{h}");
        }
    }

    #[test]
    fn floating_compose_dialogs_and_toasts_stay_usable_at_narrow_and_scaled_sizes() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        theme::install(&rig.ctx, false);
        rig.until(|app| app.mailbox.is_some());

        // Open a floating compose window and verify Gửi button is completely inside the viewport
        // across wide, medium, scaled and narrow single-column viewports.
        rig.new_draft();
        rig.app.toasts.push(Toast {
            text: "Đã chuyển thư vào Thùng rác.".to_owned(),
            error: false,
            until: Instant::now() + Duration::from_secs(5),
            undo: Some(UndoAction::Archive { account: rig.account, messages: vec![MessageId::new()] }),
            sending: None,
            detail: None,
            show_detail: false,
        });

        for (w, h, ppp) in [
            (1366.0, 768.0, 1.0),
            (960.0, 640.0, 1.0),
            (1366.0 / 1.5, 768.0 / 1.5, 1.5),
            (960.0 / 1.5, 640.0 / 1.5, 1.5),
            (420.0, 480.0, 1.0),
        ] {
            let _ = render_full_frame(&mut rig, w, h, ppp);
            let texts = render_full_frame(&mut rig, w, h, ppp);
            let send = texts.iter().find(|(t, _)| t == texts::compose::SEND).expect("Gửi button visible");
            assert!(
                send.1.left() >= 0.0 && send.1.right() <= w && send.1.top() >= 0.0 && send.1.bottom() <= h,
                "Gửi button inside {w}x{h} ({ppp}x): {:?}",
                send.1
            );
            let undo = texts.iter().find(|(t, _)| t.starts_with("Hoàn tác")).expect("Hoàn tác toast visible");
            assert!(
                undo.1.left() >= 0.0 && undo.1.right() <= w && undo.1.top() >= 0.0 && undo.1.bottom() <= h,
                "Hoàn tác button inside {w}x{h} ({ppp}x): {:?}",
                undo.1
            );
        }

        // Dialogs (Outbox, Settings, Purge confirmation) stay inside narrow viewport bounds.
        rig.app.compose = None;
        rig.app.show_outbox = true;
        rig.app.pending_purge = Some((rig.account, vec![MessageId::new()]));
        let _ = render_full_frame(&mut rig, 420.0, 480.0, 1.0);
        let dialog_texts = render_full_frame(&mut rig, 420.0, 480.0, 1.0);
        let purge = dialog_texts.iter().find(|(t, _)| t == "Xóa vĩnh viễn").expect("purge button visible");
        assert!(
            purge.1.left() >= 0.0 && purge.1.right() <= 420.0 && purge.1.bottom() <= 480.0,
            "purge confirm button inside 420x480: {:?}",
            purge.1
        );
    }

    #[test]
    fn resizing_across_all_breakpoints_preserves_open_message_selection_scroll_inline_reply_and_draft() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let msg = seed_reply_to_message(&rig, account);
        theme::install(&rig.ctx, false);
        rig.until(|app| app.mailbox.is_some() && !app.threads.is_empty());

        let first_thread = rig.app.threads.first().unwrap().id;
        rig.app.pane = Pane::Right;
        rig.app.open_list_row(account, Some(first_thread), vec![msg]);
        rig.until(|app| app.records.contains_key(&msg) && app.views.contains_key(&msg));
        rig.app.selected_rows.insert(RowKey::Thread(first_thread));

        // Open an inline reply with unsaved typed text.
        rig.app.on_read_intent(msg, ReadIntent::Reply { all: false });
        rig.until(|app| app.compose.is_some());
        let reply_draft = rig.compose().draft;
        rig.compose().text = "Nội dung trả lời đang gõ dở".into();
        rig.compose().touch(Instant::now());

        // Simulate a non-zero scroll position in the list and reading pane.
        let _ = render_full_frame(&mut rig, 1366.0, 768.0, 1.0);
        rig.app.list_scroll_y = 140.0;
        rig.app.reading_scroll_y = 85.0;

        // Resize: Wide -> TwoColumn -> OneColumn -> Minimum -> Back to Wide.
        for (w, h) in [(960.0, 640.0), (640.0, 426.0), (420.0, 480.0), (960.0, 640.0), (1366.0, 768.0)] {
            let _ = render_full_frame(&mut rig, w, h, 1.0);
            assert_eq!(rig.app.pane, Pane::Right, "user Pane choice never mutated at {w}x{h}");
            assert_eq!(rig.app.open, vec![msg], "open message preserved at {w}x{h}");
            assert_eq!(rig.app.selected_thread, Some(first_thread), "selected thread preserved at {w}x{h}");
            assert!(rig.app.selected_rows.contains(&RowKey::Thread(first_thread)), "multi-select preserved at {w}x{h}");
            let c = rig.app.compose.as_ref().expect("inline reply preserved");
            assert_eq!(c.draft, reply_draft);
            assert_eq!(c.text, "Nội dung trả lời đang gõ dở");
            assert_eq!(c.inline, Some(InlineTarget { account, message: msg, all: false }));
        }
        // Returning to wide restores the docked sidebar and closes any open drawer.
        assert!(!rig.app.sidebar_drawer);

        // Expand into floating compose draft and resize across breakpoints: draft text and ID survive.
        rig.app.on_compose_intent(ComposeIntent::Expand);
        for (w, h) in [(640.0, 426.0), (420.0, 480.0), (1366.0, 768.0)] {
            let _ = render_full_frame(&mut rig, w, h, 1.0);
            let c = rig.app.compose.as_ref().expect("floating draft preserved");
            assert_eq!(c.draft, reply_draft);
            assert_eq!(c.inline, None);
            assert_eq!(c.text, "Nội dung trả lời đang gõ dở");
        }

        // Scroll offset restoration triggers when transitioning list between LeftPanel and Central.
        rig.app.list_scroll_y = 120.0;
        rig.app.last_list_host = Some(ListHost::LeftPanel);
        rig.app.single_column_reading = false;
        let _ = render_full_frame(&mut rig, 640.0, 426.0, 1.0);
        assert_eq!(rig.app.last_list_host, Some(ListHost::Central));
        assert!(rig.app.restore_list_scroll.is_none(), "saved list scroll offset was consumed by CentralPanel");
    }

    #[test]
    fn quick_filter_chips_search_real_engine_with_vietnam_day_boundaries_and_no_typed_text() {
        use vietmail_host::seed::SeedMessage;
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let seed = rig.host.seed();
        let inbox = seed.mailbox(account, MailboxRole::Inbox).unwrap();

        let vn = |s: &str| texts::parse_local_time(s).unwrap();
        let raw_with_file = concat!(
            "From: Ke Toan <ketoan.filter@vietsoft.vn>\r\n",
            "To: An Nguyen <an.nguyen@vietsoft.vn>\r\n",
            "Subject: =?UTF-8?B?QsOhbyBjYW8gdGjDoW5nIDEy?=\r\n",
            "Message-ID: <filter-att-1@vietsoft.vn>\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: multipart/mixed; boundary=\"b1\"\r\n\r\n",
            "--b1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nNoi dung kem tep.\r\n",
            "--b1\r\nContent-Type: text/plain; name=\"bangke.txt\"\r\nContent-Disposition: attachment; filename=\"bangke.txt\"\r\n\r\nSo lieu.\r\n",
            "--b1--\r\n"
        );
        let raw_plain = concat!(
            "From: Ke Toan <ketoan.filter@vietsoft.vn>\r\n",
            "To: An Nguyen <an.nguyen@vietsoft.vn>\r\n",
            "Subject: Thong bao noi bo\r\n",
            "Message-ID: <filter-plain-2@vietsoft.vn>\r\n",
            "MIME-Version: 1.0\r\n",
            "Content-Type: text/plain; charset=utf-8\r\n\r\nKhong co tep.\r\n"
        );
        // Message A: 15/12/2026 00:30 ICT (= 14/12 17:30 UTC), unread, with attachment.
        let msg_today_att = seed
            .message(
                account,
                inbox,
                &SeedMessage {
                    from: "ketoan.filter@vietsoft.vn",
                    subject: "Báo cáo tháng 12",
                    received_at: vn("15/12/2026 00:30"),
                    raw: raw_with_file.as_bytes(),
                    keywords: &[],
                },
            )
            .unwrap();
        // Message B: 14/12/2026 23:30 ICT (yesterday in Vietnam), seen, no attachment.
        let msg_yesterday_plain = seed
            .message(
                account,
                inbox,
                &SeedMessage {
                    from: "ketoan.filter@vietsoft.vn",
                    subject: "Thông báo nội bộ",
                    received_at: vn("14/12/2026 23:30"),
                    raw: raw_plain.as_bytes(),
                    keywords: &[Keyword::SEEN],
                },
            )
            .unwrap();

        rig.until(|app| app.mailbox.is_some());

        // 1. Chip-only search (no typed text): Từ + Có tệp + Chưa đọc + custom VN date 15/12/2026.
        rig.app.search.clear();
        rig.app.search_filters = SearchFilters {
            has_attachment: true,
            unread: true,
            from: FromFilter::from_text("ketoan.filter@vietsoft.vn"),
            date_range: Some(search::parse_custom_range("15/12/2026", "15/12/2026").unwrap()),
        };
        rig.app.run_search();
        assert_eq!(
            rig.app.submitted_search,
            "has:attachment is:unread from:ketoan.filter@vietsoft.vn after:2026-12-15 before:2026-12-16"
        );
        rig.until(|app| app.hits.is_some());
        let ids: Vec<MessageId> = rig.app.hits.as_ref().unwrap().iter().map(|m| m.id).collect();
        assert_eq!(ids, vec![msg_today_att], "matches 00:30 ICT today and excludes 23:30 ICT yesterday");

        // 2. Typed is:read contradicting active Chưa đọc chip never returns silent 0: chip wins with notice.
        rig.app.search = "is:read".into();
        rig.app.run_search();
        assert!(!rig.app.search_notices.is_empty(), "conflict notice surfaced");
        assert!(!rig.app.submitted_search.contains("is:read"), "contradicting operator stripped");
        rig.until(|app| app.hits.is_some());
        assert!(rig.app.hits.as_ref().unwrap().iter().any(|m| m.id == msg_today_att));

        // 3. Clearing chips one by one restores broader results; clearing all with empty text exits search.
        rig.app.search.clear();
        rig.app.search_filters.has_attachment = false;
        rig.app.search_filters.unread = false;
        rig.app.search_filters.date_range = None;
        rig.app.run_search();
        rig.until(|app| app.hits.is_some());
        let both: Vec<MessageId> = rig.app.hits.as_ref().unwrap().iter().map(|m| m.id).collect();
        assert!(both.contains(&msg_today_att) && both.contains(&msg_yesterday_plain));

        rig.app.search_filters.clear_all();
        rig.app.run_search();
        assert!(rig.app.hits.is_none());
        assert!(rig.app.submitted_search.is_empty());
    }

    #[test]
    fn stale_search_and_server_answers_are_dropped_and_duplicates_are_removed() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let account = rig.account;
        let first_hit = rig.search_a_message();
        let old_rev = rig.app.search_revision;
        let old_req = rig.app.search_request;

        // Change chips (fast user edit) -> bumps revision; old local and server answers must be dropped.
        rig.app.search_filters.unread = true;
        rig.app.run_search();
        let new_rev = rig.app.search_revision;
        assert!(new_rev > old_rev);
        rig.until(|app| app.hits.is_some());
        let current_hits = rig.app.hits.clone().unwrap();

        // Deliver stale local answer from old_rev with a fake extra message: must be ignored.
        let mut fake = first_hit.clone();
        fake.id = MessageId::new();
        rig.app.on_done(
            Tag::Search { revision: old_rev, request: old_req + 999 },
            Done::Query(QueryResult::Messages { messages: vec![fake.clone()] }),
        );
        assert_eq!(rig.app.hits.as_ref().unwrap().len(), current_hits.len(), "stale revision dropped");

        // Switch account: clears search & chips, and late answers for previous account are dropped.
        let other_acc = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            other_acc,
            "other@vietsoft.vn",
            vietmail_core_types::ProviderKind::GenericImap,
            AccountStatus::Active,
        ));
        rig.app.select_account(other_acc);
        assert!(rig.app.search.is_empty() && rig.app.search_filters.is_empty() && rig.app.hits.is_none());
        let stale_req = rig.app.next_fetch();
        rig.app.on_done(
            Tag::Search { revision: new_rev, request: stale_req },
            Done::Query(QueryResult::Messages { messages: vec![first_hit.clone()] }),
        );
        assert!(rig.app.hits.is_none(), "old account search answer never leaks into new account");

        // Switch back and test server search deduplication & staleness on an Active account.
        rig.app.account = Some(other_acc);
        rig.app.search = "test".into();
        rig.app.run_search();
        let active_rev = rig.app.search_revision;
        let mut local_rec = first_hit.clone();
        local_rec.rfc_message_id = Some("dup-123@vietsoft.vn".into());
        let req = rig.app.next_fetch();
        rig.app.on_done(
            Tag::Search { revision: active_rev, request: req },
            Done::Query(QueryResult::Messages { messages: vec![local_rec] }),
        );
        rig.app.run_server_search();
        let srv_req = rig.app.server_search_request;
        assert!(matches!(rig.app.server_search, ServerSearchState::Loading));

        let dup_remote = RemoteMessage {
            server: vietmail_core_types::ServerMessageRef::Jmap { id: vietmail_core_types::JmapEmailId("s1".into()) },
            mailboxes: vec![],
            keywords: vec![],
            server_thread_id: None,
            received_at: first_hit.received_at,
            size: first_hit.size,
            headers: Some(b"Message-ID: <DUP-123@vietsoft.vn>\r\n".to_vec()),
        };
        let unique_remote = RemoteMessage {
            server: vietmail_core_types::ServerMessageRef::Jmap { id: vietmail_core_types::JmapEmailId("s2".into()) },
            mailboxes: vec![],
            keywords: vec![],
            server_thread_id: None,
            received_at: first_hit.received_at,
            size: 1024,
            headers: Some(b"Message-ID: <unique-456@vietsoft.vn>\r\n".to_vec()),
        };
        // Stale server reply (wrong request) is ignored.
        rig.app.on_done(
            Tag::ServerHits { account: other_acc, revision: active_rev, request: srv_req - 1 },
            Done::Query(QueryResult::ServerHits { hits: vec![unique_remote.clone()], total: Some(1) }),
        );
        assert!(matches!(rig.app.server_search, ServerSearchState::Loading));

        // Matching server reply deduplicates against local hits and keeps only unique_remote.
        rig.app.on_done(
            Tag::ServerHits { account: other_acc, revision: active_rev, request: srv_req },
            Done::Query(QueryResult::ServerHits { hits: vec![dup_remote, unique_remote.clone()], total: Some(2) }),
        );
        let ServerSearchState::Loaded(shown) = &rig.app.server_search else {
            panic!("expected Loaded server hits")
        };
        assert_eq!(shown.len(), 1);
        assert_eq!(shown.first().unwrap().server, unique_remote.server);

        // Switching folder clears search and ignores any late server response from before the switch.
        let some_mailbox = MailboxId::new();
        rig.app.select_mailbox(some_mailbox);
        assert!(rig.app.hits.is_none() && matches!(rig.app.server_search, ServerSearchState::Idle));
        rig.app.on_done(
            Tag::ServerHits { account, revision: active_rev, request: srv_req },
            Done::Query(QueryResult::ServerHits { hits: vec![unique_remote], total: Some(1) }),
        );
        assert!(matches!(rig.app.server_search, ServerSearchState::Idle));
    }

    #[test]
    fn offline_search_shows_local_results_and_explains_server_was_not_searched() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        theme::install(&rig.ctx, false);
        let _target = rig.search_a_message();

        // Sample mailbox is Offline: local results show, and UI explicitly states server was not searched.
        assert!(matches!(rig.app.server_search, ServerSearchState::Offline { .. }));
        for (w, h) in [(1366.0, 768.0), (960.0, 640.0), (420.0, 480.0)] {
            let _ = render_full_frame(&mut rig, w, h, 1.0);
            let texts = render_full_frame(&mut rig, w, h, 1.0);
            for chip in ["Có tệp", "Chưa đọc", "Từ…", "Khoảng thời gian"] {
                let item = texts.iter().find(|(t, _)| t == chip).unwrap_or_else(|| panic!("{chip} missing at {w}x{h}"));
                assert!(
                    item.1.left() >= 0.0 && item.1.right() <= w && item.1.bottom() <= h,
                    "chip {chip} inside {w}x{h}: {:?}",
                    item.1
                );
            }
            assert!(
                texts.iter().any(|(t, _)| t.contains("chưa tìm trên máy chủ")),
                "offline search notice visible at {w}x{h}"
            );
        }

        // Network failure during server search on an Active account keeps local hits and switches to Offline notice.
        let online = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            online,
            "online@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::Active,
        ));
        rig.app.account = Some(online);
        rig.app.search = "hop".into();
        rig.app.run_search();
        let rev = rig.app.search_revision;
        rig.app.hits = Some(Vec::new());
        rig.app.run_server_search();
        let req = rig.app.server_search_request;
        rig.app.on_error(Tag::ServerHits { account: online, revision: rev, request: req }, &ErrorCode::NetworkUnavailable);
        assert!(rig.app.hits.is_some(), "local results stay visible after network error");
        assert!(
            matches!(&rig.app.server_search, ServerSearchState::Offline { reason: Some(r) } if r.contains("chưa tìm trên máy chủ"))
        );
    }

    #[test]
    fn server_search_runs_as_you_type_one_at_a_time_and_never_offline() {
        let dir = tempfile::tempdir().unwrap();
        let mut rig = Rig::open(dir.path());
        let online = AccountId::new();
        rig.app.accounts.push(stub_account_view(
            online,
            "online@gmail.com",
            vietmail_core_types::ProviderKind::Gmail,
            AccountStatus::Active,
        ));
        rig.app.account = Some(online);
        let start = Instant::now();

        // Typing settles: the local search runs now, the server one only after the pause.
        rig.app.search = "hop".into();
        rig.app.run_search();
        let before = rig.app.server_search_request;
        assert!(matches!(rig.app.server_search, ServerSearchState::Loading));
        assert!(rig.app.tick_server_search(start).is_some(), "waits for the pause");
        assert_eq!(rig.app.server_search_request, before, "nothing sent while typing may go on");
        let later = start + SERVER_SEARCH_DEBOUNCE + Duration::from_millis(50);
        assert_eq!(rig.app.tick_server_search(later), None);
        let first = rig.app.server_search_request;
        assert_ne!(first, before, "sent once the pause is over");
        assert_eq!(rig.app.tick_server_search(later), None, "sent once only");
        assert_eq!(rig.app.server_search_request, first);

        // A newer search replaces the older one: it waits while the older still runs, and an
        // answer to the older is never shown for the newer.
        rig.app.search = "hop dong".into();
        rig.app.run_search();
        let newer_rev = rig.app.search_revision;
        let much_later = Instant::now() + SERVER_SEARCH_DEBOUNCE + Duration::from_millis(50);
        assert_eq!(rig.app.tick_server_search(much_later), Some(Duration::from_millis(100)));
        assert_eq!(rig.app.server_search_request, first);
        rig.app.on_done(
            Tag::ServerHits { account: online, revision: newer_rev - 1, request: first },
            Done::Query(QueryResult::ServerHits { hits: Vec::new(), total: Some(0) }),
        );
        assert!(matches!(rig.app.server_search, ServerSearchState::Loading), "stale answer dropped");
        assert_eq!(rig.app.tick_server_search(much_later), None);
        assert_ne!(rig.app.server_search_request, first, "the newer search starts once the older answered");

        // Clearing the box cancels a search still waiting for its pause.
        rig.app.search = "bao gia".into();
        rig.app.run_search();
        rig.app.reset_search();
        let sent = rig.app.server_search_request;
        assert_eq!(rig.app.tick_server_search(Instant::now() + Duration::from_secs(5)), None);
        assert_eq!(rig.app.server_search_request, sent);

        // Offline: local results only, the server is never tried and no error appears.
        rig.app.accounts.iter_mut().find(|a| a.record.id == online).unwrap().status = AccountStatus::Offline;
        rig.app.search = "hop".into();
        rig.app.run_search();
        assert!(matches!(rig.app.server_search, ServerSearchState::Offline { reason: None }));
        assert_eq!(rig.app.tick_server_search(Instant::now() + Duration::from_secs(5)), None);
        assert_eq!(rig.app.server_search_request, sent);
    }
}
