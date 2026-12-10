//! The desktop window (VietSoft design, Artboard 7 "VietMail — hộp thư"): a header bar, the
//! sidebar (compose, accounts, folders, labels) | conversation list | reading pane, the compose
//! and add-account windows, the outbox, and toasts (with "Hoàn tác" after sending).
//!
//! Every change goes through `EngineFacade` ([`Command`] / [`Query`]); lists are refreshed from
//! the engine after each change and on every [`DomainEvent`], never patched locally.

mod speech;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use vietmail_core_types::{
    AccountId, DraftId, ErrorCode, ForwardingAlert, ForwardingSource, Keyword, MailboxId, MailboxRole, MessageId,
    OutboxItemId, OutboxState, UtcTimestamp,
};
use vietmail_engine::{
    AccountStatus, AccountView, AttachmentView, Command, CommandResult, DraftKind, MailboxView, MessageView, Query,
    QueryResult, ReportKind, ReviewResolution, SendSchedule, SnoozedView, TemplateInfo, ThreadSort, ThreadView,
};
use vietmail_host::Host;
use vietmail_ports::{BrowserLauncher, Clock, MessageRecord, OutboxItem, Page, RemoteMessage, SystemClock};

use crate::account_form::{self, AccountForm, AuthMethod, FormAction, NewRequest};
use crate::bridge::{Bridge, Done, Update};
use crate::compose::{Compose, ComposeIntent, content_type_for};
use crate::icons::{self, Icon};
use crate::prefs::{Prefs, Theme};
use crate::reading::{self, AiPanel, MessageSummary, ReadContext, ReadIntent};
use crate::settings::{Settings, SettingsIntent};
use crate::texts;
use crate::theme::{self, Palette, Tone};
use crate::veco::{self, VecoState};
use crate::widgets::{self, Kind};

pub use crate::prefs::{Density, Pane};

/// Biggest list page the demo asks for.
const PAGE: Page = Page { offset: 0, limit: 500 };
/// Events closer together than this cause one refresh.
const REFRESH_DEBOUNCE: Duration = Duration::from_millis(250);

/// What a reply belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tag {
    Accounts,
    Mailboxes(AccountId),
    Threads(AccountId, MailboxId),
    /// The account's conversations carrying the label of this display name.
    LabelThreads(AccountId, String),
    Records(AccountId, MailboxId),
    /// One message's record (a label view spans folders whose records were not listed).
    Record(AccountId),
    Read(MessageId),
    Search(u64),
    Outbox(AccountId),
    Drafts(AccountId),
    Templates,
    OpenDraft,
    Saved,
    Sent,
    Discarded,
    Attached {
        filename: String,
    },
    Salutation,
    Spelling,
    /// Scheduled send accepted.
    Scheduled,
    TemplateSaved,
    /// The engine gave back the open draft changed (new sender, cloud links): show it.
    Reopened {
        toast: String,
    },
    Undone {
        account: AccountId,
        draft: DraftId,
    },
    AccountAdded,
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
    OpenVietCalendar,
    /// Answers for the settings window.
    Settings,
    /// A settings change: the note to show when it worked.
    SettingsSaved {
        note: String,
    },
    AccountRemoved,
    /// The settled V-Launcher sign-in.
    Veco,
    LabelNames(AccountId),
    /// The account's own templates (`Templates` folder).
    UserTemplates(AccountId),
    ServerHits(u64),
    /// A server hit downloaded: open it.
    ServerOpened,
    FolderMade,
    Swept,
    Invoices(MessageId),
    Matches(MessageId, u64),
    InvoiceReport {
        path: std::path::PathBuf,
    },
    Snoozed(AccountId),
    Forwarding(AccountId),
    QuickSteps(AccountId),
    /// An AI assistant answer about a message.
    Ai(MessageId),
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

struct Toast {
    text: String,
    error: bool,
    until: Instant,
    undo: Option<(AccountId, OutboxItemId)>,
}

/// Toasts shown at once (the newest; one offering "Hoàn tác" is always among them).
const MAX_TOASTS: usize = 4;

/// Narrowest the folder sidebar gets.
const SIDEBAR_MIN_WIDTH: f32 = 210.0;
/// Narrowest the conversation list gets.
const LIST_MIN_WIDTH: f32 = 280.0;

/// A toast's width: at most 420 points, and always inside the window.
fn toast_width(screen_width: f32) -> f32 {
    (screen_width - 24.0).clamp(160.0, 420.0)
}

/// The header drops its button words below this width (all labelled buttons, the logo and a
/// folder name fit above it); the V-Eco pill needs room of its own.
fn header_compact(width: f32, pill: bool) -> bool {
    width < if pill { 1200.0 } else { 1040.0 }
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
    views: HashMap<MessageId, Result<MessageView, String>>,
    files: HashMap<MessageId, Vec<AttachmentView>>,
    invoices: HashMap<MessageId, Vec<vietmail_engine::EInvoiceView>>,
    matched_files: HashMap<MessageId, Vec<String>>,
    /// The AI assistant's last answer per message (memory only).
    ai: HashMap<MessageId, AiPanel>,
    selected_thread: Option<vietmail_core_types::ThreadId>,
    search: String,
    submitted_search: String,
    search_revision: u64,
    hits: Option<Vec<MessageRecord>>,
    sort: ThreadSort,
    pinned_first: bool,
    /// The Hộp thư đến tab; `None` shows everything.
    focus: Option<vietmail_model::Focus>,
    quick_steps: Vec<vietmail_model::QuickStep>,
    pane: Pane,
    density: Density,
    templates: Vec<TemplateInfo>,
    outbox: Vec<OutboxItem>,
    draft_subjects: HashMap<DraftId, String>,
    show_outbox: bool,
    snoozed: Vec<SnoozedView>,
    show_snoozed: bool,
    /// Forwarding outside the organisation waiting for the user's decision.
    alerts: Vec<ForwardingAlert>,
    compose: Option<Compose>,
    speech: speech::SpeechUi,
    account_form: Option<AccountForm>,
    /// The browser sign-in of the add-account form, while it waits ("Hủy" aborts it).
    oauth_job: Option<tokio::task::AbortHandle>,
    /// The V-Launcher (V-Eco) session: the launch state until `Host::connect_feco` settles it.
    veco: VecoState,
    settings: Option<Settings>,
    folder_dialog: Option<FolderDialog>,
    /// Keyword → display name of the account's labels.
    label_names: Vec<(String, String)>,
    user_templates: Vec<MessageRecord>,
    server_hits: Option<Vec<RemoteMessage>>,
    pending_link: Option<String>,
    toasts: Vec<Toast>,
    dirty: bool,
    last_refresh: Instant,
    /// The dark theme is shown (light by default, as in the design).
    dark: bool,
    /// Seconds a sent message waits in Hộp thư đi, during which "Hoàn tác" brings it back.
    undo_seconds: u32,
    /// Where `ui-prefs.json` and the S/MIME `trust-anchors` folder live.
    data_dir: PathBuf,
    /// The preferences last written to (or read from) `ui-prefs.json`.
    saved_prefs: Prefs,
    /// The open label as (keyword, display name): the list then shows its conversations across
    /// the account ([`Query::ThreadsByLabel`]) instead of the open folder's.
    label: Option<(String, String)>,
    /// The quick reply under the open conversation.
    quick_reply: String,
}

impl DesktopApp {
    /// Builds the app over a running host and asks for the first data. The window's own
    /// preferences (theme, undo-send delay, reading pane, density) are read from `data_dir`;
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
        let ctx = ctx.clone();
        let bridge = Bridge::new(runtime, host, Arc::new(move || ctx.request_repaint()));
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
            views: HashMap::new(),
            files: HashMap::new(),
            invoices: HashMap::new(),
            matched_files: HashMap::new(),
            ai: HashMap::new(),
            selected_thread: None,
            search: String::new(),
            submitted_search: String::new(),
            search_revision: 0,
            hits: None,
            sort: ThreadSort::DateDesc,
            pinned_first: true,
            focus: None,
            quick_steps: Vec::new(),
            pane: prefs.pane,
            density: prefs.density,
            templates: Vec::new(),
            outbox: Vec::new(),
            draft_subjects: HashMap::new(),
            show_outbox: false,
            snoozed: Vec::new(),
            show_snoozed: false,
            alerts: Vec::new(),
            compose: None,
            speech: speech::SpeechUi::default(),
            account_form: None,
            oauth_job: None,
            veco,
            settings: None,
            folder_dialog: None,
            label_names: Vec::new(),
            user_templates: Vec::new(),
            server_hits: None,
            pending_link: None,
            toasts: Vec::new(),
            dirty: false,
            last_refresh: Instant::now(),
            dark: prefs.dark(),
            undo_seconds: prefs.undo_send_seconds,
            data_dir,
            saved_prefs: prefs,
            label: None,
            quick_reply: String::new(),
        };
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

    fn changed(&self, toast: &str, reread: Option<MessageId>, c: Command) {
        self.command(Tag::Changed { toast: toast.to_owned(), reread }, c);
    }

    /// Asks again for everything on screen.
    fn refresh(&mut self) {
        self.dirty = false;
        self.last_refresh = Instant::now();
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

    /// Asks for the conversation list on screen (the open label's, else the open folder's) and
    /// the records it needs.
    fn load_list(&self) {
        let Some(account) = self.account else { return };
        let label = self.label.as_ref().map(|(_, name)| name.as_str());
        let Some((tag, query)) =
            thread_list_query(account, self.mailbox, label, self.sort, self.pinned_first, self.focus)
        else {
            return;
        };
        self.query(tag, query);
        match (label, self.mailbox) {
            (None, Some(mailbox)) => {
                self.query(Tag::Records(account, mailbox), Query::Messages { account, mailbox, page: PAGE });
            }
            // A label spans folders: re-read the open conversation's records one by one.
            _ => {
                for message in &self.open {
                    self.query(Tag::Record(account), Query::Message { account, message: *message });
                }
            }
        }
    }

    fn read(&mut self, account: AccountId, ids: Vec<MessageId>) {
        for id in &ids {
            self.command(Tag::Read(*id), Command::ReadMessage { account, message: *id });
            if !self.records.contains_key(id) {
                // Marked read when the record arrives (`Tag::Record`).
                self.query(Tag::Record(account), Query::Message { account, message: *id });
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
            self.quick_reply.clear();
        }
        self.open = ids;
    }

    fn select_account(&mut self, account: AccountId) {
        if self.account != Some(account) {
            self.account = Some(account);
            self.mailbox = None;
            self.threads.clear();
            self.records.clear();
            self.open.clear();
            self.label_names.clear();
            self.label = None;
            self.clear_search_results();
            self.snoozed.clear();
            self.alerts.clear();
        }
        self.refresh();
    }

    fn select_mailbox(&mut self, mailbox: MailboxId) {
        self.mailbox = Some(mailbox);
        self.label = None;
        self.open.clear();
        self.selected_thread = None;
        self.clear_search_results();
        self.search.clear();
        self.load_list();
    }

    /// Opens a label (its conversations across the account) or, with `None`, goes back to the
    /// open folder.
    fn select_label(&mut self, label: Option<(String, String)>) {
        self.label = label;
        self.threads.clear();
        self.open.clear();
        self.selected_thread = None;
        self.clear_search_results();
        self.search.clear();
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
            self.toasts.push(Toast { text, error, until: Instant::now() + Duration::from_secs(secs), undo: None });
        }
    }

    // ---- replies -----------------------------------------------------------------------

    fn handle(&mut self, ctx: &egui::Context) {
        for update in self.bridge.drain() {
            match update {
                Update::Event(event) => {
                    match &event {
                        vietmail_engine::DomainEvent::SyncFailed { error, .. } => {
                            self.toast(format!("Đồng bộ thất bại: {}", texts::error(error)), true);
                        }
                        vietmail_engine::DomainEvent::ExternalForwardingDetected { target_address, .. } => {
                            self.toast(
                                format!("Cảnh báo: thư đang được tự động chuyển tiếp tới {target_address}"),
                                true,
                            );
                        }
                        _ => {}
                    }
                    self.dirty = true;
                }
                Update::Reply { tag, result } => match result {
                    Ok(done) => self.on_done(tag, done),
                    Err(e) => self.on_error(tag, &e),
                },
            }
        }
        if self.dirty {
            if self.last_refresh.elapsed() >= REFRESH_DEBOUNCE {
                self.refresh();
            } else {
                ctx.request_repaint_after(REFRESH_DEBOUNCE);
            }
        }
    }

    #[allow(clippy::too_many_lines)] // one arm per kind of answer
    fn on_done(&mut self, tag: Tag, done: Done) {
        match (tag, done) {
            (Tag::ImmersiveReader(account, message), Done::Query(QueryResult::ImmersiveReader { document })) => {
                self.open_immersive_reader(account, message, document);
            }
            (Tag::ReadAloud, Done::Query(QueryResult::ReadAloudStatus { status })) => self.update_read_aloud(status),
            (Tag::DictationStarted(draft), Done::Command(CommandResult::Done)) => self.dictation_ready(draft, false),
            (Tag::DictationPaused(draft), Done::Command(CommandResult::Done)) => self.dictation_ready(draft, true),
            (Tag::DictationStopped(draft), Done::Command(CommandResult::Done)) => self.dictation_ended(draft),
            (Tag::DictationPoll(draft), Done::Command(CommandResult::DictationEvents { events })) => {
                self.dictation_events(draft, events);
            }
            (Tag::Accounts, Done::Query(QueryResult::Accounts { accounts })) => {
                self.accounts = accounts;
                let known = self.account.is_some_and(|a| self.accounts.iter().any(|v| v.record.id == a));
                if !known && let Some(first) = self.accounts.first().map(|v| v.record.id) {
                    self.select_account(first);
                }
            }
            (Tag::Mailboxes(account), Done::Query(QueryResult::Mailboxes { mut mailboxes }))
                if Some(account) == self.account =>
            {
                mailboxes.sort_by_key(|m| (role_order(m.record.role), m.record.name.to_lowercase()));
                self.mailboxes = mailboxes;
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
            (Tag::Threads(account, mailbox), Done::Query(QueryResult::Threads { threads, .. }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox && self.label.is_none() =>
            {
                self.threads = threads;
            }
            (Tag::LabelThreads(account, name), Done::Query(QueryResult::Threads { threads, .. }))
                if Some(account) == self.account && self.label.as_ref().is_some_and(|(_, n)| *n == name) =>
            {
                self.threads = threads;
            }
            (Tag::Record(account), Done::Query(QueryResult::Message { message: Some(record) }))
                if Some(account) == self.account =>
            {
                let unseen = !record.keywords.iter().any(|k| k.as_str() == Keyword::SEEN);
                if unseen && self.open.contains(&record.id) && let Ok(seen) = Keyword::new(Keyword::SEEN) {
                    self.command(
                        Tag::Changed { toast: String::new(), reread: None },
                        Command::SetKeyword { account, message: record.id, keyword: seen, set: true },
                    );
                }
                self.records.insert(record.id, record);
            }
            (Tag::Veco, Done::Veco(status)) => self.set_veco(VecoState::from_status(&status)),
            (Tag::Records(account, mailbox), Done::Query(QueryResult::Messages { messages }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox =>
            {
                self.records.extend(messages.into_iter().map(|m| (m.id, m)));
            }
            (Tag::Search(revision), Done::Query(QueryResult::Messages { messages }))
                if revision == self.search_revision =>
            {
                self.records.extend(messages.iter().map(|m| (m.id, m.clone())));
                self.hits = Some(messages);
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
                if revision == self.search_revision =>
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
                self.query(Tag::Drafts(account), Query::Drafts { account });
            }
            (Tag::Drafts(_), Done::Query(QueryResult::Drafts { drafts })) => {
                self.draft_subjects = drafts.into_iter().map(|d| (d.id, d.content.subject)).collect();
            }
            (Tag::Templates, Done::Query(QueryResult::StudentTemplates { templates })) => self.templates = templates,
            (Tag::OpenDraft, Done::Command(CommandResult::Draft { draft })) => {
                self.compose = Some(Compose::from_draft(&draft))
            }
            (Tag::OpenDraft, Done::Query(QueryResult::Draft { draft: Some(draft) })) => {
                self.compose = Some(Compose::from_draft(&draft));
            }
            (Tag::Saved, _) => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                }
                self.toast("Đã lưu bản nháp.", false);
                self.dirty = true;
            }
            (Tag::Sent, Done::Command(CommandResult::Outbox { item })) => {
                self.compose = None;
                self.toasts.push(Toast {
                    text: format!("Đã chuyển vào hộp thư đi: gửi sau {} giây.", self.undo_seconds),
                    error: false,
                    until: Instant::now() + Duration::from_secs(u64::from(self.undo_seconds)),
                    undo: self.account.map(|a| (a, item.id)),
                });
                self.dirty = true;
            }
            (Tag::Undone { account, draft }, _) => {
                self.toast("Đã hoàn tác: thư trở lại bản nháp.", false);
                self.query(Tag::OpenDraft, Query::Draft { account, draft });
                self.dirty = true;
            }
            (Tag::Discarded, _) => {
                self.compose = None;
                self.toast("Đã hủy bản nháp.", false);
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
            (Tag::Settings, Done::Query(QueryResult::AiSettings { config, has_api_key })) => {
                if let Some(st) = &mut self.settings {
                    st.set_ai(config.as_ref(), has_api_key);
                }
            }
            (Tag::SettingsSaved { note }, Done::Query(QueryResult::AiSettings { config, has_api_key })) => {
                if let Some(st) = &mut self.settings {
                    st.set_ai(config.as_ref(), has_api_key);
                    st.busy = false;
                    st.note = Some((note, false));
                }
            }
            (Tag::Ai(id), Done::Command(CommandResult::AiSummary { summary, messages })) => {
                self.ai.insert(id, AiPanel::Summary { summary, messages });
            }
            (Tag::Ai(id), Done::Command(CommandResult::AiTranslation { translation })) => {
                self.ai.insert(id, AiPanel::Translation(translation.text));
            }
            (Tag::Ai(id), Done::Command(CommandResult::SmartReplies { suggestions })) => {
                self.ai.insert(id, AiPanel::Suggestions(suggestions));
            }
            (Tag::SettingsSaved { note }, done) => {
                let note = match done {
                    Done::Command(CommandResult::RulesSaved { on_server }) => {
                        if on_server {
                            "Đã lưu bộ lọc lên máy chủ (Sieve).".to_owned()
                        } else {
                            "Đã lưu bộ lọc: chạy trên máy này.".to_owned()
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
                self.dirty = true;
            }
            (Tag::AccountRemoved, _) => {
                self.settings = None;
                self.account = None;
                self.mailboxes.clear();
                self.threads.clear();
                self.open.clear();
                self.toast("Đã gỡ tài khoản.", false);
                self.dirty = true;
            }
            (Tag::QuickSteps(account), Done::Query(QueryResult::QuickSteps { steps }))
                if Some(account) == self.account =>
            {
                if let Some(st) = &mut self.settings
                    && st.account == account
                {
                    st.set_quick_steps(&steps);
                }
                self.quick_steps = steps;
            }
            (Tag::Swept, Done::Command(CommandResult::Swept { moved })) => {
                self.toast(format!("Đã dọn {moved} thư vào Thùng rác."), false);
                self.dirty = true;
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
            (Tag::ServerHits(revision), Done::Query(QueryResult::ServerHits { hits, .. }))
                if revision == self.search_revision =>
            {
                self.server_hits = Some(hits);
            }
            (Tag::ServerOpened, Done::Command(CommandResult::Message { message })) => {
                if let Some(hits) = &mut self.server_hits {
                    hits.clear();
                }
                self.dirty = true;
                self.run_search();
                if let Some(account) = self.account {
                    self.read(account, vec![message]);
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
                self.toast(format!("Đã hẹn gửi lúc {at}. Có thể hủy trong Hộp thư đi."), false);
                self.dirty = true;
            }
            (Tag::TemplateSaved, _) => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                }
                self.toast("Đã lưu thư mẫu vào thư mục Mẫu.", false);
                self.dirty = true;
            }
            (Tag::Reopened { toast }, Done::Command(CommandResult::Draft { draft })) => {
                self.compose = Some(Compose::from_draft(&draft));
                self.toast(toast, false);
                self.dirty = true;
            }
            (Tag::Spelling, Done::Query(QueryResult::SpellCheck { subject, body })) => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                    let found: Vec<String> = [(&c.subject, &subject), (&c.text, &body)]
                        .into_iter()
                        .flat_map(|(text, list)| {
                            list.iter().map(move |d| {
                                let word = text.get(d.span.start..d.span.end).unwrap_or_default();
                                match d.suggestions.first() {
                                    Some(best) => format!("«{word}» → {best}"),
                                    None => format!("«{word}»"),
                                }
                            })
                        })
                        .collect();
                    c.hint = Some(if found.is_empty() {
                        "Không thấy lỗi chính tả.".into()
                    } else {
                        format!("Chính tả ({}): {}", found.len(), found.join("; "))
                    });
                }
            }
            (Tag::Attached { filename }, Done::Command(CommandResult::Attachment { blob })) => {
                if let Some(c) = &mut self.compose {
                    let content_type = content_type_for(&filename).to_owned();
                    c.attachments.push(vietmail_engine::DraftAttachment { filename, content_type, blob });
                }
            }
            (Tag::Salutation, Done::Query(QueryResult::Salutation { missing })) => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                    c.hint = Some(if missing.is_empty() {
                        "Lời chào, giới thiệu và lời kết đã đầy đủ.".into()
                    } else {
                        format!(
                            "Thư còn thiếu: {}.",
                            missing.iter().map(|p| texts_salutation(*p)).collect::<Vec<_>>().join(", ")
                        )
                    });
                }
            }
            (Tag::AccountAdded, Done::Account(record)) => {
                self.account_form = None;
                self.oauth_job = None;
                self.toast(format!("Đã thêm {}: đang đồng bộ…", record.address.addr), false);
                self.select_account(record.id);
                self.changed("", None, Command::SyncNow { account: record.id });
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
        match tag {
            Tag::OpenVietCalendar => self.toast(
                "Không mở được VietCalendar. Vui lòng kiểm tra cài đặt VietCalendar trong mục Tích hợp.",
                true,
            ),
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
            Tag::Ai(id) => {
                self.ai.insert(id, AiPanel::Error(texts::error(e)));
            }
            Tag::Sent => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                    if matches!(e, ErrorCode::PossibleMissingAttachment { .. }) {
                        c.reminder = Some(texts::error(e));
                        return;
                    }
                }
                self.toast(texts::error(e), true);
            }
            Tag::SettingsSaved { .. } | Tag::Settings | Tag::AccountRemoved => {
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
                        (AuthMethod::OAuth, ErrorCode::AuthRequired { .. }) => {
                            "Nhà cung cấp từ chối mã đăng nhập: kiểm tra Client ID / Client secret rồi thử lại."
                                .to_owned()
                        }
                        _ => texts::error(e),
                    };
                    f.stop_waiting(Some(text));
                }
            }
            Tag::Saved
            | Tag::Salutation
            | Tag::Spelling
            | Tag::Scheduled
            | Tag::TemplateSaved
            | Tag::Reopened { .. } => {
                if let Some(c) = &mut self.compose {
                    c.busy = false;
                }
                self.toast(texts::error(e), true);
            }
            _ => self.toast(texts::error(e), true),
        }
    }

    // ---- user requests -----------------------------------------------------------------

    fn new_draft(&self, kind: DraftKind) {
        if let Some(account) = self.account {
            self.command(Tag::OpenDraft, Command::CreateDraft { account, kind });
        }
    }

    fn on_read_intent(&mut self, message: MessageId, intent: ReadIntent) {
        let Some(account) = self.account else { return };
        let summary = self.records.get(&message).map(MessageSummary::of);
        let keyword = |k: &str| Keyword::new(k);
        match intent {
            ReadIntent::Reply { all } => self.new_draft(DraftKind::Reply { message, all }),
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
                    self.open.clear();
                    self.changed(
                        "Đã đánh dấu chưa đọc.",
                        None,
                        Command::SetKeyword { account, message, keyword: k, set: false },
                    );
                }
            }
            ReadIntent::Archive => {
                self.open.retain(|m| *m != message);
                self.changed("Đã lưu trữ.", None, Command::ArchiveMessage { account, message });
            }
            ReadIntent::Delete => {
                self.open.retain(|m| *m != message);
                self.changed("Đã chuyển vào thùng rác.", None, Command::DeleteMessage { account, message });
            }
            ReadIntent::ReportSpam => {
                self.open.retain(|m| *m != message);
                self.changed(
                    "Đã báo cáo thư rác.",
                    None,
                    Command::ReportMessage { account, message, kind: ReportKind::Spam },
                );
            }
            ReadIntent::ReportPhishing => {
                self.open.retain(|m| *m != message);
                self.changed(
                    "Đã báo cáo lừa đảo.",
                    None,
                    Command::ReportMessage { account, message, kind: ReportKind::Phishing },
                );
            }
            ReadIntent::Print => self.command(Tag::Print, Command::ExportPrint { account, message }),
            ReadIntent::ImmersiveReader => {
                self.query(Tag::ImmersiveReader(account, message), Query::ImmersiveReader { account, message })
            }
            ReadIntent::AllowImages { sender } => {
                self.changed(
                    "Đã cho phép ảnh từ người gửi này.",
                    Some(message),
                    Command::AllowRemoteImages { account, sender, allow: true },
                );
            }
            ReadIntent::Unsubscribe => {
                self.changed("Đã gửi yêu cầu hủy đăng ký.", None, Command::Unsubscribe { account, message })
            }
            ReadIntent::OpenLink { href } => self.pending_link = Some(href),
            ReadIntent::Rsvp { response } => {
                self.command(Tag::Answered(message), Command::RespondToInvitation { account, message, response });
            }
            ReadIntent::OpenVietCalendar => {
                if let Some(event) = self.views.get(&message).and_then(|view| view.as_ref().ok())
                    .and_then(|view| view.invitation.as_ref()).map(|invitation| invitation.event.clone())
                {
                    self.bridge.run(Tag::OpenVietCalendar, move |host| async move {
                        host.open_in_vietcalendar(account, &event)?;
                        Ok(Done::Command(CommandResult::Done))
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
                    self.open.retain(|m| *m != message);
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
            ReadIntent::Sweep { mode } => {
                let sender = self.records.get(&message).and_then(|r| r.from.first().cloned());
                let trash =
                    self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id);
                if let (Some(sender), Some(to), Some(mailbox)) = (sender, trash, self.mailbox) {
                    self.open.clear();
                    self.command(Tag::Swept, Command::Sweep { account, mailbox, sender, mode, to });
                }
            }
            ReadIntent::FocusSender { focus } => {
                if let Some(sender) = self.records.get(&message).and_then(|r| r.from.first().cloned()) {
                    let toast = match focus {
                        vietmail_model::Focus::Focused => "Thư của người gửi này sẽ vào Ưu tiên.",
                        vietmail_model::Focus::Other => "Thư của người gửi này sẽ vào Khác.",
                    };
                    self.changed(toast, None, Command::SetFocusOverride { account, sender, focus: Some(focus) });
                }
            }
            ReadIntent::AiSummarize => {
                self.ai.insert(message, AiPanel::Busy);
                let language = vietmail_core_types::AiLanguage::Vietnamese;
                self.command(Tag::Ai(message), Command::SummarizeThread { account, message, language });
            }
            ReadIntent::AiTranslate { target } => {
                self.ai.insert(message, AiPanel::Busy);
                self.command(Tag::Ai(message), Command::TranslateMessage { account, message, target });
            }
            ReadIntent::AiSuggestReplies => {
                self.ai.insert(message, AiPanel::Busy);
                let language = vietmail_core_types::AiLanguage::Vietnamese;
                self.command(Tag::Ai(message), Command::SuggestReplies { account, message, language });
            }
            ReadIntent::AiUseReply { text } => {
                self.toast("Đã mở bản nháp trả lời: đọc lại rồi tự bấm Gửi.", false);
                self.command(Tag::OpenDraft, Command::CreateSmartReplyDraft { account, message, text });
            }
            ReadIntent::AiDismiss => {
                self.ai.remove(&message);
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
            ReadIntent::Snooze { choice } => {
                let wake_at = choice.wake_at(self.clock.now_utc());
                self.open.retain(|m| *m != message);
                let toast = format!("Đã tạm ẩn đến {}.", texts::date_time(wake_at));
                self.changed(&toast, None, Command::Snooze { account, message, wake_at });
            }
        }
    }

    fn on_compose_intent(&mut self, intent: ComposeIntent) {
        let Some(c) = &mut self.compose else { return };
        let (account, draft, content) = (c.account, c.draft, c.content());
        match intent {
            ComposeIntent::StartDictation => self.start_dictation(),
            ComposeIntent::PauseDictation => self.pause_dictation(),
            ComposeIntent::StopDictation => self.stop_dictation(),
            ComposeIntent::Save => {
                c.busy = true;
                self.command(Tag::Saved, Command::UpdateDraft { account, draft, content });
            }
            ComposeIntent::Send { acknowledge } => {
                c.busy = true;
                c.reminder = None;
                let seconds = self.undo_seconds;
                self.bridge.run(Tag::Sent, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    let schedule = SendSchedule::UndoWindow { seconds };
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
            ComposeIntent::Rewrite { tone, audience } => {
                c.busy = true;
                let tag = Tag::Reopened {
                    toast: "Trợ lý AI đã viết lại bản nháp: hãy đọc lại trước khi gửi.".into()
                };
                let language = vietmail_core_types::AiLanguage::Vietnamese;
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine
                        .execute(Command::RewriteDraft { account, draft, tone, audience, language })
                        .await
                        .map(Done::Command)
                });
            }
            ComposeIntent::Discard => self.command(Tag::Discarded, Command::DiscardDraft { account, draft }),
            ComposeIntent::AttachFiles { images } => {
                let mut dialog =
                    rfd::FileDialog::new().set_title(if images { "Chọn ảnh" } else { "Chọn tệp đính kèm" });
                if images {
                    dialog = dialog.add_filter("Ảnh", &["png", "jpg", "jpeg", "gif", "webp"]);
                }
                for path in dialog.pick_files().unwrap_or_default() {
                    let filename = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    match std::fs::read(&path) {
                        Ok(data) => self.command(Tag::Attached { filename }, Command::PutAttachment { account, data }),
                        Err(e) => self.toast(format!("Không đọc được {filename}: {e}"), true),
                    }
                }
            }
            ComposeIntent::CheckSalutation => {
                c.busy = true;
                self.bridge.run(Tag::Salutation, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.query(Query::SalutationCheck { account, draft }).await.map(Done::Query)
                });
            }
        }
    }

    fn my_address(&self) -> Option<String> {
        let account = self.account?;
        self.accounts.iter().find(|a| a.record.id == account).map(|a| a.record.address.addr.clone())
    }

    /// The account's folders as (id, shown name), in list order.
    fn folder_list(&self) -> Vec<(MailboxId, String)> {
        self.mailboxes.iter().map(|m| (m.record.id, folder_name(&m.record))).collect()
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
            ai: self.ai.get(&record.id).cloned(),
            in_junk: self
                .mailboxes
                .iter()
                .any(|m| m.record.role == Some(MailboxRole::Junk) && record.mailboxes.contains(&m.record.id)),
        }
    }

    fn open_settings(&mut self) {
        let Some(account) = self.account else { return };
        let address = self.my_address().unwrap_or_default();
        let mut settings = Settings::new(account, address);
        settings.undo_send_seconds = self.undo_seconds;
        settings.trust = Some(crate::settings::TrustSetup::detect(&self.data_dir));
        settings.veco = Some(self.veco.status());
        settings.integrations = Some(crate::integrations::detect(&self.data_dir));
        self.settings = Some(settings);
        self.query(Tag::Settings, Query::Rules { account });
        self.query(Tag::Settings, Query::Signatures { account });
        self.query(Tag::Settings, Query::SecurityPolicy { account });
        self.query(Tag::Settings, Query::AutoReply { account });
        self.query(Tag::Settings, Query::AiSettings { account });
        self.query(Tag::QuickSteps(account), Query::QuickSteps { account });
    }

    fn on_settings_intent(&mut self, intent: SettingsIntent) {
        // A window preference: kept on this machine, nothing for the engine to do.
        if let SettingsIntent::UndoSendSeconds(seconds) = intent {
            self.undo_seconds = crate::prefs::clamp_undo(seconds);
            if let Some(st) = &mut self.settings {
                st.undo_send_seconds = self.undo_seconds;
                st.note = Some((format!("Thư gửi đi sẽ chờ {} giây để bạn kịp hoàn tác.", self.undo_seconds), false));
            }
            return;
        }
        let Some(st) = &mut self.settings else { return };
        let account = st.account;
        let saved = |note: &str| Tag::SettingsSaved { note: note.to_owned() };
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
                self.command(saved("Đã lưu chính sách bảo mật."), Command::SetSecurityPolicy { account, policy });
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
            SettingsIntent::SaveAi { config, api_key } => {
                let api_key = api_key.map(vietmail_engine::AiApiKey::new);
                let tag = saved("Đã lưu cấu hình Trợ lý AI.");
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::ConfigureAi { account, config, api_key }).await?;
                    engine.query(Query::AiSettings { account }).await.map(Done::Query)
                });
            }
            SettingsIntent::ClearAi => {
                let tag = saved("Đã xóa cấu hình và API key.");
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::ClearAi { account }).await?;
                    engine.query(Query::AiSettings { account }).await.map(Done::Query)
                });
            }
            SettingsIntent::RefreshShared => self.command(saved("Đã gắn"), Command::RefreshSharedMailboxes { account }),
            SettingsIntent::ResumeAccount => {
                self.command(saved("Đã tiếp tục đồng bộ."), Command::ResumeAccount { account })
            }
            SettingsIntent::RemoveAccount { purge } => {
                self.command(Tag::AccountRemoved, Command::RemoveAccount { account, purge_local_data: purge });
            }
            // Answered at the top: a window preference never reaches the engine.
            SettingsIntent::UndoSendSeconds(_) => {}
        }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.folder_dialog else { return };
        let mut open = true;
        let mut submit = false;
        let title = if dialog.rename.is_some() { "Đổi tên thư mục" } else { "Thư mục mới" };
        egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            let edit =
                ui.add(egui::TextEdit::singleline(&mut dialog.name).hint_text("Tên thư mục").desired_width(260.0));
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
                form.start_waiting(Instant::now());
                // The PKCE flow waits on a loopback port for up to five minutes: on the engine
                // runtime, never on the UI thread, and abortable from the form.
                self.oauth_job = Some(self.bridge.run_abortable(Tag::AccountAdded, move |host| async move {
                    let browser = system_browser()?;
                    host.add_account_oauth(new, browser).await.map(Done::Account)
                }));
            }
            Err(e) => form.error = Some(e),
        }
    }

    /// "Đăng nhập bằng Google": the host finds the address and sets up Gmail; abortable like
    /// any browser sign-in.
    fn sign_in_with_google(&mut self) {
        let Some(form) = &mut self.account_form else { return };
        form.start_waiting(Instant::now());
        self.oauth_job = Some(self.bridge.run_abortable(Tag::AccountAdded, move |host| async move {
            let browser = system_browser()?;
            host.add_google_account(browser).await.map(Done::Account)
        }));
    }

    /// "Nhập tệp Google OAuth JSON…": picks the downloaded client file and saves it beside the
    /// store (the host reads it from there).
    fn import_google_client(&mut self) {
        let Some(form) = &mut self.account_form else { return };
        let picked = rfd::FileDialog::new()
            .set_title(texts::google::PICK_TITLE)
            .add_filter("JSON", &["json"])
            .pick_file();
        if let Some(path) = picked {
            form.import_google_json(&self.data_dir, &path);
        }
    }

    /// Stops a waiting browser sign-in (the form stays open for another try).
    fn cancel_sign_in(&mut self, note: Option<&str>) {
        if let Some(job) = self.oauth_job.take() {
            job.abort();
        }
        if let Some(form) = &mut self.account_form {
            form.stop_waiting(note.map(str::to_owned));
        }
    }

    /// The window preferences as they are on screen now.
    fn prefs(&self) -> Prefs {
        Prefs {
            theme: if self.dark { Theme::Dark } else { Theme::Light },
            undo_send_seconds: self.undo_seconds,
            pane: self.pane,
            density: self.density,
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
        if self.hits.is_some() {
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

    /// The top bar (Artboard 7): logo, app and folder name; then sync, outbox, snoozed, display,
    /// theme, settings, "+ Tài khoản" and the V-Eco user pill. Narrow windows keep the icons
    /// and move the words into the tooltips.
    fn header(&mut self, ui: &mut egui::Ui) {
        let p = Palette::get(ui);
        let ctx = ui.ctx().clone();
        let compact = header_compact(ui.available_width(), self.veco.pill().is_some());
        let word = |text: &'static str| (!compact).then_some(text);
        ui.horizontal_centered(|ui| {
            ui.add_space(14.0);
            let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
            icons::logo(ui.painter(), rect);
            ui.add_space(2.0);
            ui.label(theme::bold("VietMail", 14.0).color(p.heading));
            let place = self.place();
            if !place.is_empty() {
                ui.add(egui::Label::new(RichText::new(format!("· {place}")).size(13.0).color(p.muted_fg)).truncate());
            }
            // Right to left: the last control added sits furthest left.
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(10.0);
                ui.spacing_mut().item_spacing.x = 2.0;
                if veco::header_pill(ui, &self.veco, if compact { 96.0 } else { 160.0 }).is_some() {
                    ui.add_space(6.0);
                }
                if widgets::header_button(ui, Icon::Plus, word("Tài khoản"), None, "Thêm tài khoản").clicked() {
                    let google = account_form::google_configured(&self.data_dir, |key| std::env::var_os(key));
                    self.account_form = Some(AccountForm::new(google));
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
                let view =
                    widgets::header_button(ui, Icon::Sliders, word("Hiển thị"), None, "Khung đọc, mật độ, sắp xếp");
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
                if widgets::header_button(
                    ui,
                    Icon::Outbox,
                    word("Hộp thư đi"),
                    Some(self.outbox.len()),
                    "Thư đang chờ gửi",
                )
                .clicked()
                {
                    self.show_outbox = !self.show_outbox;
                }
                if widgets::header_button(ui, Icon::Refresh, word("Đồng bộ"), None, "Đồng bộ ngay").clicked()
                    && let Some(account) = self.account
                {
                    self.changed("Đã đồng bộ.", None, Command::SyncNow { account });
                }
            });
        });
    }

    /// "Hiển thị": reading pane place, density, sort order and pinned-first.
    fn view_menu(&mut self, anchor: &egui::Response) {
        let before = (self.sort, self.pinned_first);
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
            },
        );
        if before != (self.sort, self.pinned_first) {
            self.load_list();
        }
    }

    fn clear_search_results(&mut self) {
        self.search_revision += 1;
        self.submitted_search.clear();
        self.hits = None;
        self.server_hits = None;
        self.matched_files.clear();
    }

    fn run_search(&mut self) {
        self.clear_search_results();
        let query = self.search.trim().to_owned();
        if let Some(account) = self.account
            && !query.is_empty()
        {
            self.open.clear();
            self.submitted_search.clone_from(&query);
            self.query(Tag::Search(self.search_revision), Query::Search { account, query, mailbox: None });
        }
    }

    /// The left column: "Soạn thư" (with the template menu), the accounts, the folders of the
    /// open account and its labels.
    #[allow(clippy::too_many_lines)] // compose button, accounts, folders and labels
    fn sidebar(&mut self, ui: &mut egui::Ui) {
        let mut kind = None;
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
                            kind = Some(DraftKind::StudentTemplate {
                                template: t.id.clone(),
                                fields: std::collections::BTreeMap::new(),
                            });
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
        if let Some(kind) = kind {
            self.new_draft(kind);
        }
        ui.add_space(12.0);

        let mut pick_account = None;
        let mut pick_mailbox = None;
        let mut pick_label = None;
        let mut folder_action = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            for a in &self.accounts {
                let selected = self.account == Some(a.record.id);
                let status = match a.status {
                    AccountStatus::Active => None,
                    AccountStatus::AuthRequired => Some(("Cần đăng nhập", Tone::Bad)),
                    AccountStatus::Offline => Some(("Ngoại tuyến", Tone::Wait)),
                };
                if widgets::account_row(ui, &a.record.address.addr, status, selected).clicked() {
                    pick_account = Some(a.record.id);
                }
                if !selected {
                    continue;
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
                            if widgets::menu_item(ui, Icon::Trash, "Xoá thư mục").clicked() {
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
                        let tip =
                            if on { "Quay lại thư mục đang mở" } else { "Thư có nhãn này trong mọi thư mục" };
                        if widgets::label_row(ui, name, on).on_hover_text(tip).clicked() {
                            pick_label = Some((!on).then(|| (keyword.clone(), name.clone())));
                        }
                    }
                }
                ui.add_space(10.0);
            }
        });
        if let Some(a) = pick_account {
            self.select_account(a);
        }
        if let Some(label) = pick_label {
            self.select_label(label);
        }
        if let (Some(action), Some(account)) = (folder_action, self.account) {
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
        }
    }

    /// The middle column: search, the Hộp thư đến tabs or the open label, then the rows.
    #[allow(clippy::too_many_lines)] // search, tabs, open label, hits, server hits, threads
    fn list(&mut self, ui: &mut egui::Ui) {
        let p = Palette::get(ui);
        let now = self.clock.now_utc();
        let compact = self.density == Density::Compact;
        let mut open_thread = None;
        let mut open_hit = None;
        let mut search_server = false;
        let mut fetch_hit = None;
        let mut submit = false;
        let mut cleared = false;
        egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
            let (field, clear) = widgets::search_field(ui, &mut self.search, "Tìm thư, người gửi");
            submit = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            field.on_hover_text("Gõ không dấu cũng được; Enter để tìm");
            cleared = clear;
        });
        if submit {
            self.run_search();
        }
        if cleared {
            self.clear_search_results();
            self.search.clear();
        }
        let inbox_open = self
            .mailboxes
            .iter()
            .any(|m| Some(m.record.id) == self.mailbox && m.record.role == Some(MailboxRole::Inbox));
        if inbox_open && self.hits.is_none() && self.label.is_none() {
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
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(hits) = &self.hits {
                egui::Frame::new().inner_margin(egui::Margin { left: 16, right: 12, top: 0, bottom: 8 }).show(
                    ui,
                    |ui| {
                        ui.label(
                            RichText::new(format!(
                                "{} kết quả cho \u{201c}{}\u{201d}",
                                hits.len(),
                                self.submitted_search
                            ))
                            .size(13.0)
                            .color(p.muted_fg),
                        );
                    },
                );
                for m in hits {
                    let s = MessageSummary::of(m);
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
                        count: 1,
                        selected: self.open == [m.id],
                        compact,
                    };
                    if row.show(ui).clicked() {
                        open_hit = Some(m.id);
                    }
                }
                egui::Frame::new().inner_margin(egui::Margin::same(12)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    match &self.server_hits {
                        None => {
                            let ask = ui.button((icons::atom(Icon::Globe, 16.0), "Tìm thêm trên máy chủ"));
                            if ask.on_hover_text("Thư cũ hơn khoảng đồng bộ trên máy này").clicked() {
                                search_server = true;
                            }
                        }
                        Some(server) if server.is_empty() => {
                            ui.label(RichText::new("Máy chủ không có thêm kết quả.").color(p.muted_fg));
                        }
                        Some(server) => {
                            ui.label(
                                RichText::new(format!("Thêm {} thư trên máy chủ:", server.len())).color(p.muted_fg),
                            );
                            for hit in server {
                                ui.horizontal(|ui| {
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
            if self.threads.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    icons::show(ui, Icon::Inbox, 32.0, p.muted_fg);
                    let text = if self.label.is_some() {
                        "Không có thư mang nhãn này."
                    } else {
                        "Không có thư."
                    };
                    ui.label(RichText::new(text).color(p.muted_fg));
                });
            }
            for t in &self.threads {
                let name = |a: &vietmail_core_types::EmailAddress| {
                    a.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| a.addr.clone())
                };
                let who = t.participants.iter().map(name).collect::<Vec<_>>().join(", ");
                let first = t.participants.first().map(name).unwrap_or_default();
                let date = texts::short_date(t.latest_at, now);
                let row = widgets::MailRow {
                    who: &who,
                    avatar: &first,
                    subject: if t.subject.is_empty() { "(không có tiêu đề)" } else { &t.subject },
                    snippet: &t.snippet,
                    date: &date,
                    unread: t.unread > 0,
                    pinned: t.pinned,
                    flagged: t.flagged,
                    count: usize::try_from(t.total).unwrap_or(usize::MAX),
                    selected: self.selected_thread == Some(t.id),
                    compact,
                };
                if row.show(ui).clicked() {
                    open_thread = Some((t.id, t.messages.clone()));
                }
            }
        });
        if let Some(account) = self.account {
            if let Some((id, messages)) = open_thread {
                self.selected_thread = Some(id);
                self.read(account, messages);
            }
            if let Some(id) = open_hit {
                self.selected_thread = None;
                self.read(account, vec![id]);
            }
            if search_server {
                let query = self.submitted_search.clone();
                self.query(
                    Tag::ServerHits(self.search_revision),
                    Query::SearchServer { account, query, mailbox: None, page: PAGE },
                );
            }
            if let Some(hit) = fetch_hit {
                self.command(Tag::ServerOpened, Command::OpenServerHit { account, hit });
            }
        }
    }

    /// The right column: the action bar (on the newest message), the subject, each message of
    /// the conversation, and the quick reply box at the bottom.
    fn reading_pane(&mut self, ui: &mut egui::Ui) {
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
        ui.horizontal(|ui| {
            if self.pane == Pane::Off && widgets::icon_button(ui, Icon::ArrowLeft, "Quay lại danh sách", 36.0).clicked()
            {
                back = true;
            }
            let readable = self.views.get(&head.id).is_some_and(Result::is_ok);
            let context = self.read_context(&latest, &folders);
            if let Some(i) = reading::action_bar(ui, &head, readable, &context) {
                intent = Some(i);
            }
        });
        if back {
            self.open.clear();
            return;
        }
        ui.add_space(8.0);
        let width = ui.available_width();
        let room = (ui.available_height() - 62.0).max(80.0);
        egui::ScrollArea::vertical().max_height(room).auto_shrink([false, false]).show(ui, |ui| {
            // Long words (addresses, links) must wrap, never widen the pane past the window.
            ui.set_max_width(width);
            ui.add(egui::Label::new(theme::bold(&head.subject, theme::SIZE_SUBJECT).color(p.heading)).wrap());
            ui.add_space(12.0);
            let several = self.open.len() > 1;
            for id in &self.open {
                let Some(record) = self.records.get(id) else { continue };
                let summary = MessageSummary::of(record);
                let context = self.read_context(record, &folders);
                if let Some(i) =
                    reading::message(ui, &summary, self.views.get(id), self.files.get(id), &context, several)
                {
                    intent = Some(i);
                }
                ui.add_space(20.0);
            }
        });
        ui.add_space(8.0);
        self.quick_reply_box(ui, &head);
        if let Some((message, i)) = intent {
            self.on_read_intent(message, i);
        }
    }

    /// "Trả lời …": Enter or the send icon opens a reply draft that starts with this text, in
    /// the compose window; nothing is sent until the user presses Gửi there.
    fn quick_reply_box(&mut self, ui: &mut egui::Ui, to: &MessageSummary) {
        let p = Palette::get(ui);
        let hint = format!("Trả lời {}…", reading::sender_name(&to.from));
        let mut open = false;
        let inner = egui::Frame::new()
            .fill(p.card)
            .stroke(egui::Stroke::new(1.0, p.border))
            .corner_radius(theme::radius(theme::R))
            .inner_margin(egui::Margin { left: 16, right: 6, top: 0, bottom: 0 })
            .show(ui, |ui| {
                ui.set_height(46.0);
                ui.horizontal_centered(|ui| {
                    let field = egui::TextEdit::singleline(&mut self.quick_reply)
                        .hint_text(RichText::new(hint).color(p.muted_fg))
                        .frame(egui::Frame::NONE)
                        .background_color(Color32::TRANSPARENT)
                        .char_limit(1000)
                        .desired_width(ui.available_width() - 44.0);
                    let field = ui.add(field);
                    if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        open = true;
                    }
                    if widgets::icon_button(ui, Icon::Send, "Mở bản nháp trả lời", 34.0).clicked() {
                        open = true;
                    }
                    field
                })
                .inner
            });
        if inner.inner.has_focus() {
            ui.painter().rect_stroke(
                inner.response.rect,
                theme::radius(theme::R),
                egui::Stroke::new(2.0, p.ring),
                egui::StrokeKind::Inside,
            );
        }
        let Some(account) = self.account else { return };
        if open {
            let text = std::mem::take(&mut self.quick_reply).trim().to_owned();
            if text.is_empty() {
                self.new_draft(DraftKind::Reply { message: to.id, all: false });
            } else {
                self.toast("Đã mở bản nháp trả lời: đọc lại rồi bấm Gửi.", false);
                self.command(Tag::OpenDraft, Command::CreateSmartReplyDraft { account, message: to.id, text });
            }
        }
    }

    fn snoozed_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_snoozed;
        let mut wake = None;
        egui::Window::new("Thư tạm ẩn").open(&mut open).default_size([480.0, 240.0]).show(ctx, |ui| {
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

    fn outbox_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_outbox;
        let mut act = None;
        let now = self.clock.now_utc();
        egui::Window::new("Hộp thư đi").open(&mut open).default_size([520.0, 260.0]).show(ctx, |ui| {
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
                            if ui.small_button("Đã tới nơi").clicked() {
                                act = Some((item.id, item.draft, 2));
                            }
                            if ui.small_button("Gửi lại").clicked() {
                                act = Some((item.id, item.draft, 3));
                            }
                        }
                        _ => {}
                    }
                });
                ui.separator();
            }
        });
        self.show_outbox = open;
        if let (Some((item, draft, what)), Some(account)) = (act, self.account) {
            match what {
                0 => self.command(Tag::Undone { account, draft }, Command::UndoSend { account, item }),
                1 => self.changed("Đang gửi lại.", None, Command::RetrySend { account, item }),
                2 => self.changed(
                    "Đã ghi nhận.",
                    None,
                    Command::ResolveReview { account, item, resolution: ReviewResolution::Delivered },
                ),
                4 => self.command(Tag::Undone { account, draft }, Command::CancelScheduled { account, item }),
                _ => self.changed(
                    "Đang gửi lại.",
                    None,
                    Command::ResolveReview { account, item, resolution: ReviewResolution::SendAgain },
                ),
            }
        }
    }

    fn link_dialog(&mut self, ctx: &egui::Context) {
        let Some(href) = self.pending_link.clone() else { return };
        let mut decision = None;
        egui::Window::new("Mở liên kết?").collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label("Liên kết dẫn tới:");
            ui.label(RichText::new(&href).monospace().strong());
            ui.label("Chỉ mở khi bạn tin tưởng người gửi và địa chỉ trên.");
            ui.horizontal(|ui| {
                if ui.button("Mở trong trình duyệt").clicked() {
                    decision = Some(true);
                }
                if ui.button("Không mở").clicked() {
                    decision = Some(false);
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
        self.toasts.retain(|t| t.until > now);
        if self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(500));
        let mut undo = None;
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
                for t in shown.iter().filter_map(|&i| self.toasts.get(i)) {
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
                        ui.horizontal(|ui| {
                            icons::show(ui, icon, 16.0, line);
                            ui.add(egui::Label::new(RichText::new(&t.text).color(fg)).wrap());
                            if let Some(u) = t.undo {
                                let label =
                                    format!("Hoàn tác ({}s)", t.until.saturating_duration_since(now).as_secs() + 1);
                                if widgets::button(ui, Kind::Secondary, Some(Icon::Undo), &label, 28.0).clicked() {
                                    undo = Some(u);
                                }
                            }
                        });
                    });
                    ui.add_space(6.0);
                }
            });
        if let Some((account, item)) = undo {
            self.toasts.retain(|t| t.undo != Some((account, item)));
            let draft = self.outbox.iter().find(|i| i.id == item).map(|i| i.draft);
            match draft {
                Some(draft) => self.command(Tag::Undone { account, draft }, Command::UndoSend { account, item }),
                // The outbox list may lag behind the toast: undo, then reopen from the drafts.
                None => {
                    self.changed("Đã hoàn tác: thư nằm lại trong Thư nháp.", None, Command::UndoSend { account, item })
                }
            }
        }
    }
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle(&ctx);

        let p = Palette::of(self.dark);
        egui::Panel::top("header")
            .exact_size(44.0)
            .frame(egui::Frame::new().fill(p.card))
            .show(ui, |ui| self.header(ui));
        if !self.alerts.is_empty() {
            egui::Panel::top("forwarding")
                .frame(egui::Frame::new().fill(p.card).inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| self.forwarding_banner(ui));
        }
        let sidebar =
            egui::Frame::new().fill(p.card).inner_margin(egui::Margin { left: 12, right: 12, top: 16, bottom: 12 });
        // At ~960 px the three columns start narrower, and neither side column may squeeze the
        // reading pane below a third of the window.
        let screen = ctx.content_rect().width();
        let narrow = screen < 1100.0;
        egui::Panel::left("folders")
            .resizable(true)
            .default_size(if narrow { SIDEBAR_MIN_WIDTH } else { 224.0 })
            .min_size(SIDEBAR_MIN_WIDTH)
            .max_size((screen * 0.26).max(SIDEBAR_MIN_WIDTH))
            .frame(sidebar)
            .show(ui, |ui| self.sidebar(ui));
        let list = egui::Frame::new().fill(p.card);
        let reading = |margin: egui::Margin| egui::Frame::new().fill(p.bg).inner_margin(margin);
        let side_margin = if narrow { 20 } else { 32 };
        match self.pane {
            Pane::Right => {
                egui::Panel::left("list")
                    .resizable(true)
                    .default_size(if narrow { 300.0 } else { 360.0 })
                    .min_size(LIST_MIN_WIDTH)
                    .max_size((screen * 0.4).max(LIST_MIN_WIDTH))
                    .frame(list)
                    .show(ui, |ui| self.list(ui));
                egui::CentralPanel::default()
                    .frame(reading(egui::Margin::symmetric(side_margin, 20)))
                    .show(ui, |ui| self.reading_pane(ui));
            }
            Pane::Bottom => {
                egui::Panel::bottom("reading")
                    .resizable(true)
                    .default_size(380.0)
                    .frame(reading(egui::Margin::symmetric(24, 14)))
                    .show(ui, |ui| self.reading_pane(ui));
                egui::CentralPanel::default().frame(list).show(ui, |ui| self.list(ui));
            }
            Pane::Off => {
                if self.open.is_empty() {
                    egui::CentralPanel::default().frame(list).show(ui, |ui| self.list(ui));
                } else {
                    egui::CentralPanel::default()
                        .frame(reading(egui::Margin::symmetric(side_margin, 20)))
                        .show(ui, |ui| self.reading_pane(ui));
                }
            }
        }

        if let Some(compose) = &mut self.compose {
            let mut open = true;
            let senders: Vec<(AccountId, String)> =
                self.accounts.iter().map(|a| (a.record.id, a.record.address.addr.clone())).collect();
            let dictation = self.speech.dictation.as_ref().filter(|s| s.draft == compose.draft);
            let intent = compose.show_with_dictation(&ctx, &mut open, &senders, dictation);
            if !open {
                // Closing the window keeps the draft (it is in Thư nháp after the last save).
                self.compose = None;
            } else if let Some(intent) = intent {
                self.on_compose_intent(intent);
            }
        }
        if let Some(form) = &mut self.account_form {
            let mut open = true;
            let action = form.show(&ctx, &mut open);
            if !open {
                self.cancel_sign_in(None);
                self.account_form = None;
            } else {
                match action {
                    Some(FormAction::Submit) => self.add_account(),
                    Some(FormAction::CancelSignIn) => self.cancel_sign_in(Some("Đã hủy đăng nhập qua trình duyệt.")),
                    Some(FormAction::GoogleSignIn) => self.sign_in_with_google(),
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
        if let Some(st) = &mut self.settings {
            let mut open = true;
            let intent = st.show(&ctx, &mut open, &folders, now);
            if !open {
                self.settings = None;
            } else if let Some(intent) = intent {
                self.on_settings_intent(intent);
            }
        }
        self.folder_window(&ctx);
        self.link_dialog(&ctx);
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
        OutboxState::FailedRetryable { reason, attempts } => format!("lỗi (lần {attempts}): {}", texts::error(reason)),
        OutboxState::UncertainNeedsReview { .. } => "không rõ đã tới nơi chưa — cần bạn xác nhận".into(),
    }
}

fn texts_salutation(p: vietmail_model::SalutationPart) -> &'static str {
    match p {
        vietmail_model::SalutationPart::Greeting => "lời chào",
        vietmail_model::SalutationPart::SelfIntroduction => "lời giới thiệu bản thân",
        vietmail_model::SalutationPart::Closing => "lời kết",
    }
}

/// The system browser for an OAuth sign-in (Windows only).
fn system_browser() -> Result<&'static dyn BrowserLauncher, ErrorCode> {
    #[cfg(windows)]
    {
        Ok(&vietmail_platform_win::browser::SystemBrowser)
    }
    #[cfg(not(windows))]
    {
        Err(ErrorCode::PlatformFailure { service: vietmail_core_types::PlatformService::Browser })
    }
}

/// Opens a link in the system browser (Windows); elsewhere the link is only shown.
fn open_url(href: &str) -> Result<(), ErrorCode> {
    #[cfg(windows)]
    {
        vietmail_platform_win::browser::SystemBrowser.open_url(href)
    }
    #[cfg(not(windows))]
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
) -> Option<(Tag, Query)> {
    if let Some(label) = label {
        let query = Query::ThreadsByLabel { account, label: label.to_owned(), sort, pinned_first, page: PAGE };
        return Some((Tag::LabelThreads(account, label.to_owned()), query));
    }
    let mailbox = mailbox?;
    Some((Tag::Threads(account, mailbox), Query::Threads { account, mailbox, sort, pinned_first, page: PAGE, focus }))
}

/// Now, for callers that need it outside the app (kept on the engine's clock type).
#[must_use]
pub fn now() -> UtcTimestamp {
    SystemClock::new().now_utc()
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
