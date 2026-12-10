//! The demo window: accounts and folders | conversation list | reading pane, a toolbar, the
//! compose and add-account windows, the outbox, and toasts (with "Hoàn tác" after sending).
//!
//! Every change goes through `EngineFacade` ([`Command`] / [`Query`]); lists are refreshed from
//! the engine after each change and on every [`DomainEvent`], never patched locally.

mod speech;

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use vietmail_core_types::{
    AccountId, DraftId, ErrorCode, ForwardingAlert, ForwardingSource, Keyword, MailboxId, MailboxRole, MessageId, OutboxItemId,
    OutboxState, UtcTimestamp,
};
use vietmail_engine::{
    AccountStatus, AccountView, AttachmentView, Command, CommandResult, DraftKind, MailboxView, MessageView,
    Query, QueryResult, ReportKind, ReviewResolution, SendSchedule, SnoozedView, TemplateInfo, ThreadSort, ThreadView,
};
use vietmail_host::Host;
use vietmail_ports::{BrowserLauncher, Clock, MessageRecord, OutboxItem, Page, RemoteMessage, SystemClock};

use crate::account_form::AccountForm;
use crate::bridge::{Bridge, Done, Update};
use crate::compose::{Compose, ComposeIntent, content_type_for};
use crate::reading::{self, AiPanel, MessageSummary, ReadContext, ReadIntent};
use crate::settings::{Settings, SettingsIntent};
use crate::texts;

/// Seconds a sent message waits in the outbox, during which "Hoàn tác" brings it back.
pub const UNDO_SECONDS: u32 = 10;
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
    Records(AccountId, MailboxId),
    Read(MessageId),
    Search(u64),
    Outbox(AccountId),
    Drafts(AccountId),
    Templates,
    OpenDraft,
    Saved,
    Sent,
    Discarded,
    Attached { filename: String },
    Salutation,
    Spelling,
    /// Scheduled send accepted.
    Scheduled,
    TemplateSaved,
    /// The engine gave back the open draft changed (new sender, cloud links): show it.
    Reopened { toast: String },
    Undone { account: AccountId, draft: DraftId },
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
    /// Answers for the settings window.
    Settings,
    /// A settings change: the note to show when it worked.
    SettingsSaved { note: String },
    AccountRemoved,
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
    InvoiceReport { path: std::path::PathBuf },
    Snoozed(AccountId),
    Forwarding(AccountId),
    QuickSteps(AccountId),
    /// An AI assistant answer about a message.
    Ai(MessageId),
    /// Any other change: the toast to show when it worked.
    Changed { toast: String, reread: Option<MessageId> },
}

/// Where the reading pane sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pane {
    Right,
    Bottom,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Density {
    Comfortable,
    Compact,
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
const SIDEBAR_MIN_WIDTH: f32 = 220.0;

/// A toast's width: at most 420 points, and always inside the window.
fn toast_width(screen_width: f32) -> f32 {
    (screen_width - 24.0).clamp(160.0, 420.0)
}

/// Indexes of the toasts to draw, oldest first: undo toasts, then the newest others, at most
/// [`MAX_TOASTS`] in all.
fn visible_toasts(toasts: &[Toast]) -> Vec<usize> {
    let undo: Vec<usize> = toasts.iter().enumerate().filter(|(_, t)| t.undo.is_some()).map(|(i, _)| i).collect();
    let room = MAX_TOASTS.saturating_sub(undo.len());
    let others: Vec<usize> = toasts.iter().enumerate().filter(|(_, t)| t.undo.is_none()).map(|(i, _)| i).collect();
    let mut shown: Vec<usize> = undo.into_iter().chain(others.iter().skip(others.len().saturating_sub(room)).copied()).collect();
    shown.sort_unstable();
    shown
}

/// Dark theme text a step brighter, so read messages, secondary text and warnings stay easy to
/// scan on the dark background.
fn tune_dark_contrast(ctx: &egui::Context) {
    ctx.style_mut_of(egui::Theme::Dark, |style| {
        style.visuals.widgets.noninteractive.fg_stroke.color = Color32::from_gray(205);
        style.visuals.widgets.inactive.fg_stroke.color = Color32::from_gray(215);
        style.visuals.weak_text_color = Some(Color32::from_gray(160));
    });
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
}

impl DesktopApp {
    /// Builds the app over a running host and asks for the first data.
    #[must_use]
    pub fn new(cc: &eframe::CreationContext<'_>, runtime: Arc<tokio::runtime::Runtime>, host: Arc<Host>, notes: Vec<String>) -> Self {
        install_fonts(&cc.egui_ctx);
        tune_dark_contrast(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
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
            pane: Pane::Right,
            density: Density::Comfortable,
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
            settings: None,
            folder_dialog: None,
            label_names: Vec::new(),
            user_templates: Vec::new(),
            server_hits: None,
            pending_link: None,
            toasts: Vec::new(),
            dirty: false,
            last_refresh: Instant::now(),
        };
        for note in notes {
            app.toast(note, false);
        }
        app.query(Tag::Templates, Query::StudentTemplates);
        app.query(Tag::Accounts, Query::Accounts);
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
            if let Some(mailbox) = self.mailbox {
                self.load_mailbox(account, mailbox);
            }
        }
    }

    fn load_mailbox(&self, account: AccountId, mailbox: MailboxId) {
        self.query(
            Tag::Threads(account, mailbox),
            Query::Threads { account, mailbox, sort: self.sort, pinned_first: self.pinned_first, page: PAGE, focus: self.focus },
        );
        self.query(Tag::Records(account, mailbox), Query::Messages { account, mailbox, page: PAGE });
    }

    fn read(&mut self, account: AccountId, ids: Vec<MessageId>) {
        for id in &ids {
            self.command(Tag::Read(*id), Command::ReadMessage { account, message: *id });
            let unseen = self.records.get(id).is_some_and(|r| !r.keywords.iter().any(|k| k.as_str() == Keyword::SEEN));
            if unseen && let Ok(seen) = Keyword::new(Keyword::SEEN) {
                self.command(Tag::Changed { toast: String::new(), reread: None }, Command::SetKeyword { account, message: *id, keyword: seen, set: true });
            }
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
            self.clear_search_results();
            self.snoozed.clear();
            self.alerts.clear();
        }
        self.refresh();
    }

    fn select_mailbox(&mut self, mailbox: MailboxId) {
        self.mailbox = Some(mailbox);
        self.open.clear();
        self.selected_thread = None;
        self.clear_search_results();
        self.search.clear();
        if let Some(account) = self.account {
            self.load_mailbox(account, mailbox);
        }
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
                            self.toast(format!("Cảnh báo: thư đang được tự động chuyển tiếp tới {target_address}"), true);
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
            (Tag::Mailboxes(account), Done::Query(QueryResult::Mailboxes { mut mailboxes })) if Some(account) == self.account => {
                mailboxes.sort_by_key(|m| (role_order(m.record.role), m.record.name.to_lowercase()));
                self.mailboxes = mailboxes;
                let known = self.mailbox.is_some_and(|id| self.mailboxes.iter().any(|m| m.record.id == id));
                if !known {
                    let inbox = self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Inbox)).or(self.mailboxes.first());
                    if let Some(id) = inbox.map(|m| m.record.id) {
                        self.select_mailbox(id);
                    }
                }
            }
            (Tag::Threads(account, mailbox), Done::Query(QueryResult::Threads { threads, .. }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox =>
            {
                self.threads = threads;
            }
            (Tag::Records(account, mailbox), Done::Query(QueryResult::Messages { messages }))
                if Some(account) == self.account && Some(mailbox) == self.mailbox =>
            {
                self.records.extend(messages.into_iter().map(|m| (m.id, m)));
            }
            (Tag::Search(revision), Done::Query(QueryResult::Messages { messages })) if revision == self.search_revision => {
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
                        self.query(Tag::Matches(id, self.search_revision), Query::AttachmentMatches { account, message: id, query });
                    }
                }
            }
            (Tag::Invoices(id), Done::Query(QueryResult::EInvoices { invoices })) => {
                self.invoices.insert(id, invoices);
            }
            (Tag::Matches(id, revision), Done::Query(QueryResult::AttachmentMatches { names })) if revision == self.search_revision => {
                self.matched_files.insert(id, names.iter().map(|n| n.as_str().to_owned()).collect());
            }
            (Tag::InvoiceReport { path }, Done::Query(QueryResult::EInvoiceReport { text })) => match std::fs::write(&path, text) {
                Ok(()) => self.toast(format!("Đã lưu bảng kê: {}", path.display()), false),
                Err(e) => self.toast(format!("Không lưu được bảng kê: {e}"), true),
            },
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
            (Tag::OpenDraft, Done::Command(CommandResult::Draft { draft })) => self.compose = Some(Compose::from_draft(&draft)),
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
                    text: format!("Đã chuyển vào hộp thư đi: gửi sau {UNDO_SECONDS} giây."),
                    error: false,
                    until: Instant::now() + Duration::from_secs(u64::from(UNDO_SECONDS)),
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
                        if on_server { "Đã lưu bộ lọc lên máy chủ (Sieve).".to_owned() } else { "Đã lưu bộ lọc: chạy trên máy này.".to_owned() }
                    }
                    Done::Command(CommandResult::SignaturesSaved { pushed }) => {
                        if pushed { "Đã lưu chữ ký và đồng bộ lên máy chủ.".to_owned() } else { "Đã lưu chữ ký trên máy này.".to_owned() }
                    }
                    Done::Command(CommandResult::Certificate { metadata }) => format!("{note} {}", metadata.subject),
                    Done::Command(CommandResult::Keys { fingerprints }) => format!("{note} {}", fingerprints.join(", ")),
                    Done::Command(CommandResult::SharedMounted { accounts }) => format!("{note} {} hộp thư.", accounts.len()),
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
            (Tag::QuickSteps(account), Done::Query(QueryResult::QuickSteps { steps })) if Some(account) == self.account => {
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
            (Tag::Forwarding(account), Done::Query(QueryResult::ForwardingAlerts { alerts })) if Some(account) == self.account => {
                self.alerts = alerts;
            }
            (Tag::Settings, Done::Query(QueryResult::AutoReply { reply, available })) => {
                if let Some(st) = &mut self.settings {
                    st.set_auto_reply(reply.as_ref(), available);
                }
            }
            (Tag::LabelNames(account), Done::Query(QueryResult::LabelNames { labels })) if Some(account) == self.account => {
                self.label_names = labels;
            }
            (Tag::UserTemplates(account), Done::Query(QueryResult::Messages { messages })) if Some(account) == self.account => {
                self.user_templates = messages;
            }
            (Tag::ServerHits(revision), Done::Query(QueryResult::ServerHits { hits, .. })) if revision == self.search_revision => {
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
                        format!("Thư còn thiếu: {}.", missing.iter().map(|p| texts_salutation(*p)).collect::<Vec<_>>().join(", "))
                    });
                }
            }
            (Tag::AccountAdded, Done::Account(record)) => {
                self.account_form = None;
                self.toast(format!("Đã thêm {}: đang đồng bộ…", record.address.addr), false);
                self.select_account(record.id);
                self.changed("", None, Command::SyncNow { account: record.id });
            }
            (Tag::Print, Done::Command(CommandResult::Print { document, html })) => self.save_print(&document.subject, &html),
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
                if let Some(f) = &mut self.account_form {
                    f.busy = false;
                    f.error = Some(texts::error(e));
                }
            }
            Tag::Saved | Tag::Salutation | Tag::Spelling | Tag::Scheduled | Tag::TemplateSaved | Tag::Reopened { .. } => {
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
                self.changed(if pinned { "Đã ghim thư." } else { "Đã bỏ ghim." }, None, Command::SetPinned { account, message, pinned });
            }
            ReadIntent::ToggleFlag => {
                if let Ok(k) = keyword(Keyword::FLAGGED) {
                    let set = !summary.is_some_and(|s| s.flagged);
                    self.changed(if set { "Đã gắn cờ." } else { "Đã bỏ cờ." }, None, Command::SetKeyword { account, message, keyword: k, set });
                }
            }
            ReadIntent::MarkUnread => {
                if let Ok(k) = keyword(Keyword::SEEN) {
                    self.open.clear();
                    self.changed("Đã đánh dấu chưa đọc.", None, Command::SetKeyword { account, message, keyword: k, set: false });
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
                self.changed("Đã báo cáo thư rác.", None, Command::ReportMessage { account, message, kind: ReportKind::Spam });
            }
            ReadIntent::ReportPhishing => {
                self.open.retain(|m| *m != message);
                self.changed("Đã báo cáo lừa đảo.", None, Command::ReportMessage { account, message, kind: ReportKind::Phishing });
            }
            ReadIntent::Print => self.command(Tag::Print, Command::ExportPrint { account, message }),
            ReadIntent::ImmersiveReader => self.query(Tag::ImmersiveReader(account, message), Query::ImmersiveReader { account, message }),
            ReadIntent::AllowImages { sender } => {
                self.changed("Đã cho phép ảnh từ người gửi này.", Some(message), Command::AllowRemoteImages { account, sender, allow: true });
            }
            ReadIntent::Unsubscribe => self.changed("Đã gửi yêu cầu hủy đăng ký.", None, Command::Unsubscribe { account, message }),
            ReadIntent::OpenLink { href } => self.pending_link = Some(href),
            ReadIntent::Rsvp { response } => {
                self.command(Tag::Answered(message), Command::RespondToInvitation { account, message, response });
            }
            ReadIntent::RemoveCancelled => {
                self.changed("Đã xóa cuộc họp khỏi VietCalendar.", None, Command::RemoveCancelledEvent { account, message });
            }
            ReadIntent::SaveFile { index } => {
                if let Some(dir) = rfd::FileDialog::new().set_title("Chọn thư mục lưu tệp").pick_folder() {
                    self.changed("Đã lưu (kèm Mark-of-the-Web):", None, Command::SaveAttachment { account, message, index, dir });
                }
            }
            ReadIntent::OpenFile { index } => {
                self.changed("Đã mở bằng", None, Command::OpenAttachment { account, message, index });
            }
            ReadIntent::PrintDevice => self.changed("Đã gửi tới máy in.", None, Command::PrintMessage { account, message }),
            ReadIntent::MoveTo { mailbox } => {
                let from = self.mailbox.or_else(|| self.records.get(&message).and_then(|r| r.mailboxes.iter().next().copied()));
                if let Some(from) = from {
                    self.open.retain(|m| *m != message);
                    self.changed("Đã chuyển thư.", None, Command::MoveMessage { account, message, from, to: mailbox });
                }
            }
            ReadIntent::AddLabel { label } => {
                self.changed(&format!("Đã gắn nhãn {label}."), Some(message), Command::AddLabel { account, message, label });
            }
            ReadIntent::RemoveLabel { label } => {
                self.changed(&format!("Đã bỏ nhãn {label}."), Some(message), Command::RemoveLabel { account, message, label });
            }
            ReadIntent::Workflow { status, assign_me } => {
                let assignee = if assign_me { self.my_address() } else { None };
                self.changed("Đã cập nhật trạng thái xử lý.", Some(message), Command::SetWorkflow { account, message, status, assignee });
            }
            ReadIntent::Sweep { mode } => {
                let sender = self.records.get(&message).and_then(|r| r.from.first().cloned());
                let trash = self.mailboxes.iter().find(|m| m.record.role == Some(MailboxRole::Trash)).map(|m| m.record.id);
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
                let picked = rfd::FileDialog::new().set_title("Lưu bảng kê hóa đơn").set_file_name("bang-ke-hoa-don.csv").add_filter("CSV", &["csv"]).save_file();
                if let Some(path) = picked {
                    self.query(Tag::InvoiceReport { path }, Query::EInvoiceReport { account, messages: vec![message], format: vietmail_engine::ReportFormat::Csv });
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
                    self.changed("Đã gửi xác nhận đã đọc.", Some(message), Command::SendReadReceipt { account, message });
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
                self.bridge.run(Tag::Sent, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    let schedule = SendSchedule::UndoWindow { seconds: UNDO_SECONDS };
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
                    engine.execute(Command::Send { account, draft, schedule, acknowledge_no_attachment: true }).await.map(Done::Command)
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
                let tag = Tag::Reopened { toast: "Trợ lý AI đã viết lại bản nháp: hãy đọc lại trước khi gửi.".into() };
                let language = vietmail_core_types::AiLanguage::Vietnamese;
                self.bridge.run(tag, move |host| async move {
                    let engine = host.engine();
                    engine.execute(Command::UpdateDraft { account, draft, content }).await?;
                    engine.execute(Command::RewriteDraft { account, draft, tone, audience, language }).await.map(Done::Command)
                });
            }
            ComposeIntent::Discard => self.command(Tag::Discarded, Command::DiscardDraft { account, draft }),
            ComposeIntent::AttachFiles { images } => {
                let mut dialog = rfd::FileDialog::new().set_title(if images { "Chọn ảnh" } else { "Chọn tệp đính kèm" });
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
                .filter(|m| m.record.role.is_none() && Some(m.record.id) != self.mailbox && record.mailboxes.contains(&m.record.id))
                .map(|m| m.record.name.clone()),
        );
        let shared = self.account.and_then(|a| self.accounts.iter().find(|v| v.record.id == a)).is_some_and(|v| v.record.shared.is_some());
        ReadContext {
            folders: folders.iter().filter(|(id, _)| Some(*id) != self.mailbox).cloned().collect(),
            known_labels: self.label_names.iter().map(|(_, n)| n.clone()).collect(),
            labels,
            shared,
            quick_steps: self.quick_steps.iter().map(|s| s.name.clone()).collect(),
            invoices: self.invoices.get(&record.id).cloned().unwrap_or_default(),
            matched_files: if self.hits.is_some() { self.matched_files.get(&record.id).cloned().unwrap_or_default() } else { Vec::new() },
            ai: self.ai.get(&record.id).cloned(),
            in_junk: self.mailboxes.iter().any(|m| m.record.role == Some(MailboxRole::Junk) && record.mailboxes.contains(&m.record.id)),
        }
    }

    fn open_settings(&mut self) {
        let Some(account) = self.account else { return };
        let address = self.my_address().unwrap_or_default();
        self.settings = Some(Settings::new(account, address));
        self.query(Tag::Settings, Query::Rules { account });
        self.query(Tag::Settings, Query::Signatures { account });
        self.query(Tag::Settings, Query::SecurityPolicy { account });
        self.query(Tag::Settings, Query::AutoReply { account });
        self.query(Tag::Settings, Query::AiSettings { account });
        self.query(Tag::QuickSteps(account), Query::QuickSteps { account });
    }

    fn on_settings_intent(&mut self, intent: SettingsIntent) {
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
                let note = if reply.enabled { "Đã bật trả lời tự động trên máy chủ." } else { "Đã tắt trả lời tự động." };
                self.command(saved(note), Command::SetAutoReply { account, reply });
            }
            SettingsIntent::SaveSignatures(signatures) => self.command(saved(""), Command::SetSignatures { account, signatures }),
            SettingsIntent::SavePolicy(policy) => {
                self.command(saved("Đã lưu chính sách bảo mật."), Command::SetSecurityPolicy { account, policy });
            }
            SettingsIntent::ImportPkcs12 { password } => {
                let picked = rfd::FileDialog::new().set_title("Chọn chứng thư S/MIME").add_filter("PKCS#12", &["pfx", "p12"]).pick_file();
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
                let picked = rfd::FileDialog::new().set_title("Chọn khóa công khai OpenPGP").add_filter("OpenPGP", &["asc", "gpg", "pgp", "key"]).pick_file();
                match picked.map(std::fs::read) {
                    Some(Ok(data)) => self.command(saved("Đã nhập khóa (chưa xác nhận):"), Command::ImportPublicKey { account, data }),
                    Some(Err(e)) => st.note = Some((format!("Không đọc được tệp: {e}"), true)),
                    None => st.busy = false,
                }
            }
            SettingsIntent::ConfirmFingerprint(fingerprint) => {
                self.command(saved("Đã xác nhận dấu vân tay."), Command::ConfirmKeyFingerprint { account, fingerprint });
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
            SettingsIntent::ResumeAccount => self.command(saved("Đã tiếp tục đồng bộ."), Command::ResumeAccount { account }),
            SettingsIntent::RemoveAccount { purge } => {
                self.command(Tag::AccountRemoved, Command::RemoveAccount { account, purge_local_data: purge });
            }
        }
    }

    fn folder_window(&mut self, ctx: &egui::Context) {
        let Some(dialog) = &mut self.folder_dialog else { return };
        let mut open = true;
        let mut submit = false;
        let title = if dialog.rename.is_some() { "Đổi tên thư mục" } else { "Thư mục mới" };
        egui::Window::new(title).open(&mut open).collapsible(false).resizable(false).show(ctx, |ui| {
            let edit = ui.add(egui::TextEdit::singleline(&mut dialog.name).hint_text("Tên thư mục"));
            submit = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if ui.button("Lưu").clicked() {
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
        match form.account() {
            Ok(new) => {
                form.busy = true;
                form.error = None;
                self.bridge.run(Tag::AccountAdded, move |host| async move { host.add_account(new).await.map(Done::Account) });
            }
            Err(e) => form.error = Some(e),
        }
    }

    fn save_print(&mut self, subject: &str, html: &str) {
        let name = vietmail_core_types::SafeFileName::sanitize(&format!("{subject}.html"));
        let Some(path) = rfd::FileDialog::new().set_file_name(name.as_str()).add_filter("HTML", &["html"]).save_file() else {
            return;
        };
        match std::fs::write(&path, html) {
            Ok(()) => self.toast(format!("Đã lưu bản in: {}", path.display()), false),
            Err(e) => self.toast(format!("Không lưu được bản in: {e}"), true),
        }
    }

    // ---- drawing -----------------------------------------------------------------------

    fn toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("VietMail").strong().size(18.0).color(Color32::from_rgb(200, 30, 45)));
            ui.separator();
            let mut kind = None;
            ui.menu_button("✉ Thư mới", |ui| {
                if ui.button("Thư trống").clicked() {
                    kind = Some(DraftKind::New);
                }
                ui.separator();
                ui.label(RichText::new("Mẫu cho sinh viên").weak());
                for t in &self.templates {
                    if ui.button(&t.name).clicked() {
                        kind = Some(DraftKind::StudentTemplate { template: t.id.clone(), fields: std::collections::BTreeMap::new() });
                    }
                }
                if !self.user_templates.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Mẫu của tôi").weak());
                    for t in &self.user_templates {
                        let name = if t.subject.is_empty() { "(không tiêu đề)" } else { t.subject.as_str() };
                        if ui.button(name).clicked() {
                            kind = Some(DraftKind::FromTemplate { template: t.id });
                        }
                    }
                }
            });
            if let Some(kind) = kind {
                self.new_draft(kind);
            }
            if ui.button("⟳ Đồng bộ").clicked()
                && let Some(account) = self.account
            {
                self.changed("Đã đồng bộ.", None, Command::SyncNow { account });
            }
            let pending = self.outbox.len();
            if ui.button(format!("📤 Hộp thư đi ({pending})")).clicked() {
                self.show_outbox = !self.show_outbox;
            }
            if !self.snoozed.is_empty() && ui.button(format!("⏰ Tạm ẩn ({})", self.snoozed.len())).clicked() {
                self.show_snoozed = !self.show_snoozed;
            }
            if ui.button("+ Tài khoản").clicked() {
                self.account_form = Some(AccountForm::default());
            }
            if ui.add_enabled(self.account.is_some(), egui::Button::new("⚙ Cài đặt")).clicked() {
                self.open_settings();
            }
            ui.menu_button("Hiển thị", |ui| {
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
                let before = (self.sort, self.pinned_first);
                ui.radio_value(&mut self.sort, ThreadSort::DateDesc, "Mới nhất trước");
                ui.radio_value(&mut self.sort, ThreadSort::DateAsc, "Cũ nhất trước");
                ui.radio_value(&mut self.sort, ThreadSort::Sender, "Người gửi");
                ui.radio_value(&mut self.sort, ThreadSort::Subject, "Tiêu đề");
                ui.checkbox(&mut self.pinned_first, "Thư ghim lên đầu");
                if before != (self.sort, self.pinned_first)
                    && let (Some(a), Some(m)) = (self.account, self.mailbox)
                {
                    self.load_mailbox(a, m);
                }
            });
            ui.separator();
            let search = ui.add(
                egui::TextEdit::singleline(&mut self.search).hint_text("🔍 Tìm thư (gõ không dấu cũng được)").desired_width(280.0),
            );
            if search.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                self.run_search();
            }
            if self.hits.is_some() && ui.small_button("✕ Bỏ tìm").clicked() {
                self.clear_search_results();
                self.search.clear();
            }
        });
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
        if let Some(account) = self.account && !query.is_empty() {
            self.open.clear();
            self.submitted_search.clone_from(&query);
            self.query(Tag::Search(self.search_revision), Query::Search { account, query, mailbox: None });
        }
    }

    fn folders(&mut self, ui: &mut egui::Ui) {
        let mut pick_account = None;
        let mut pick_mailbox = None;
        let mut folder_action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            // Long names end in "…" (full text on hover) instead of breaking over many lines.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            for a in &self.accounts {
                let selected = self.account == Some(a.record.id);
                let status = match a.status {
                    AccountStatus::Active => "",
                    AccountStatus::AuthRequired => " ⚠ cần đăng nhập",
                    AccountStatus::Offline => " (ngoại tuyến)",
                };
                let label = format!("👤 {}{status}", a.record.address.addr);
                if ui.selectable_label(selected, RichText::new(label).strong()).on_hover_text(&a.record.address.addr).clicked() {
                    pick_account = Some(a.record.id);
                }
                if !selected {
                    continue;
                }
                for m in &self.mailboxes {
                    let name = folder_name(&m.record);
                    let text = if m.unread > 0 { format!("    {name}  ({})", m.unread) } else { format!("    {name}") };
                    let text = if m.unread > 0 { RichText::new(text).strong() } else { RichText::new(text) };
                    let row = ui.selectable_label(self.mailbox == Some(m.record.id) && self.hits.is_none(), text);
                    if row.clicked() {
                        pick_mailbox = Some(m.record.id);
                    }
                    row.context_menu(|ui| {
                        if ui.button("Thư mục con mới…").clicked() {
                            folder_action = Some(FolderAction::New(Some(m.record.id)));
                        }
                        // System folders keep their name and place (the engine refuses anyway).
                        if m.record.role.is_none() {
                            if ui.button("Đổi tên…").clicked() {
                                folder_action = Some(FolderAction::Rename(m.record.id, m.record.name.clone()));
                            }
                            if ui.button("Xóa thư mục").clicked() {
                                folder_action = Some(FolderAction::Delete(m.record.id));
                            }
                        }
                    });
                }
                if ui.small_button("+ Thư mục").clicked() {
                    folder_action = Some(FolderAction::New(None));
                }
                ui.add_space(6.0);
            }
        });
        if let Some(a) = pick_account {
            self.select_account(a);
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

    fn list(&mut self, ui: &mut egui::Ui) {
        let now = self.clock.now_utc();
        let compact = self.density == Density::Compact;
        let mut open_thread = None;
        let mut open_hit = None;
        let mut search_server = false;
        let mut fetch_hit = None;
        let inbox_open = self.mailboxes.iter().any(|m| Some(m.record.id) == self.mailbox && m.record.role == Some(MailboxRole::Inbox));
        if inbox_open && self.hits.is_none() {
            let before = self.focus;
            ui.horizontal(|ui| {
                use vietmail_model::Focus;
                ui.selectable_value(&mut self.focus, Some(Focus::Focused), "Ưu tiên");
                ui.selectable_value(&mut self.focus, Some(Focus::Other), "Khác");
                ui.selectable_value(&mut self.focus, None, "Tất cả");
            });
            if before != self.focus
                && let (Some(account), Some(mailbox)) = (self.account, self.mailbox)
            {
                self.load_mailbox(account, mailbox);
            }
        }
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if let Some(hits) = &self.hits {
                ui.label(RichText::new(format!("{} kết quả cho \"{}\"", hits.len(), self.submitted_search)).weak());
                for m in hits {
                    let s = MessageSummary::of(m);
                    let selected = self.open == [m.id];
                    let row = Row { title: &s.from, subject: &s.subject, snippet: "", date: texts::short_date(s.at, now), unread: !s.seen, pinned: s.pinned, flagged: s.flagged, count: 1 };
                    if row.show(ui, selected, compact) {
                        open_hit = Some(m.id);
                    }
                }
                ui.separator();
                match &self.server_hits {
                    None => {
                        if ui.button("🌐 Tìm thêm trên máy chủ").on_hover_text("Thư cũ hơn khoảng đồng bộ trên máy này").clicked() {
                            search_server = true;
                        }
                    }
                    Some(server) if server.is_empty() => {
                        ui.label(RichText::new("Máy chủ không có thêm kết quả.").weak());
                    }
                    Some(server) => {
                        ui.label(RichText::new(format!("Thêm {} thư trên máy chủ:", server.len())).weak());
                        for hit in server {
                            ui.horizontal(|ui| {
                                ui.label(format!("📨 {} · {} KB", texts::short_date(hit.received_at, now), hit.size.div_ceil(1024)));
                                if ui.small_button("Tải về và mở").clicked() {
                                    fetch_hit = Some(hit.clone());
                                }
                            });
                        }
                    }
                }
                return;
            }
            if self.threads.is_empty() {
                ui.label(RichText::new("Không có thư.").weak());
            }
            for t in &self.threads {
                let who = t.participants.iter().map(|p| p.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| p.addr.clone())).collect::<Vec<_>>().join(", ");
                let selected = self.selected_thread == Some(t.id);
                let count = usize::try_from(t.total).unwrap_or(usize::MAX);
                let row = Row { title: &who, subject: &t.subject, snippet: &t.snippet, date: texts::short_date(t.latest_at, now), unread: t.unread > 0, pinned: t.pinned, flagged: t.flagged, count };
                if row.show(ui, selected, compact) {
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
                self.query(Tag::ServerHits(self.search_revision), Query::SearchServer { account, query, mailbox: None, page: PAGE });
            }
            if let Some(hit) = fetch_hit {
                self.command(Tag::ServerOpened, Command::OpenServerHit { account, hit });
            }
        }
    }

    fn reading_pane(&mut self, ui: &mut egui::Ui) {
        if self.open.is_empty() {
            ui.centered_and_justified(|ui| ui.label(RichText::new("Chọn một thư để đọc.").weak()));
            return;
        }
        let mut intent = None;
        let width = ui.available_width();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            // Long words (addresses, links) must wrap, never widen the pane past the window.
            ui.set_max_width(width);
            if self.pane == Pane::Off && ui.button("← Quay lại danh sách").clicked() {
                self.open.clear();
                return;
            }
            let folders = self.folder_list();
            for id in &self.open {
                let Some(record) = self.records.get(id) else { continue };
                let summary = MessageSummary::of(record);
                let context = self.read_context(record, &folders);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(i) = reading::message(ui, &summary, self.views.get(id), self.files.get(id), &context) {
                        intent = Some(i);
                    }
                });
                ui.add_space(8.0);
            }
        });
        if let Some((message, i)) = intent {
            self.on_read_intent(message, i);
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
                    let subject = if item.message.subject.is_empty() { "(không tiêu đề)" } else { item.message.subject.as_str() };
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

    /// The red band over everything while mail is forwarded outside the organisation.
    fn forwarding_banner(&mut self, ui: &mut egui::Ui) {
        let mut act = None;
        for alert in &self.alerts {
            ui.horizontal_wrapped(|ui| {
                let source = match alert.source {
                    ForwardingSource::LocalRule => "bộ lọc trong VietMail",
                    ForwardingSource::ServerSieve => "quy tắc trên máy chủ (không do VietMail tạo)",
                };
                ui.label(
                    RichText::new(format!("⚠ Thư của bạn đang tự động chuyển tiếp ra ngoài tổ chức tới {} — {source}.", alert.target_address))
                        .strong()
                        .color(Color32::WHITE),
                );
                if ui.button("Tắt chuyển tiếp").clicked() {
                    act = Some((alert.target_address.clone(), false));
                }
                if ui.button("Tôi đã đặt, giữ nguyên").clicked() {
                    act = Some((alert.target_address.clone(), true));
                }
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
                2 => self.changed("Đã ghi nhận.", None, Command::ResolveReview { account, item, resolution: ReviewResolution::Delivered }),
                4 => self.command(Tag::Undone { account, draft }, Command::CancelScheduled { account, item }),
                _ => self.changed("Đang gửi lại.", None, Command::ResolveReview { account, item, resolution: ReviewResolution::SendAgain }),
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
            for t in shown.iter().filter_map(|&i| self.toasts.get(i)) {
                let color = if t.error { Color32::from_rgb(170, 40, 40) } else { Color32::from_rgb(40, 40, 48) };
                egui::Frame::new().fill(color).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
                    ui.set_max_width(width - 20.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Label::new(RichText::new(&t.text).color(Color32::WHITE)).wrap());
                        if let Some(u) = t.undo
                            && ui.button(format!("Hoàn tác ({}s)", t.until.saturating_duration_since(now).as_secs() + 1)).clicked()
                        {
                            undo = Some(u);
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });
        if let Some((account, item)) = undo {
            self.toasts.retain(|t| t.undo != Some((account, item)));
            let draft = self.outbox.iter().find(|i| i.id == item).map(|i| i.draft);
            match draft {
                Some(draft) => self.command(Tag::Undone { account, draft }, Command::UndoSend { account, item }),
                // The outbox list may lag behind the toast: undo, then reopen from the drafts.
                None => self.changed("Đã hoàn tác: thư nằm lại trong Thư nháp.", None, Command::UndoSend { account, item }),
            }
        }
    }
}

impl eframe::App for DesktopApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.handle(&ctx);

        egui::Panel::top("toolbar").show(ui, |ui| {
            ui.add_space(4.0);
            self.toolbar(ui);
            ui.add_space(2.0);
        });
        if !self.alerts.is_empty() {
            egui::Panel::top("forwarding")
                .frame(egui::Frame::default().fill(Color32::from_rgb(170, 30, 30)).inner_margin(6.0))
                .show(ui, |ui| self.forwarding_banner(ui));
        }
        // Wide enough for an address and "Lưu trữ" / "Thư nháp" with their counts on one line.
        egui::Panel::left("folders").resizable(true).default_size(270.0).min_size(SIDEBAR_MIN_WIDTH).show(ui, |ui| self.folders(ui));
        match self.pane {
            Pane::Right => {
                egui::Panel::left("list").resizable(true).default_size(380.0).show(ui, |ui| self.list(ui));
                egui::CentralPanel::default().show(ui, |ui| self.reading_pane(ui));
            }
            Pane::Bottom => {
                egui::Panel::bottom("reading").resizable(true).default_size(360.0).show(ui, |ui| self.reading_pane(ui));
                egui::CentralPanel::default().show(ui, |ui| self.list(ui));
            }
            Pane::Off => {
                egui::CentralPanel::default().show(ui, |ui| {
                    if self.open.is_empty() {
                        self.list(ui);
                    } else {
                        self.reading_pane(ui);
                    }
                });
            }
        }

        if let Some(compose) = &mut self.compose {
            let mut open = true;
            let senders: Vec<(AccountId, String)> = self.accounts.iter().map(|a| (a.record.id, a.record.address.addr.clone())).collect();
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
            let submit = form.show(&ctx, &mut open);
            if !open {
                self.account_form = None;
            } else if submit {
                self.add_account();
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
    }
}

/// One row of the conversation list.
struct Row<'a> {
    title: &'a str,
    subject: &'a str,
    snippet: &'a str,
    date: String,
    unread: bool,
    pinned: bool,
    flagged: bool,
    count: usize,
}

impl Row<'_> {
    /// Draws the row; `true` when clicked.
    fn show(&self, ui: &mut egui::Ui, selected: bool, compact: bool) -> bool {
        let fill = if selected { ui.visuals().selection.bg_fill.gamma_multiply(0.5) } else { Color32::TRANSPARENT };
        let margin = if compact { 3.0 } else { 7.0 };
        let response = egui::Frame::new()
            .fill(fill)
            .inner_margin(margin)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    if self.pinned {
                        ui.label("📌");
                    }
                    let mut title = RichText::new(self.title);
                    if self.unread {
                        title = title.strong().color(ui.visuals().strong_text_color());
                    }
                    ui.add(egui::Label::new(title).truncate());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(&self.date).weak());
                        if self.flagged {
                            ui.colored_label(Color32::from_rgb(190, 40, 40), "⚑");
                        }
                        if self.count > 1 {
                            ui.label(RichText::new(format!("({})", self.count)).weak());
                        }
                    });
                });
                let mut subject = RichText::new(self.subject);
                if self.unread {
                    subject = subject.strong();
                }
                ui.add(egui::Label::new(subject).truncate());
                if !compact && !self.snippet.is_empty() {
                    ui.add(egui::Label::new(RichText::new(self.snippet).weak()).truncate());
                }
            })
            .response;
        let clicked = ui.interact(response.rect, response.id.with("row"), egui::Sense::click()).clicked();
        ui.separator();
        clicked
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
        Some(MailboxRole::Inbox) => "📥 Hộp thư đến".into(),
        Some(MailboxRole::Drafts) => "📝 Thư nháp".into(),
        Some(MailboxRole::Sent) => "📤 Đã gửi".into(),
        Some(MailboxRole::Archive) => "🗄 Lưu trữ".into(),
        Some(MailboxRole::Templates) => "📋 Mẫu".into(),
        Some(MailboxRole::Junk) => "⚠ Thư rác".into(),
        Some(MailboxRole::Trash) => "🗑 Thùng rác".into(),
        None => format!("📁 {}", m.name),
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

/// The Windows system fonts (egui's bundled fonts are not built in): Segoe UI draws every
/// Vietnamese letter, Segoe UI Symbol and Emoji the toolbar and folder icons, Consolas code.
fn install_fonts(ctx: &egui::Context) {
    use egui::FontFamily::{Monospace, Proportional};
    use egui::epaint::text::{FontData, FontInsert, FontPriority, InsertFontFamily};
    let Some(windir) = std::env::var_os("WINDIR") else { return };
    let fonts = std::path::Path::new(&windir).join("Fonts");
    let both = |priority| {
        vec![InsertFontFamily { family: Proportional, priority }, InsertFontFamily { family: Monospace, priority }]
    };
    let faces = [
        ("segoeui.ttf", vec![InsertFontFamily { family: Proportional, priority: FontPriority::Highest }]),
        ("consola.ttf", vec![InsertFontFamily { family: Monospace, priority: FontPriority::Highest }]),
        // Vietnamese letters for code text, then icons for both families.
        ("segoeui.ttf#mono", vec![InsertFontFamily { family: Monospace, priority: FontPriority::Lowest }]),
        ("seguisym.ttf", both(FontPriority::Lowest)),
        ("seguiemj.ttf", both(FontPriority::Lowest)),
    ];
    for (name, families) in faces {
        let file = name.split('#').next().unwrap_or(name);
        if let Ok(bytes) = std::fs::read(fonts.join(file)) {
            ctx.add_font(FontInsert::new(name, FontData::from_owned(bytes), families));
        }
    }
}

/// Now, for callers that need it outside the app (kept on the engine's clock type).
#[must_use]
pub fn now() -> UtcTimestamp {
    SystemClock::new().now_utc()
}
