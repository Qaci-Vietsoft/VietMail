//! The demo window: accounts and folders | conversation list | reading pane, a toolbar, the
//! compose and add-account windows, the outbox, and toasts (with "Hoàn tác" after sending).
//!
//! Every change goes through `EngineFacade` ([`Command`] / [`Query`]); lists are refreshed from
//! the engine after each change and on every [`DomainEvent`], never patched locally.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, RichText};
use vietmail_core_types::{
    AccountId, DraftId, ErrorCode, Keyword, MailboxId, MailboxRole, MessageId, OutboxItemId, OutboxState, UtcTimestamp,
};
use vietmail_engine::{
    AccountStatus, AccountView, AttachmentView, CalendarSync, Command, CommandResult, DraftKind, MailboxView, MessageView,
    Query, QueryResult, ReportKind, ReviewResolution, SendSchedule, TemplateInfo, ThreadSort, ThreadView,
};
use vietmail_host::Host;
use vietmail_ports::{BrowserLauncher, Clock, MessageRecord, OutboxItem, Page, SystemClock};

use crate::account_form::AccountForm;
use crate::bridge::{Bridge, Done, Update};
use crate::compose::{Compose, ComposeIntent, content_type_for};
use crate::reading::{self, MessageSummary, ReadIntent};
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
    Search,
    Outbox(AccountId),
    Drafts(AccountId),
    Templates,
    OpenDraft,
    Saved,
    Sent,
    Discarded,
    Attached { filename: String },
    Salutation,
    Undone { account: AccountId, draft: DraftId },
    AccountAdded,
    Print,
    /// The attached files of a message.
    Files(MessageId),
    /// An answered invitation (re-read afterwards).
    Answered(MessageId),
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

struct Toast {
    text: String,
    error: bool,
    until: Instant,
    undo: Option<(AccountId, OutboxItemId)>,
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
    selected_thread: Option<vietmail_core_types::ThreadId>,
    search: String,
    hits: Option<Vec<MessageRecord>>,
    sort: ThreadSort,
    pinned_first: bool,
    pane: Pane,
    density: Density,
    templates: Vec<TemplateInfo>,
    outbox: Vec<OutboxItem>,
    draft_subjects: HashMap<DraftId, String>,
    show_outbox: bool,
    compose: Option<Compose>,
    account_form: Option<AccountForm>,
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
            selected_thread: None,
            search: String::new(),
            hits: None,
            sort: ThreadSort::DateDesc,
            pinned_first: true,
            pane: Pane::Right,
            density: Density::Comfortable,
            templates: Vec::new(),
            outbox: Vec::new(),
            draft_subjects: HashMap::new(),
            show_outbox: false,
            compose: None,
            account_form: None,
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
            if let Some(mailbox) = self.mailbox {
                self.load_mailbox(account, mailbox);
            }
        }
    }

    fn load_mailbox(&self, account: AccountId, mailbox: MailboxId) {
        self.query(
            Tag::Threads(account, mailbox),
            Query::Threads { account, mailbox, sort: self.sort, pinned_first: self.pinned_first, page: PAGE },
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
            self.hits = None;
        }
        self.refresh();
    }

    fn select_mailbox(&mut self, mailbox: MailboxId) {
        self.mailbox = Some(mailbox);
        self.open.clear();
        self.selected_thread = None;
        self.hits = None;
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
                    if let vietmail_engine::DomainEvent::SyncFailed { error, .. } = &event {
                        self.toast(format!("Đồng bộ thất bại: {}", texts::error(error)), true);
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
            (Tag::Search, Done::Query(QueryResult::Messages { messages })) => {
                self.records.extend(messages.iter().map(|m| (m.id, m.clone())));
                self.hits = Some(messages);
            }
            (Tag::Read(id), Done::Command(CommandResult::Reading { view })) => {
                self.views.insert(id, Ok(*view));
                // The body is stored now: its files can be listed.
                if let Some(account) = self.account {
                    self.query(Tag::Files(id), Query::Attachments { account, message: id });
                }
            }
            (Tag::Files(id), Done::Query(QueryResult::Attachments { attachments })) => {
                self.files.insert(id, attachments);
            }
            (Tag::Answered(id), Done::Command(CommandResult::InvitationAnswered { calendar, .. })) => {
                let (text, error) = match calendar {
                    CalendarSync::Synced => ("Đã gửi phản hồi và cập nhật VietCalendar.".to_owned(), false),
                    CalendarSync::Missing => ("Đã gửi phản hồi. Máy chưa có VietCalendar nên lịch chưa được cập nhật.".to_owned(), false),
                    CalendarSync::Failed { error } => {
                        (format!("Đã gửi phản hồi, nhưng VietCalendar báo lỗi: {}", texts::error(&error)), true)
                    }
                };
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
            Tag::Read(id) => {
                self.views.insert(id, Err(texts::error(e)));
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
            Tag::AccountAdded => {
                if let Some(f) = &mut self.account_form {
                    f.busy = false;
                    f.error = Some(texts::error(e));
                }
            }
            Tag::Saved | Tag::Salutation => {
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
        }
    }

    fn on_compose_intent(&mut self, intent: ComposeIntent) {
        let Some(c) = &mut self.compose else { return };
        let (account, draft, content) = (c.account, c.draft, c.content());
        match intent {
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
            ComposeIntent::Discard => self.command(Tag::Discarded, Command::DiscardDraft { account, draft }),
            ComposeIntent::AttachFiles => {
                for path in rfd::FileDialog::new().set_title("Chọn tệp đính kèm").pick_files().unwrap_or_default() {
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
            if ui.button("+ Tài khoản").clicked() {
                self.account_form = Some(AccountForm::default());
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
                self.hits = None;
                self.search.clear();
            }
        });
    }

    fn run_search(&mut self) {
        let query = self.search.trim().to_owned();
        match self.account {
            Some(account) if !query.is_empty() => {
                self.open.clear();
                self.query(Tag::Search, Query::Search { account, query, mailbox: None });
            }
            _ => self.hits = None,
        }
    }

    fn folders(&mut self, ui: &mut egui::Ui) {
        let mut pick_account = None;
        let mut pick_mailbox = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            for a in &self.accounts {
                let selected = self.account == Some(a.record.id);
                let status = match a.status {
                    AccountStatus::Active => "",
                    AccountStatus::AuthRequired => " ⚠ cần đăng nhập",
                    AccountStatus::Offline => " (ngoại tuyến)",
                };
                let label = format!("👤 {}{status}", a.record.address.addr);
                if ui.selectable_label(selected, RichText::new(label).strong()).clicked() {
                    pick_account = Some(a.record.id);
                }
                if !selected {
                    continue;
                }
                for m in &self.mailboxes {
                    let name = folder_name(&m.record);
                    let text = if m.unread > 0 { format!("    {name}  ({})", m.unread) } else { format!("    {name}") };
                    let text = if m.unread > 0 { RichText::new(text).strong() } else { RichText::new(text) };
                    if ui.selectable_label(self.mailbox == Some(m.record.id) && self.hits.is_none(), text).clicked() {
                        pick_mailbox = Some(m.record.id);
                    }
                }
                ui.add_space(6.0);
            }
        });
        if let Some(a) = pick_account {
            self.select_account(a);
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
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            if let Some(hits) = &self.hits {
                ui.label(RichText::new(format!("{} kết quả cho \"{}\"", hits.len(), self.search)).weak());
                for m in hits {
                    let s = MessageSummary::of(m);
                    let selected = self.open == [m.id];
                    let row = Row { title: &s.from, subject: &s.subject, snippet: "", date: texts::short_date(s.at, now), unread: !s.seen, pinned: s.pinned, flagged: s.flagged, count: 1 };
                    if row.show(ui, selected, compact) {
                        open_hit = Some(m.id);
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
            for id in &self.open {
                let Some(record) = self.records.get(id) else { continue };
                let summary = MessageSummary::of(record);
                egui::Frame::group(ui.style()).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(i) = reading::message(ui, &summary, self.views.get(id), self.files.get(id)) {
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

    fn outbox_window(&mut self, ctx: &egui::Context) {
        let mut open = self.show_outbox;
        let mut act = None;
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
        egui::Area::new(egui::Id::unique("toasts")).anchor(egui::Align2::RIGHT_BOTTOM, [-12.0, -12.0]).show(ctx, |ui| {
            for t in &self.toasts {
                let color = if t.error { Color32::from_rgb(170, 40, 40) } else { Color32::from_rgb(40, 40, 48) };
                egui::Frame::new().fill(color).corner_radius(6.0).inner_margin(10.0).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&t.text).color(Color32::WHITE));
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
        egui::Panel::left("folders").resizable(true).default_size(240.0).show(ui, |ui| self.folders(ui));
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
            let intent = compose.show(&ctx, &mut open);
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
        if self.show_outbox {
            self.outbox_window(&ctx);
        }
        self.link_dialog(&ctx);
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
