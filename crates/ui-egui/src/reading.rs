//! The reading pane: the action bar, each message's sender row and verification pill, security
//! banners (VietSoft `Message` style), a meeting invitation card, the message card with its safe
//! display blocks, and file cards (save, or open in a VietSoft Suite application).
//!
//! Only the engine's display tree is drawn (never the mail's HTML): text, links, lists, quotes,
//! tables and approved raster images. Pending or unavailable images show alternative text.

#[path = "reading_images.rs"]
mod reading_images;
#[path = "reading_remote.rs"]
mod reading_remote;
use reading_images::Images;

use eframe::egui::{self, Color32, RichText, Ui};
use vietmail_core_types::{
    DisplayBlock, EmailAddress, ImageState, Inline, ItipMethod, Keyword, MailboxId, MessageId,
    PhishingWarning, RsvpResponse, SuiteApp, UtcTimestamp, dangerous_extension,
};
use vietmail_engine::{AttachmentView, InvitationApproval, InvitationView, MessageView, UnsubscribeOption};
use vietmail_ports::MessageRecord;

use crate::icons::{self, Icon};
use crate::theme::{self, Palette, Tone};
use crate::{texts, widgets};

/// The header of a message as the pane shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSummary {
    pub id: MessageId,
    pub subject: String,
    /// `Name <addr>` or the address.
    pub from: String,
    pub from_addr: String,
    pub to: String,
    pub at: UtcTimestamp,
    pub pinned: bool,
    pub flagged: bool,
    pub important: bool,
    pub junk: bool,
    pub seen: bool,
}

impl MessageSummary {
    #[must_use]
    pub fn of(m: &MessageRecord) -> Self {
        let has = |k: &str| m.keywords.iter().any(|x| x.as_str() == k);
        Self {
            id: m.id,
            subject: if m.subject.is_empty() { "(không có tiêu đề)".into() } else { m.subject.clone() },
            from: m.from.first().map(show_address).unwrap_or_default(),
            from_addr: m.from.first().map(|a| a.addr.clone()).unwrap_or_default(),
            to: m.to.iter().chain(&m.cc).map(show_address).collect::<Vec<_>>().join(", "),
            at: m.sent_at.unwrap_or(m.received_at),
            pinned: has(Keyword::PINNED),
            flagged: has(Keyword::FLAGGED),
            important: has(Keyword::IMPORTANT),
            junk: has(Keyword::JUNK),
            seen: has(Keyword::SEEN),
        }
    }
}

/// `Name <addr>`, or the address alone.
#[must_use]
pub fn show_address(a: &EmailAddress) -> String {
    match &a.name {
        Some(name) if !name.trim().is_empty() => format!("{name} <{}>", a.addr),
        _ => a.addr.clone(),
    }
}

/// What the user asked of a message in the reading pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadIntent {
    Reply {
        all: bool,
    },
    Forward,
    TogglePin,
    ToggleFlag,
    MarkUnread,
    Archive,
    Delete,
    ReportSpam,
    /// "Không phải thư rác": back to Hộp thư đến.
    NotJunk,
    ReportPhishing,
    Print,
    ImmersiveReader,
    Unsubscribe,
    /// `names`: the other domain the link's text names, as the pane shows it.
    OpenLink {
        href: String,
        names: Option<String>,
    },
    /// Answer the meeting invitation.
    Rsvp {
        response: RsvpResponse,
    },
    OpenVietCalendar,
    /// Remove a cancelled meeting from VietCalendar.
    RemoveCancelled,
    /// Save attachment `index` into a folder the user picks.
    SaveFile {
        index: u32,
    },
    /// Open attachment `index` in its VietSoft Suite application.
    OpenFile {
        index: u32,
    },
    /// Print on a printer (the engine's print service).
    PrintDevice,
    MoveTo {
        mailbox: MailboxId,
    },
    AddLabel {
        label: String,
    },
    RemoveLabel {
        label: String,
    },
    /// Shared mailbox work status (`None` clears it); `assign_me` takes the message.
    Workflow {
        status: Option<String>,
        assign_me: bool,
    },
    /// Hide from Hộp thư đến until the chosen time.
    Snooze {
        choice: SnoozeChoice,
    },
    /// Always (`allow`) or never show this sender's remote images.
    SenderImages {
        allow: bool,
    },
    /// Answer the sender's read receipt request.
    ReadReceipt {
        send: bool,
    },
    /// Clear this sender's mail out of the folder into Thùng rác.
    Sweep {
        mode: vietmail_model::SweepMode,
    },
    /// Always show this sender in that tab of Hộp thư đến.
    FocusSender {
        focus: vietmail_model::Focus,
    },
    QuickStep {
        name: String,
    },
    /// Save the summary table of this message's invoices (CSV).
    ExportInvoices,
    /// A manual AI action: asks for confirmation before anything is sent.
    Ai {
        action: crate::ai::AiAction,
    },
}

/// The wake times offered by the "Tạm ẩn" menu (decision 8.2), all in Vietnam time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeChoice {
    /// In three hours.
    LaterToday,
    /// 13:00 today, offered only before 12:30.
    ThisAfternoon,
    /// 08:00 tomorrow.
    Tomorrow,
    /// 08:00 on Saturday, offered Monday to Thursday.
    Weekend,
    /// 08:00 next Monday.
    NextWeek,
    /// "Chọn ngày giờ…": asks for a time; its [`wake_at`](Self::wake_at) is where the calendar
    /// starts (tomorrow 08:00).
    Custom,
    /// A time picked in the calendar.
    At(UtcTimestamp),
}

impl SnoozeChoice {
    /// The menu entries at `now`: the quick times that make sense then, and "Chọn ngày giờ…".
    #[must_use]
    pub fn offered(now: UtcTimestamp) -> Vec<Self> {
        let local = crate::send_later::local(now);
        let mut out = vec![Self::LaterToday];
        if local.hour * 60 + local.minute < 12 * 60 + 30 {
            out.push(Self::ThisAfternoon);
        }
        out.push(Self::Tomorrow);
        let tomorrow = Self::Tomorrow.wake_at(now);
        // Friday: Saturday morning is tomorrow; the weekend itself: next week comes first.
        if (0..4).contains(&weekday(now)) {
            out.push(Self::Weekend);
        }
        if Self::NextWeek.wake_at(now) != tomorrow {
            out.push(Self::NextWeek);
        }
        out.push(Self::Custom);
        out
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::LaterToday => "Ba giờ nữa",
            Self::ThisAfternoon => "Chiều nay",
            Self::Tomorrow => "8:00 sáng mai",
            Self::Weekend => "Cuối tuần",
            Self::NextWeek => "8:00 thứ Hai tuần sau",
            Self::Custom => "Chọn ngày giờ…",
            Self::At(_) => "Giờ đã chọn",
        }
    }

    /// The menu text at `now`: the label, then the wake time where the label does not say it.
    #[must_use]
    pub fn menu_text(self, now: UtcTimestamp) -> String {
        match self {
            Self::LaterToday | Self::ThisAfternoon | Self::Weekend | Self::At(_) => {
                format!("{} · {}", self.label(), texts::date_time(self.wake_at(now)))
            }
            Self::Tomorrow | Self::NextWeek | Self::Custom => self.label().to_owned(),
        }
    }

    /// The wake time after `now`.
    #[must_use]
    pub fn wake_at(self, now: UtcTimestamp) -> UtcTimestamp {
        const DAY: i64 = 86_400_000;
        let shift = crate::texts::ICT_OFFSET_MINUTES * 60_000;
        let local = now.as_millis().saturating_add(shift);
        let today = local.div_euclid(DAY) * DAY;
        let eight = 8 * 3_600_000;
        let days = match self {
            Self::LaterToday => return now.saturating_add_millis(3 * 3_600_000),
            Self::At(at) => return at,
            Self::ThisAfternoon => return UtcTimestamp::from_millis(today + 13 * 3_600_000 - shift),
            Self::Tomorrow | Self::Custom => 1,
            Self::Weekend => (5 - weekday(now)).rem_euclid(7).max(1),
            Self::NextWeek => 7 - weekday(now),
        };
        UtcTimestamp::from_millis(today + days * DAY + eight - shift)
    }
}

/// The weekday in Vietnam at `now`, Monday = 0.
fn weekday(now: UtcTimestamp) -> i64 {
    let local = now.as_millis().saturating_add(crate::texts::ICT_OFFSET_MINUTES * 60_000);
    // 1970-01-01 was a Thursday: day 0 → weekday 3 counting from Monday.
    (local.div_euclid(86_400_000) + 3).rem_euclid(7)
}

/// What the reading pane needs besides the message: where it can go and how it is labelled.
#[derive(Debug, Clone, Default)]
pub struct ReadContext {
    /// Folders the message may move to.
    pub folders: Vec<(MailboxId, String)>,
    /// Every label name of the account.
    pub known_labels: Vec<String>,
    /// The labels on this message.
    pub labels: Vec<String>,
    /// The account is a shared mailbox: show the work status menu.
    pub shared: bool,
    /// Names of the account's Quick Steps.
    pub quick_steps: Vec<String>,
    /// The XML attachments read as invoices.
    pub invoices: Vec<vietmail_engine::EInvoiceView>,
    /// Attachments whose name or text matched the current search.
    pub matched_files: Vec<String>,
    /// The message is in Thư rác: remote images stay blocked whatever the sender.
    pub in_junk: bool,
    /// The account's AI provider, by name, when it can be used: "Trợ lý AI" is offered.
    pub ai: Option<&'static str>,
}

/// The verification pill next to the sender, only when there is something to say: a risk, mail
/// from outside the organisation, or a valid digital signature ("đã xác thực" is claimed only
/// then). Ordinary clean mail has no pill, like Gmail and Outlook.
#[must_use]
pub fn verification(view: &MessageView) -> Option<(Tone, Icon, &'static str)> {
    let band = SecurityBand::of(view);
    let signed = view
        .signatures
        .iter()
        .any(|s| matches!(texts::signature(s.protocol, &s.report, s.signer.as_deref()).0, BandLevel::Trusted));
    let external = view.warnings.iter().any(|w| matches!(w, PhishingWarning::ExternalSender { .. }));
    match band.level {
        BandLevel::Danger => Some((Tone::Bad, Icon::ShieldAlert, "Cảnh báo bảo mật")),
        BandLevel::Caution => Some((Tone::Wait, Icon::Alert, "Cần lưu ý")),
        BandLevel::Trusted if external => Some((Tone::Wait, Icon::Alert, "Người gửi bên ngoài")),
        BandLevel::Trusted if signed => Some((Tone::Ok, Icon::ShieldCheck, "Người gửi đã xác thực")),
        BandLevel::Trusted => None,
    }
}

/// The sender's name without the address (`Name <addr>` → `Name`).
#[must_use]
pub fn sender_name(from: &str) -> &str {
    match from.split_once('<') {
        Some((name, rest)) => {
            let name = name.trim().trim_matches('"').trim();
            if name.is_empty() { rest.trim_end_matches('>').trim() } else { name }
        }
        None => from.trim(),
    }
}

/// Whether the action bar has room to name its reply buttons ("Trả lời", "Trả lời tất cả",
/// "Chuyển tiếp"); narrower, they are icons with a tooltip like the rest.
#[must_use]
pub fn bar_labels(width: f32) -> bool {
    width >= 560.0
}

/// The action bar over the open conversation: reply, reply all and forward (on its newest
/// message; named when there is room), archive and delete (the whole conversation) as icons,
/// then "Thêm" with everything else.
pub fn action_bar(
    ui: &mut Ui,
    summary: &MessageSummary,
    view: Option<&MessageView>,
    context: &ReadContext,
) -> Option<(MessageId, ReadIntent)> {
    let mut intent = None;
    let mut ask = |i: ReadIntent| intent = Some((summary.id, i));
    let labels = bar_labels(ui.available_width());
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (icon, tip, i) in [
            (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
            (Icon::ReplyAll, "Trả lời tất cả", ReadIntent::Reply { all: true }),
            (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
        ] {
            let clicked = if labels {
                widgets::button(ui, widgets::Kind::Secondary, Some(icon), tip, 32.0).clicked()
            } else {
                widgets::icon_button(ui, icon, tip, 36.0).clicked()
            };
            if clicked {
                ask(i);
            }
        }
        if labels {
            ui.add_space(6.0);
        }
        for (icon, tip, i) in [
            (Icon::Archive, "Lưu trữ cuộc trò chuyện", ReadIntent::Archive),
            (Icon::Trash, "Xóa cuộc trò chuyện", ReadIntent::Delete),
        ] {
            if widgets::icon_button(ui, icon, tip, 36.0).clicked() {
                ask(i);
            }
        }
        let more = widgets::icon_button(ui, Icon::More, "Thêm", 36.0);
        more_menu(&more, summary, view, context, &mut ask);
        ui.add_space(6.0);
        if summary.pinned {
            icons::show(ui, Icon::Pin, 16.0, Palette::get(ui).muted_fg).on_hover_text("Đã ghim");
        }
        if summary.flagged {
            icons::show(ui, Icon::Flag, 16.0, Palette::get(ui).danger).on_hover_text("Đã gắn cờ");
        }
    });
    intent
}

/// The "Thêm" menu of a message: every action not on the bar.
#[allow(clippy::too_many_lines)] // one entry per action
fn more_menu(
    anchor: &egui::Response,
    summary: &MessageSummary,
    view: Option<&MessageView>,
    context: &ReadContext,
    ask: &mut impl FnMut(ReadIntent),
) {
    use egui::containers::menu::SubMenuButton;
    let readable = view.is_some();
    egui::Popup::menu(anchor).width(240.0).show(|ui| {
        let item = |ui: &mut Ui, icon: Icon, text: &str| widgets::menu_item(ui, icon, text).clicked();
        if item(ui, Icon::Pin, if summary.pinned { "Bỏ ghim" } else { "Ghim" }) {
            ask(ReadIntent::TogglePin);
        }
        if item(ui, Icon::Flag, if summary.flagged { "Bỏ cờ" } else { "Gắn cờ" }) {
            ask(ReadIntent::ToggleFlag);
        }
        if item(ui, Icon::Mail, "Đánh dấu chưa đọc") {
            ask(ReadIntent::MarkUnread);
        }
        ui.separator();
        SubMenuButton::new((icons::atom(Icon::Folder, 16.0), "Di chuyển tới")).ui(ui, |ui| {
            for (id, name) in &context.folders {
                if ui.button(name).clicked() {
                    ask(ReadIntent::MoveTo { mailbox: *id });
                }
            }
        });
        SubMenuButton::new((icons::atom(Icon::Tag, 16.0), "Nhãn")).config(sticky()).ui(ui, |ui| {
            for label in context.known_labels.iter().filter(|l| !context.labels.contains(l)) {
                if ui.button(label).clicked() {
                    ask(ReadIntent::AddLabel { label: label.clone() });
                    ui.close();
                }
            }
            if !context.known_labels.is_empty() {
                ui.separator();
            }
            let id = ui.make_persistent_id(("new-label", summary.id));
            let mut text = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut text).hint_text("Nhãn mới").desired_width(130.0));
                if ui.button("Gắn").clicked() && !text.trim().is_empty() {
                    ask(ReadIntent::AddLabel { label: text.trim().to_owned() });
                    text.clear();
                    ui.close();
                }
            });
            ui.data_mut(|d| d.insert_temp(id, text));
        });
        SubMenuButton::new((icons::atom(Icon::Clock, 16.0), "Tạm ẩn")).ui(ui, |ui| {
            let now = crate::app::now();
            for choice in SnoozeChoice::offered(now) {
                if ui.button(choice.menu_text(now)).clicked() {
                    ask(ReadIntent::Snooze { choice });
                }
            }
        });
        SubMenuButton::new((icons::atom(Icon::Broom, 16.0), "Dọn thư")).ui(ui, |ui| {
            use vietmail_model::{Focus, SweepMode};
            ui.label(RichText::new(format!("Thư từ {} trong thư mục này:", sender_name(&summary.from))).weak());
            for (mode, label) in [
                (SweepMode::MoveAll, "Xóa tất cả"),
                (SweepMode::MoveAllAndFuture, "Xóa tất cả và cả thư sau này"),
                (SweepMode::KeepLatest, "Chỉ giữ thư mới nhất"),
                (SweepMode::KeepRecent { days: 10 }, "Xóa thư cũ hơn 10 ngày"),
            ] {
                if ui.button(label).clicked() {
                    ask(ReadIntent::Sweep { mode });
                }
            }
            ui.separator();
            if ui.button("Luôn đưa người gửi này vào Ưu tiên").clicked() {
                ask(ReadIntent::FocusSender { focus: Focus::Focused });
            }
            if ui.button("Luôn đưa người gửi này vào Khác").clicked() {
                ask(ReadIntent::FocusSender { focus: Focus::Other });
            }
        });
        if let Some(view) = view {
            reading_remote::menu_items(ui, summary.id, view, ask);
        }
        if !context.quick_steps.is_empty() {
            SubMenuButton::new((icons::atom(Icon::Bolt, 16.0), "Thao tác nhanh")).ui(ui, |ui| {
                for name in &context.quick_steps {
                    if ui.button(name).clicked() {
                        ask(ReadIntent::QuickStep { name: name.clone() });
                    }
                }
            });
        }
        if context.shared {
            SubMenuButton::new((icons::atom(Icon::User, 16.0), "Trạng thái xử lý")).ui(ui, |ui| {
                for (status, word) in [("open", "Mới"), ("pending", "Đang xử lý"), ("done", "Đã xong")] {
                    if ui.button(word).clicked() {
                        ask(ReadIntent::Workflow { status: Some(status.into()), assign_me: false });
                    }
                }
                if ui.button("Tôi nhận xử lý").clicked() {
                    ask(ReadIntent::Workflow { status: Some("pending".into()), assign_me: true });
                }
                if ui.button("Bỏ trạng thái").clicked() {
                    ask(ReadIntent::Workflow { status: None, assign_me: false });
                }
            });
        }
        ui.separator();
        if ui
            .add_enabled(
                readable,
                egui::Button::new((icons::atom(Icon::BookOpen, 16.0), "Đọc tập trung")).frame_when_inactive(false),
            )
            .clicked()
        {
            ask(ReadIntent::ImmersiveReader);
        }
        if let Some(provider) = context.ai {
            SubMenuButton::new((icons::atom(Icon::Sparkles, 16.0), "Trợ lý AI")).ui(ui, |ui| {
                ui.label(RichText::new(format!("{provider} · hỏi trước khi gửi")).weak());
                for action in crate::ai::AiAction::ALL {
                    if ui.add_enabled(readable, egui::Button::new(action.label())).clicked() {
                        ask(ReadIntent::Ai { action });
                    }
                }
            });
        }
        SubMenuButton::new((icons::atom(Icon::Printer, 16.0), "In")).ui(ui, |ui| {
            // "In ngay" goes through the Windows print service; the HTML export always works.
            if item(ui, Icon::Printer, "In ngay") {
                ask(ReadIntent::PrintDevice);
            }
            if item(ui, Icon::Download, "Xuất bản in (HTML)…") {
                ask(ReadIntent::Print);
            }
        });
        ui.separator();
        if !context.in_junk && !summary.junk && item(ui, Icon::Junk, "Báo thư rác") {
            ask(ReadIntent::ReportSpam);
        }
        if item(ui, Icon::ShieldAlert, "Báo lừa đảo") {
            ask(ReadIntent::ReportPhishing);
        }
    });
}

/// A submenu that stays open while its text field is used.
fn sticky() -> egui::containers::menu::MenuConfig {
    egui::containers::menu::MenuConfig::new().close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
}

/// Draws one message of the open conversation: the sender row with its verification pill, the
/// labels, the banners, then the body card with its files. Returns the user's request.
pub fn message(
    ui: &mut Ui,
    summary: &MessageSummary,
    view: Option<&Result<MessageView, String>>,
    files: Option<&Vec<AttachmentView>>,
    context: &ReadContext,
    with_menu: bool,
) -> Option<(MessageId, ReadIntent)> {
    let mut intent = None;
    let mut ask = |i: ReadIntent| intent = Some((summary.id, i));
    let p = Palette::get(ui);
    let pill = view.and_then(|v| v.as_ref().ok()).and_then(verification);
    let inline_controls = ui.available_width() >= if with_menu { 540.0 } else { 380.0 };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        widgets::avatar(ui, &summary.from, 40.0, 12.0);
        let text_width = if inline_controls {
            let reserve = if with_menu {
                if pill.is_some() { 365.0 } else { 170.0 }
            } else if pill.is_some() {
                220.0
            } else {
                0.0
            };
            (ui.available_width() - reserve).max(140.0)
        } else {
            ui.available_width().max(120.0)
        };
        ui.allocate_ui_with_layout(egui::vec2(text_width, 40.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.add(
                egui::Label::new(theme::bold(sender_name(&summary.from), theme::SIZE_BODY).color(p.heading)).truncate(),
            )
            .on_hover_text(&summary.from);
            let to = if summary.to.is_empty() { String::new() } else { format!("gửi tới {} · ", summary.to) };
            ui.add(
                egui::Label::new(
                    RichText::new(format!("{to}{}", texts::date_time(summary.at))).size(13.0).color(p.muted_fg),
                )
                .truncate(),
            );
        });
        if inline_controls {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if with_menu {
                    let more = widgets::icon_button(ui, Icon::More, "Thao tác với thư này", 32.0);
                    more_menu(&more, summary, view.and_then(|v| v.as_ref().ok()), context, &mut ask);
                    for (icon, tip, i) in [
                        (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
                        (Icon::ReplyAll, "Trả lời tất cả", ReadIntent::Reply { all: true }),
                        (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
                    ] {
                        if widgets::icon_button(ui, icon, tip, 32.0).clicked() {
                            ask(i);
                        }
                    }
                }
                if let Some((tone, icon, text)) = pill {
                    widgets::pill(ui, Some(icon), text, tone);
                }
            });
        }
    });
    if !inline_controls && (with_menu || pill.is_some()) {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            if let Some((tone, icon, text)) = pill {
                widgets::pill(ui, Some(icon), text, tone);
            }
            if with_menu {
                for (icon, tip, i) in [
                    (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
                    (Icon::ReplyAll, "Trả lời tất cả", ReadIntent::Reply { all: true }),
                    (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
                ] {
                    if widgets::icon_button(ui, icon, tip, 32.0).clicked() {
                        ask(i);
                    }
                }
                let more = widgets::icon_button(ui, Icon::More, "Thao tác với thư này", 32.0);
                more_menu(&more, summary, view.and_then(|v| v.as_ref().ok()), context, &mut ask);
            }
        });
    }
    if summary.important || !context.labels.is_empty() {
        ui.horizontal_wrapped(|ui| {
            if summary.important {
                icons::show(ui, Icon::Tag, 16.0, p.wait_fg);
                ui.label(RichText::new("Quan trọng").strong().color(p.wait_fg));
            }
            for label in &context.labels {
                let chip = egui::Button::new((
                    label_chip(label),
                    RichText::new(label).size(13.0),
                    icons::atom(Icon::Close, 12.0),
                ))
                .corner_radius(theme::radius(theme::R_PILL))
                .small();
                if ui.add(chip).on_hover_text("Bỏ nhãn").clicked() {
                    ask(ReadIntent::RemoveLabel { label: label.clone() });
                }
            }
        });
    }
    ui.add_space(4.0);

    match view {
        None => {
            ui.spinner();
        }
        Some(Err(e)) => {
            widgets::banner(ui, Tone::Bad, Some(Icon::Alert), |ui| ui.label(e));
        }
        Some(Ok(view)) => {
            if summary.junk || context.in_junk {
                widgets::banner(ui, Tone::Wait, Some(Icon::Junk), |ui| {
                    ui.add(egui::Label::new(format!("Thư này nằm trong Thư rác. {}", junk_reason(view))).wrap());
                    if ui.small_button("Không phải thư rác").clicked() {
                        ask(ReadIntent::NotJunk);
                    }
                });
            }
            security_band(ui, &SecurityBand::of(view), view.decrypted);
            if let Some(option) = &view.unsubscribe {
                widgets::banner(ui, Tone::Info, Some(Icon::Mail), |ui| {
                    let how = match option {
                        UnsubscribeOption::OneClick { .. } => "một chạm",
                        UnsubscribeOption::Mailto { .. } => "qua email",
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("Thư từ danh sách gửi thư ({how})."));
                        if ui.small_button("Huỷ đăng ký").clicked() {
                            ask(ReadIntent::Unsubscribe);
                        }
                    });
                });
            }
            if let Some(inv) = &view.invitation {
                invitation_card(ui, inv, &mut ask);
            }
            if let Some(req) = &view.read_receipt {
                let tone = if req.differs_from_sender { Tone::Wait } else { Tone::Info };
                widgets::banner(ui, tone, Some(Icon::Check), |ui| {
                    ui.label(format!("Người gửi yêu cầu xác nhận đã đọc (gửi tới {}).", req.to.addr));
                    if req.differs_from_sender {
                        ui.label(theme::bold("Địa chỉ này không phải người gửi.", theme::SIZE_BODY));
                    }
                    ui.horizontal(|ui| {
                        if ui.small_button("Gửi xác nhận").clicked() {
                            ask(ReadIntent::ReadReceipt { send: true });
                        }
                        if ui.small_button("Không gửi").clicked() {
                            ask(ReadIntent::ReadReceipt { send: false });
                        }
                    });
                });
            }
            if !context.matched_files.is_empty() {
                widgets::banner(ui, Tone::Info, Some(Icon::Search), |ui| {
                    ui.label(format!("Khớp trong tệp đính kèm: {}", context.matched_files.join(", ")));
                });
            }
            for inv in &context.invoices {
                invoice_card(ui, inv);
            }
            if context.invoices.iter().any(|i| i.summary.is_some())
                && ui
                    .add(egui::Button::new((icons::atom(Icon::Download, 14.0), "Xuất bảng kê hoá đơn (CSV)")).small())
                    .clicked()
            {
                ask(ReadIntent::ExportInvoices);
            }
            reading_remote::bar(ui, summary.id, view, &mut ask);
            ui.add_space(2.0);
            widgets::card(ui, |ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(theme::SIZE_READING));
                ui.spacing_mut().item_spacing.y = 10.0;
                if view.bodies.is_empty() {
                    // Decrypted mail keeps its text out of the UI copy: the engine's blocks only.
                    let images = Images { message: summary.id, view, junk: summary.junk || context.in_junk };
                    for block in &view.blocks {
                        if let Some(href) = draw_block(ui, block, &images) {
                            ask(ReadIntent::OpenLink { href, names: None });
                        }
                    }
                } else {
                    let shown = new_view(ui, summary.id, view, summary.junk || context.in_junk);
                    if let Some(href) = shown.clicked_link {
                        ask(ReadIntent::OpenLink { href: href.to_string(), names: shown.clicked_link_names });
                    }
                }
                if view.blocks.is_empty() && view.bodies.is_empty() {
                    ui.label(RichText::new("(Thư không có nội dung.)").color(p.muted_fg));
                }
                if let Some(files) = files.filter(|f| !f.is_empty()) {
                    ui.add_space(6.0);
                    // Cards in rows of as many as fit (frames do not wrap on their own).
                    let gap = 10.0;
                    let avail = ui.available_width();
                    let per_row = ((avail + gap) / (240.0 + gap)).floor().clamp(1.0, 3.0);
                    let width = ((avail - gap * (per_row - 1.0)) / per_row).min(360.0);
                    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "per_row is 1 to 3")]
                    for row in files.chunks(per_row as usize) {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = gap;
                            for file in row {
                                file_card(ui, file, width, &mut ask);
                            }
                        });
                        ui.add_space(gap - ui.spacing().item_spacing.y);
                    }
                } else if !view.attachments.is_empty() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        icons::show(ui, Icon::Paperclip, 16.0, p.muted_fg);
                        for name in &view.attachments {
                            match dangerous_extension(name.as_str()) {
                                Some(ext) => {
                                    ui.label(RichText::new(name.as_str()).color(p.bad_fg).strikethrough())
                                        .on_hover_text(format!("Tệp .{ext} bị chặn: không mở trực tiếp từ email."));
                                }
                                None => {
                                    ui.label(RichText::new(name.as_str()).underline());
                                }
                            }
                        }
                    });
                }
            });
        }
    }
    intent
}

/// The message's bodies through the native reader ported from MailCraft: layout tables without
/// grids, centred columns, the sender's colours and backgrounds, pictures sized to the pane.
/// Pictures from the web stay placeholders unless the remote-image decision allows them. In Junk
/// every picture does, the message's own too. Links come back to be checked, never opened here.
/// A data table wider than the pane scrolls sideways.
fn new_view(ui: &mut Ui, message: MessageId, view: &MessageView, junk: bool) -> crate::look::view::Shown {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    message.hash(&mut hasher);
    let bodies: Vec<crate::look::view::Body> = view
        .bodies
        .iter()
        .map(|b| {
            if b.html {
                crate::look::view::Body { hide_pictures: junk, ..crate::look::view::Body::html(b.text.clone(), None) }
            } else {
                crate::look::view::Body::plain(b.text.clone())
            }
        })
        .collect();
    let parts = if junk { std::sync::Arc::default() } else { reading_images::parts(ui.ctx(), message, &view.inline_images) };
    let remote = !junk && reading_remote::loads_now(ui.ctx(), message, view);
    // Dragging stays with the pane, so that a touch screen still scrolls the message up and down.
    let sideways = egui::scroll_area::ScrollSource { drag: egui::scroll_area::DragScroll::Never, ..Default::default() };
    let shown = egui::ScrollArea::horizontal()
        .id_salt(("reading-body", message))
        .auto_shrink([false, true])
        .scroll_source(sideways)
        .show(ui, |ui| crate::look::view::show(ui, hasher.finish(), &bodies, &parts, remote))
        .inner;
    if remote {
        reading_images::fetch_wanted(ui.ctx());
    }
    shown
}

/// Compact reply strip under the selected message when no inline reply editor is open yet.
/// Clicking "Trả lời" or "Trả lời tất cả" opens the real engine-backed inline reply under this
/// message (so Reply-To and Reply All recipients are always authoritative, never guessed).
pub fn reply_strip(ui: &mut Ui, message: MessageId) -> Option<(MessageId, ReadIntent)> {
    let mut intent = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        for (icon, label, action) in [
            (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
            (Icon::ReplyAll, "Trả lời tất cả", ReadIntent::Reply { all: true }),
            (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
        ] {
            if widgets::button(ui, widgets::Kind::Secondary, Some(icon), label, 32.0).clicked() {
                intent = Some((message, action));
            }
        }
    });
    intent
}

/// The 10×10 colour chip of a label, as an atom.
fn label_chip(label: &str) -> egui::Atom<'static> {
    let color = widgets::color_for(label);
    egui::Atom::paint(egui::Vec2::splat(10.0), move |ui, args| {
        ui.painter().rect_filled(
            egui::Rect::from_center_size(args.rect.center(), egui::Vec2::splat(10.0)),
            theme::radius(3.0),
            color,
        );
    })
}

/// The meeting card: what, when (Vietnam time), where, who organises, how far it is trusted,
/// and the answers. Nothing is on the calendar until one of the buttons is pressed.
fn invitation_card(ui: &mut Ui, inv: &InvitationView, ask: &mut impl FnMut(ReadIntent)) {
    let cancelled = inv.method == ItipMethod::Cancel;
    let tone = if cancelled { Tone::Wait } else { Tone::Info };
    widgets::banner(ui, tone, Some(Icon::Calendar), |ui| {
        ui.label(theme::bold(if cancelled { "Cuộc họp đã bị huỷ" } else { "Lời mời họp" }, theme::SIZE_SMALL));
        let summary =
            if inv.event.summary.is_empty() { "(không có tiêu đề)" } else { inv.event.summary.as_str() };
        ui.label(theme::bold(summary, 16.0));
        ui.label(format!("Thời gian: {}", texts::event_span(&inv.event.start, inv.event.end.as_ref())));
        if let Some(location) = &inv.event.location {
            ui.label(format!("Địa điểm: {location}"));
        }
        if let Some(organizer) = &inv.event.organizer {
            ui.label(format!("Người tổ chức: {}", show_address(organizer)));
        }
        if inv.event.rrule.is_some() {
            ui.label(RichText::new("Cuộc họp định kỳ.").small());
        }
        if inv.approval == InvitationApproval::PendingApproval {
            ui.label(
                theme::bold(
                    "Lời mời từ người lạ, chưa thêm vào lịch. Chỉ trả lời nếu bạn tin người gửi.",
                    theme::SIZE_BODY,
                )
                .color(Palette::get(ui).bad_fg),
            );
        }
        if let Some(answer) = inv.answered {
            ui.label(theme::bold(format!("Bạn đã trả lời: {}.", rsvp_word(answer)), theme::SIZE_BODY));
        }
        ui.horizontal_wrapped(|ui| {
            if cancelled {
                if ui.button("Xóa khỏi lịch").clicked() {
                    ask(ReadIntent::RemoveCancelled);
                }
            } else if inv.can_respond {
                for (response, icon, label) in [
                    (RsvpResponse::Accepted, Icon::Check, "Chấp nhận"),
                    (RsvpResponse::Tentative, Icon::Clock, "Dự định"),
                    (RsvpResponse::Declined, Icon::Close, "Từ chối"),
                ] {
                    if ui.button((icons::atom(icon, 14.0), label)).clicked() {
                        ask(ReadIntent::Rsvp { response });
                    }
                }
            }
            if ui.button((icons::atom(Icon::ExternalLink, 14.0), "Mở trong VietCalendar")).clicked() {
                ask(ReadIntent::OpenVietCalendar);
            }
        });
    });
}

fn rsvp_word(r: RsvpResponse) -> &'static str {
    match r {
        RsvpResponse::Accepted => "chấp nhận",
        RsvpResponse::Tentative => "dự định tham dự",
        RsvpResponse::Declined => "từ chối",
    }
}

/// An e-invoice read from an XML attachment: the invoice facts, then one trust pill per
/// `<DSCKS>` signature (seller `<NBan>`, tax authority `<CQT>`) with the signer and the chain
/// check in words. Without certificate checks only the signature's shape is reported.
fn invoice_card(ui: &mut Ui, inv: &vietmail_engine::EInvoiceView) {
    let Some(s) = &inv.summary else {
        widgets::banner(ui, Tone::Wait, Some(Icon::File), |ui| {
            ui.label(format!(
                "{}: không đọc được như hoá đơn điện tử (tệp hỏng hoặc có khai báo DTD bị chặn).",
                inv.name
            ));
        });
        return;
    };
    let rows = invoice_trust(inv);
    let tone = invoice_tone(s.signatures.well_formed, &rows);
    widgets::banner(ui, tone, Some(Icon::File), |ui| {
        ui.label(theme::bold(
            format!("Hoá đơn {} số {} — ngày {}", s.series, s.number, texts::invoice_date(&s.issued_on)),
            theme::SIZE_BODY,
        ));
        let party = |p: &vietmail_core_types::EInvoiceParty| match &p.tax_code {
            Some(mst) => format!("{} (MST {mst})", p.name),
            None => p.name.clone(),
        };
        ui.label(format!("Bán: {}", party(&s.seller)));
        ui.label(format!("Mua: {}", party(&s.buyer)));
        ui.label(
            format!("Tổng thanh toán: {} {}", texts::amount(&s.total), s.currency.as_deref().unwrap_or("")).trim_end(),
        );
        if let Some(words) = s.total_in_words.as_deref().filter(|w| !w.trim().is_empty()) {
            ui.label(RichText::new(format!("Bằng chữ: {words}")).italics());
        }
        if let Some(code) = &s.tax_authority_code {
            ui.label(RichText::new(format!("Mã CQT: {code}")).small());
        }
        ui.add_space(4.0);
        if !s.signatures.well_formed && (s.signatures.seller_signed || s.signatures.tax_authority_signed) {
            ui.label("Khối chữ ký số không đúng cấu trúc XMLDSig.");
        }
        // The pills keep their own tone colours inside the banner (contrast checked in theme).
        for row in &rows {
            ui.horizontal_wrapped(|ui| {
                let icon = match row.tone {
                    Tone::Ok => Icon::ShieldCheck,
                    _ => Icon::ShieldAlert,
                };
                widgets::pill(ui, Some(icon), &row.pill, row.tone).on_hover_text(&row.detail);
            });
            ui.label(RichText::new(&row.detail).size(theme::SIZE_SMALL));
        }
    });
}

/// One signature's trust line on an invoice card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustRow {
    pub tone: Tone,
    pub pill: String,
    pub detail: String,
}

/// The trust lines of a readable invoice: from the certificate checks when the engine made
/// them, else from the signature's shape alone (never claiming a verified chain).
pub(crate) fn invoice_trust(inv: &vietmail_engine::EInvoiceView) -> Vec<TrustRow> {
    use texts::InvoiceSigner;
    let row = |(tone, pill, detail): (Tone, String, String)| TrustRow { tone, pill, detail };
    if let Some(checks) = &inv.certificate_checks {
        return [(InvoiceSigner::Seller, &checks.seller), (InvoiceSigner::TaxAuthority, &checks.tax_authority)]
            .into_iter()
            .filter_map(|(role, check)| texts::invoice_certificate(role, check))
            .map(row)
            .collect();
    }
    let Some(s) = &inv.summary else { return Vec::new() };
    let sig = &s.signatures;
    let label = InvoiceSigner::Seller.label();
    let shape = match (sig.seller_signed, sig.well_formed) {
        (true, true) => (
            Tone::Wait,
            format!("{label}: chưa xác minh"),
            "Có chữ ký số của người bán (đúng cấu trúc, chưa xác minh chứng thư).".to_owned(),
        ),
        (true, false) => {
            (Tone::Bad, format!("{label}: không hợp lệ"), "Khối chữ ký số không đúng cấu trúc.".to_owned())
        }
        (false, _) => (Tone::Wait, format!("{label}: không có"), "Không có chữ ký số của người bán.".to_owned()),
    };
    vec![row(shape)]
}

/// The card's tone: neutral (`vs-info`) so the green / amber pills inside stand out, and
/// `vs-bad` when a signature block is broken or a certificate is expired, revoked or malformed.
pub(crate) fn invoice_tone(well_formed: bool, rows: &[TrustRow]) -> Tone {
    if !well_formed || rows.iter().any(|r| r.tone == Tone::Bad) { Tone::Bad } else { Tone::Info }
}

/// The badge colour and short type of a file (its VietSoft Suite app's colour when it has one).
#[must_use]
pub fn file_badge(name: &str, app: Option<SuiteApp>) -> (Color32, String) {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_uppercase()).unwrap_or_default();
    let color = match app {
        Some(SuiteApp::VietWord) => Color32::from_rgb(0x23, 0x54, 0xCE),
        Some(SuiteApp::VietCell) => Color32::from_rgb(0x08, 0x77, 0x4D),
        Some(SuiteApp::VietSlide) => Color32::from_rgb(0x99, 0x66, 0x00),
        Some(SuiteApp::VietPdf) => Color32::from_rgb(0xAC, 0x25, 0x48),
        None => Color32::from_rgb(0x62, 0x62, 0x67),
    };
    let short: String = ext.chars().take(4).collect();
    (color, if short.is_empty() { "TỆP".to_owned() } else { short })
}

/// One attached file as a card: type badge, name and size, and what can be done with it (open in
/// its VietSoft Suite app, save); a blocked file is marked in the danger colours.
fn file_card(ui: &mut Ui, file: &AttachmentView, width: f32, ask: &mut impl FnMut(ReadIntent)) {
    let p = Palette::get(ui);
    let blocked = file.blocked.as_ref();
    let (fill, stroke) = if blocked.is_some() { (p.bad_bg, p.danger) } else { (p.card, p.border) };
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.0, stroke))
        .corner_radius(theme::radius(theme::R))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            // A fixed width so a row of cards wraps instead of running past the pane.
            ui.set_width(width - 28.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if widgets::icon_button(ui, Icon::Download, "Lưu… (kèm Mark-of-the-Web)", 30.0).clicked() {
                    ask(ReadIntent::SaveFile { index: file.index });
                }
                if let Some(app) = file.suite_app
                    && blocked.is_none()
                    && widgets::icon_button(ui, Icon::ExternalLink, &format!("Mở bằng {}", app.name()), 30.0).clicked()
                {
                    ask(ReadIntent::OpenFile { index: file.index });
                }
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 12.0;
                    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(32.0), egui::Sense::hover());
                    let (color, short) = if blocked.is_some() {
                        (p.danger, "!".to_owned())
                    } else {
                        file_badge(file.name.as_str(), file.suite_app)
                    };
                    ui.painter().rect_filled(rect, theme::radius(theme::R_SM), color);
                    let g = ui.painter().layout_no_wrap(
                        short,
                        egui::FontId::new(if blocked.is_some() { 15.0 } else { 9.5 }, theme::bold_family()),
                        Color32::WHITE,
                    );
                    ui.painter().galley(rect.center() - g.size() / 2.0, g, Color32::WHITE);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        let name_color = if blocked.is_some() { p.bad_fg } else { p.heading };
                        ui.add(
                            egui::Label::new(theme::bold(file.name.as_str(), theme::SIZE_BODY).color(name_color))
                                .truncate(),
                        )
                        .on_hover_text(file.name.as_str());
                        let size = format!("{} KB", file.size.div_ceil(1024));
                        match (blocked, file.suite_app) {
                            (Some(reason), _) => {
                                ui.label(
                                    RichText::new(format!("{size} · Bị chặn: {}", texts::block_reason(reason)))
                                        .size(theme::SIZE_SMALL)
                                        .color(p.bad_fg),
                                );
                            }
                            (None, Some(app)) => {
                                ui.label(
                                    RichText::new(format!("{size} · Mở bằng {}", app.name()))
                                        .size(theme::SIZE_SMALL)
                                        .color(p.muted_fg),
                                );
                            }
                            (None, None) => {
                                ui.label(
                                    RichText::new(format!("{size} · Lưu tệp"))
                                        .size(theme::SIZE_SMALL)
                                        .color(p.muted_fg),
                                );
                            }
                        }
                    });
                });
            });
        });
}

/// How alarming the security band is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum BandLevel {
    /// Signed and verified, or decrypted: reassuring.
    Trusted,
    /// Something could not be checked or does not fully add up.
    Caution,
    /// Phishing signs, failed sender authentication, altered signed content.
    Danger,
}

/// The security band above a message: one level and the reasons, worst first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityBand {
    pub level: BandLevel,
    pub lines: Vec<(BandLevel, String)>,
}

impl SecurityBand {
    /// The band for a message; empty `lines` means there is nothing to say. Mail from outside
    /// the organisation is normal: it gets the pill only, never a band of its own.
    #[must_use]
    pub fn of(view: &MessageView) -> Self {
        let mut lines: Vec<(BandLevel, String)> = Vec::new();
        lines.extend(
            view.warnings
                .iter()
                .filter(|w| !matches!(w, PhishingWarning::ExternalSender { .. }))
                .map(|w| (BandLevel::Danger, texts::phishing(w))),
        );
        lines.extend(view.auth_warnings.iter().map(|w| (BandLevel::Danger, texts::auth(w))));
        lines.extend(view.attachments.iter().filter_map(|name| {
            dangerous_extension(name.as_str())
                .map(|_| (BandLevel::Danger, format!("Tệp đính kèm nguy hiểm đã bị chặn: {}", name.as_str())))
        }));
        lines.extend(view.problems.iter().map(|p| (BandLevel::Caution, texts::error(p))));
        for s in &view.signatures {
            let (level, text) = texts::signature(s.protocol, &s.report, s.signer.as_deref());
            lines.push((level, text));
        }
        if view.decrypted {
            lines.push((
                BandLevel::Trusted,
                "Thư mã hóa: đã chặn nội dung từ Internet.".into(),
            ));
        }
        lines.sort_by_key(|l| std::cmp::Reverse(l.0));
        let level = lines.first().map_or(BandLevel::Trusted, |l| l.0);
        Self { level, lines }
    }
}

/// The band's tone: danger, caution or reassurance.
fn level_tone(level: BandLevel) -> Tone {
    match level {
        BandLevel::Danger => Tone::Bad,
        BandLevel::Caution => Tone::Wait,
        BandLevel::Trusted => Tone::Ok,
    }
}

/// Why a link deserves a question before it opens: where it really goes (its host, or the whole
/// address when it is not a web link), and the domain its text showed when that differs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkRisk {
    pub shown: Option<String>,
    pub actual: String,
}

/// The host of a web address, lower case, without user info or port, and whether user info
/// (`https://paypal.com@evil.example/`, a classic disguise) was there.
fn link_host(href: &str) -> Option<(String, bool)> {
    let rest = href.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let (userinfo, host) = match authority.rsplit_once('@') {
        Some((_, host)) => (true, host),
        None => (false, authority),
    };
    let host = if host.starts_with('[') {
        host.split(']').next().map(|h| format!("{h}]")).unwrap_or_default()
    } else {
        host.split(':').next().unwrap_or_default().to_owned()
    };
    Some((host.trim_end_matches('.').to_ascii_lowercase(), userinfo))
}

/// Whether `host` is `domain` or one of its subdomains.
fn host_in(host: &str, domain: &str) -> bool {
    let domain = domain.trim_end_matches('.').to_ascii_lowercase();
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Ordinary links open straight away, like Gmail; a link is asked about only when something is
/// off: the message is in Thư rác or carries a disguise (look-alike domain, name and address
/// that differ), the link's text named another domain, the address is not `http(s)`/`mailto`,
/// or its host is an IP address, a punycode (`xn--`) name or hides behind user info.
/// `names`: the other domain the link's text names, as the pane shows it; the engine's own
/// warnings are looked at as well.
#[must_use]
pub fn link_risk(href: &str, names: Option<String>, view: Option<&MessageView>, in_junk: bool) -> Option<LinkRisk> {
    let href = href.trim();
    let lower = href.to_ascii_lowercase();
    let whole = || LinkRisk { shown: None, actual: href.chars().take(120).collect() };
    if lower.starts_with("mailto:") {
        return None;
    }
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Some(whole());
    }
    let Some((host, userinfo)) = link_host(href) else { return Some(whole()) };
    let risk = |shown: Option<String>| Some(LinkRisk { shown, actual: host.clone() });
    if names.is_some() {
        return risk(names);
    }
    let warnings = view.map_or(&[][..], |v| v.warnings.as_slice());
    for w in warnings {
        if let PhishingWarning::LinkDomainMismatch { shown_domain, actual_domain } = w
            && host_in(&host, actual_domain)
        {
            return risk(Some(shown_domain.clone()));
        }
    }
    let disguised = warnings.iter().any(|w| {
        matches!(
            w,
            PhishingWarning::HomographDomain { .. }
                | PhishingWarning::DisplayNameAddressMismatch { .. }
                | PhishingWarning::KnownNameOtherAddress { .. }
        )
    });
    let odd_host = host.is_empty()
        || host.starts_with('[')
        || host.parse::<std::net::Ipv4Addr>().is_ok()
        || host.split('.').any(|label| label.starts_with("xn--"));
    (in_junk || disguised || userinfo || odd_host).then(|| LinkRisk { shown: None, actual: host.clone() })
}

/// Why a message is in Thư rác, in one sentence: its first phishing or sender check finding,
/// else the spam filter's own verdict.
#[must_use]
pub fn junk_reason(view: &MessageView) -> String {
    view.warnings
        .iter()
        .find(|w| !matches!(w, PhishingWarning::ExternalSender { .. }))
        .map(texts::phishing)
        .or_else(|| view.auth_warnings.first().map(texts::auth))
        .unwrap_or_else(|| "Bộ lọc thư rác đã đánh dấu thư này.".to_owned())
}

/// Draws the band when there is a risk to point out, or a note about decrypted mail; a valid
/// signature alone is already said by the pill.
fn security_band(ui: &mut Ui, band: &SecurityBand, decrypted: bool) {
    if band.lines.is_empty() || (band.level == BandLevel::Trusted && !decrypted) {
        return;
    }
    let (title, icon) = match band.level {
        BandLevel::Danger => ("Cảnh báo bảo mật", Icon::ShieldAlert),
        BandLevel::Caution => ("Lưu ý", Icon::Alert),
        BandLevel::Trusted => ("Bảo mật", Icon::ShieldCheck),
    };
    widgets::banner(ui, level_tone(band.level), Some(icon), |ui| {
        ui.label(theme::bold(title, theme::SIZE_BODY));
        for (level, text) in &band.lines {
            // A lighter finding under a worse one keeps its own colour.
            let color = Palette::get(ui).tone(level_tone(*level)).1;
            let text = RichText::new(format!("• {text}"));
            let text = if *level == band.level { text } else { text.color(color) };
            ui.add(egui::Label::new(text).wrap());
        }
    });
}

/// Draws a block; returns a link the user clicked.
fn draw_block(ui: &mut Ui, block: &DisplayBlock, images: &Images<'_>) -> Option<String> {
    let mut clicked = None;
    match block {
        DisplayBlock::Paragraph { inlines } => clicked = inline_row(ui, inlines, None),
        DisplayBlock::Heading { level, inlines } => {
            let size = match level {
                1 => 22.0,
                2 => 19.0,
                _ => 16.0,
            };
            clicked = inline_row(ui, inlines, Some(size));
        }
        DisplayBlock::List { ordered, items } => {
            for (i, item) in items.iter().enumerate() {
                ui.horizontal_top(|ui| {
                    ui.label(if *ordered { format!("{}.", i + 1) } else { "•".into() });
                    ui.vertical(|ui| {
                        for b in &item.blocks {
                            clicked = clicked.take().or_else(|| draw_block(ui, b, images));
                        }
                    });
                });
            }
        }
        DisplayBlock::Quote { blocks } => {
            // A quote: a 3px bar in `border` at the left, text in `muted_fg`.
            let p = Palette::get(ui);
            let inner =
                egui::Frame::new().inner_margin(egui::Margin { left: 14, ..Default::default() }).show(ui, |ui| {
                    ui.visuals_mut().override_text_color = Some(p.muted_fg);
                    for b in blocks {
                        clicked = clicked.take().or_else(|| draw_block(ui, b, images));
                    }
                });
            let r = inner.response.rect;
            ui.painter().rect_filled(
                egui::Rect::from_min_size(r.min, egui::vec2(3.0, r.height())),
                theme::radius(1.5),
                p.border,
            );
        }
        DisplayBlock::Preformatted { text } => {
            ui.label(RichText::new(text).monospace());
        }
        DisplayBlock::Table { rows } => clicked = table(ui, rows, images),
        DisplayBlock::Image(img) => {
            if images.draw(ui, img) {
                return None;
            }
            let alt = img.alt.clone().unwrap_or_else(|| "ảnh".into());
            let text = if img.state == ImageState::Rejected { format!("{alt} — ảnh bị từ chối") } else { alt };
            let muted = Palette::get(ui).muted_fg;
            ui.horizontal(|ui| {
                icons::show(ui, Icon::Image, 16.0, muted);
                ui.label(RichText::new(text).color(muted).italics());
            });
        }
        DisplayBlock::Rule => {
            ui.separator();
        }
        DisplayBlock::PartBoundary { decrypted, .. } => {
            ui.separator();
            if *decrypted {
                let muted = Palette::get(ui).muted_fg;
                ui.horizontal(|ui| {
                    icons::show(ui, Icon::Unlock, 14.0, muted);
                    ui.label(RichText::new("Phần được giải mã").color(muted));
                });
            }
        }
        _ => {}
    }
    clicked
}

/// Inner padding of a table cell.
const CELL_PAD: f32 = 6.0;
/// Rough width of a character of body text, to size columns from their content.
const CHAR_WIDTH: f32 = 8.0;

/// The longest line of a cell, in characters.
fn cell_chars(blocks: &[DisplayBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            DisplayBlock::Paragraph { inlines } | DisplayBlock::Heading { inlines, .. } => {
                let mut longest = 0;
                let mut line = 0;
                for inline in inlines {
                    match inline {
                        Inline::Text { text, .. } | Inline::Link { text, .. } => line += text.chars().count(),
                        _ => {
                            longest = longest.max(line);
                            line = 0;
                        }
                    }
                }
                longest.max(line)
            }
            DisplayBlock::Preformatted { text } => text.lines().map(|l| l.chars().count()).max().unwrap_or(0),
            DisplayBlock::Quote { blocks } => cell_chars(blocks),
            DisplayBlock::List { items, .. } => items.iter().map(|i| cell_chars(&i.blocks) + 2).max().unwrap_or(0),
            DisplayBlock::Table { rows } => {
                rows.iter().map(|r| r.iter().map(|c| cell_chars(c)).sum::<usize>()).max().unwrap_or(0)
            }
            _ => 8,
        })
        .max()
        .unwrap_or(0)
}

/// Column widths: each column wants its longest cell (bounded, so one long cell does not
/// starve the others); together they take at most `available`, shared in proportion.
#[must_use]
pub(crate) fn column_widths(wanted_chars: &[usize], available: f32) -> Vec<f32> {
    let wants: Vec<f32> = wanted_chars
        .iter()
        .map(|&c| f32::from(u16::try_from(c.clamp(4, 60)).unwrap_or(60)) * CHAR_WIDTH + 2.0 * CELL_PAD)
        .collect();
    let natural: f32 = wants.iter().sum();
    if natural <= 0.0 {
        return Vec::new();
    }
    // A little more than the content needs, within the pane.
    let total = (natural * 1.25).min(available.max(120.0));
    let min =
        (4.0 * CHAR_WIDTH + 2.0 * CELL_PAD).min(total / f32::from(u16::try_from(wants.len()).unwrap_or(u16::MAX)));
    wants.iter().map(|w| (w / natural * total).max(min)).collect()
}

/// A table across the reading pane: columns sized from their content, padded cells, a light
/// grid and alternate row shading; returns a clicked link.
fn table(ui: &mut Ui, rows: &[Vec<Vec<DisplayBlock>>], images: &Images<'_>) -> Option<String> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return None;
    }
    let wanted: Vec<usize> = (0..columns)
        .map(|c| rows.iter().filter_map(|r| r.get(c)).map(|cell| cell_chars(cell)).max().unwrap_or(0))
        .collect();
    let widths = column_widths(&wanted, ui.available_width() - 2.0);
    let stroke = egui::Stroke::new(1.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
    let stripe = ui.visuals().faint_bg_color;
    let mut clicked = None;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = egui::vec2(0.0, 0.0);
        for (r, row) in rows.iter().enumerate() {
            let background = ui.painter().add(egui::Shape::Noop);
            let left = ui.cursor().min.x;
            let row_rect = ui
                .horizontal_top(|ui| {
                    for (c, width) in widths.iter().enumerate() {
                        let layout = egui::Layout::top_down(egui::Align::Min);
                        ui.allocate_ui_with_layout(egui::vec2(*width, 0.0), layout, |ui| {
                            egui::Frame::new().inner_margin(CELL_PAD).show(ui, |ui| {
                                ui.set_width(width - 2.0 * CELL_PAD);
                                for b in row.get(c).into_iter().flatten() {
                                    clicked = clicked.take().or_else(|| draw_block(ui, b, images));
                                }
                            });
                        });
                    }
                })
                .response
                .rect;
            if r % 2 == 0 {
                ui.painter().set(background, egui::Shape::rect_filled(row_rect, 0.0, stripe));
            }
            let mut x = left;
            for width in &widths {
                let cell =
                    egui::Rect::from_min_size(egui::pos2(x, row_rect.top()), egui::vec2(*width, row_rect.height()));
                ui.painter().rect_stroke(cell, 0.0, stroke, egui::StrokeKind::Inside);
                x += width;
            }
        }
    });
    ui.add_space(4.0);
    clicked
}

/// A paragraph's inlines, wrapped; returns a clicked link.
fn inline_row(ui: &mut Ui, inlines: &[Inline], size: Option<f32>) -> Option<String> {
    let mut clicked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        for inline in inlines {
            match inline {
                Inline::Text { text, style } => {
                    let mut t = RichText::new(text);
                    if let Some(size) = size {
                        t = t.size(size).strong();
                    }
                    if style.bold {
                        t = t.strong();
                    }
                    if style.italic {
                        t = t.italics();
                    }
                    if style.underline {
                        t = t.underline();
                    }
                    if style.monospace {
                        t = t.monospace();
                    }
                    ui.label(t);
                }
                Inline::Link { text, href } => {
                    if ui.link(text).on_hover_text(format!("Mở: {href}")).clicked() {
                        clicked = Some(href.clone());
                    }
                }
                Inline::LineBreak => ui.end_row(),
                _ => {}
            }
        }
    });
    clicked
}

#[cfg(test)]
mod tests {
    #![allow(clippy::indexing_slicing)]

    #[test]
    fn snooze_times_are_counted_in_vietnam_time() {
        let at = |t: &str| crate::texts::parse_local_time(t).unwrap();
        // Wednesday 09/12/2026 23:30 ICT (already Wednesday 16:30 UTC).
        let now = at("09/12/2026 23:30");
        assert_eq!(super::SnoozeChoice::LaterToday.wake_at(now), at("10/12/2026 02:30"));
        assert_eq!(super::SnoozeChoice::Tomorrow.wake_at(now), at("10/12/2026 08:00"));
        assert_eq!(super::SnoozeChoice::NextWeek.wake_at(now), at("14/12/2026 08:00"));
        // On a Monday, next week is seven days on.
        assert_eq!(super::SnoozeChoice::NextWeek.wake_at(at("14/12/2026 07:00")), at("21/12/2026 08:00"));
        // 00:30 ICT is still the previous day in UTC.
        assert_eq!(super::SnoozeChoice::Tomorrow.wake_at(at("10/12/2026 00:30")), at("11/12/2026 08:00"));
    }

    #[test]
    fn snooze_offers_this_afternoon_the_weekend_and_a_picked_time() {
        use super::SnoozeChoice::{At, Custom, LaterToday, NextWeek, ThisAfternoon, Tomorrow, Weekend};
        let at = |t: &str| crate::texts::parse_local_time(t).unwrap();
        // Thursday 17/12/2026 10:00: everything is on offer.
        let thu = at("17/12/2026 10:00");
        assert_eq!(super::SnoozeChoice::offered(thu), [LaterToday, ThisAfternoon, Tomorrow, Weekend, NextWeek, Custom]);
        assert_eq!(ThisAfternoon.wake_at(thu), at("17/12/2026 13:00"));
        assert_eq!(Weekend.wake_at(thu), at("19/12/2026 08:00"));
        assert_eq!(Weekend.menu_text(thu), "Cuối tuần · 19/12/2026 08:00");
        // Monday: the weekend is five days on.
        assert_eq!(Weekend.wake_at(at("14/12/2026 23:30")), at("19/12/2026 08:00"));
        // Friday afternoon: no "Chiều nay", and Saturday morning is already "Sáng mai".
        let fri = at("18/12/2026 14:00");
        assert_eq!(super::SnoozeChoice::offered(fri), [LaterToday, Tomorrow, NextWeek, Custom]);
        // Sunday evening: next Monday is tomorrow, offered once.
        assert_eq!(super::SnoozeChoice::offered(at("20/12/2026 20:00")), [LaterToday, Tomorrow, Custom]);
        // 00:30 ICT Friday (still Thursday in UTC): this afternoon is Friday's.
        assert_eq!(ThisAfternoon.wake_at(at("18/12/2026 00:30")), at("18/12/2026 13:00"));
        // A picked time is kept as is; the calendar starts tomorrow 8:00.
        let picked = at("24/12/2026 17:45");
        assert_eq!(At(picked).wake_at(thu), picked);
        assert_eq!(Custom.wake_at(thu), at("18/12/2026 08:00"));
    }

    use vietmail_core_types::{SignatureCoverage, SignatureReport, SignatureStatus};
    use vietmail_engine::{SecureProtocol, SignatureView};

    use super::*;

    /// One frame of the reading pane, `width` points wide, with `view`'s bodies in it under 40
    /// points of other things; what was shown, and the words painted inside the pane.
    fn pane_frame(
        ctx: &egui::Context,
        width: f32,
        message: MessageId,
        view: &MessageView,
        junk: bool,
        events: Vec<egui::Event>,
    ) -> (crate::look::view::Shown, Vec<(String, egui::Rect)>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 400.0))),
            max_texture_side: Some(8192),
            events,
            ..Default::default()
        };
        let mut shown = None;
        let mut out = ctx.run_ui(input, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                ui.add_space(40.0);
                shown = Some(new_view(ui, message, view, junk));
            });
        });
        out.textures_delta.clear();
        let words = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect(), s.clip_rect)),
                _ => None,
            })
            .filter(|(_, at, clip)| clip.contains_rect(*at))
            .map(|(text, at, _)| (text, at))
            .collect();
        (shown.unwrap(), words)
    }

    fn html_view(html: &str) -> MessageView {
        let mut view = view();
        view.bodies.push(vietmail_engine::BodyPart { html: true, text: html.into() });
        view
    }

    #[test]
    fn junk_shows_none_of_the_messages_own_pictures() {
        use base64::Engine as _;
        let png = crate::look::test_pictures::png(60, 40);
        let data = base64::engine::general_purpose::STANDARD.encode(&png);
        let mut view = html_view(&format!(
            "<p>Đăng nhập</p><img src='data:image/png;base64,{data}' width='60' height='40'>\
             <img src='cid:logo' width='60' height='40'>\
             <table><tr><td style=\"background-image:url('data:image/png;base64,{data}')\"><p>Trên ảnh nền</p></td></tr></table>\
             <table><tr><td background='cid:logo'><p>Trên ảnh nền</p></td></tr></table>"
        ));
        view.inline_images.insert("logo".into(), png.into());
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let id = MessageId::new();
        let own = pane_frame(&ctx, 600.0, id, &view, false, Vec::new()).0.stats;
        assert_eq!((own.pictures, own.behind, own.placeholders), (2, 2, 0));
        // Moved to Thư rác while it is open.
        let junk = pane_frame(&ctx, 600.0, id, &view, true, Vec::new()).0.stats;
        assert_eq!((junk.pictures, junk.behind, junk.placeholders), (0, 0, 2));
        let back = pane_frame(&ctx, 600.0, id, &view, false, Vec::new()).0.stats;
        assert_eq!((back.pictures, back.behind), (2, 2), "Không phải thư rác");
    }

    #[test]
    fn a_wide_table_scrolls_sideways_and_the_pane_still_scrolls_down() {
        let row = |cell: &str| format!("<tr>{}</tr>", (1..=12).map(|n| format!("<td>{cell}{n}</td>")).collect::<String>());
        let rows: String = (0..60).map(|_| row("Khoảnmục")).collect();
        let view = html_view(&format!("<table border='1'>{}{rows}</table>", row("Cột")));
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let id = MessageId::new();
        let find = |words: &[(String, egui::Rect)], text: &str| words.iter().find(|(t, _)| t == text).map(|(_, r)| *r);
        let mut words = Vec::new();
        for _ in 0..4 {
            words = pane_frame(&ctx, 420.0, id, &view, false, Vec::new()).1;
        }
        assert!(find(&words, "Cột1").is_some() && find(&words, "Cột12").is_none());

        let wheel = |delta: egui::Vec2| {
            let events = vec![
                egui::Event::PointerMoved(egui::pos2(200.0, 200.0)),
                egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta,
                    phase: egui::TouchPhase::Move,
                    source: egui::MouseWheelSource::Unknown,
                    modifiers: egui::Modifiers::NONE,
                },
            ];
            let mut words = pane_frame(&ctx, 420.0, id, &view, false, events).1;
            for _ in 0..60 {
                words = pane_frame(&ctx, 420.0, id, &view, false, Vec::new()).1;
            }
            words
        };
        let right = wheel(egui::vec2(-5000.0, 0.0));
        assert!(find(&right, "Cột12").is_some() && find(&right, "Cột1").is_none(), "{right:?}");
        let down = wheel(egui::vec2(0.0, -200.0));
        assert!(find(&down, "Cột12").is_none() && find(&down, "Khoảnmục12").is_some(), "{down:?}");
    }

    #[test]
    fn embedded_image_replaces_alt_text_and_cached_pixels_stay_hidden_in_junk() {
        use base64::Engine as _;
        use vietmail_core_types::{ImageBlock, ImageSource};
        let mut view = view();
        let bytes = base64::engine::general_purpose::STANDARD.decode("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==").unwrap();
        view.inline_images.insert("logo".into(), bytes.into());
        let img = ImageBlock {
            source: ImageSource::InlineCid { content_id: "logo".into() },
            state: ImageState::Decoded,
            alt: None,
        };
        let mut images = Images { message: MessageId::new(), view: &view, junk: false };
        let ctx = egui::Context::default();
        let draw = |images: &Images<'_>| {
            let mut shown = false;
            let mut output = ctx.run_ui(Default::default(), |ui| shown = images.draw(ui, &img));
            // Headless frames have no renderer to consume the texture uploads.
            output.textures_delta.clear();
            shown
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !draw(&images) {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        images.junk = true;
        assert!(!draw(&images));
    }

    #[test]
    fn attached_pictures_are_copied_once_while_the_message_is_open() {
        let ctx = egui::Context::default();
        let message = MessageId::new();
        let images = std::collections::BTreeMap::from([("logo@a".to_owned(), std::sync::Arc::from(&[1_u8, 2, 3][..]))]);
        let parts = |images: &std::collections::BTreeMap<String, std::sync::Arc<[u8]>>| {
            let mut parts = None;
            ctx.run_ui(egui::RawInput::default(), |ui| parts = Some(reading_images::parts(ui.ctx(), message, images)))
                .textures_delta
                .clear();
            parts.unwrap()
        };
        let first = parts(&images);
        assert!(first.find("cid:logo@a").is_some());
        assert!(std::sync::Arc::ptr_eq(&first, &parts(&images.clone())), "the same ones in the next frame");
        // Other bytes under the same name are other pictures.
        let changed = std::collections::BTreeMap::from([("logo@a".to_owned(), std::sync::Arc::from(&[4_u8, 5, 6][..]))]);
        assert_eq!(parts(&changed).find("cid:logo@a").unwrap().1.data.as_slice(), [4, 5, 6]);
    }

    #[test]
    fn the_menu_of_an_open_message_hides_its_images() {
        use vietmail_core_types::{DisplayBlock, ImageBlock, ImageSource, ImageState};
        let ctx = egui::Context::default();
        crate::theme::install(&ctx, false);
        let summary = MessageSummary {
            id: MessageId::new(),
            subject: "Bản tin".into(),
            from: "Shop <shop@a.example>".into(),
            from_addr: "shop@a.example".into(),
            to: "ban@b.example".into(),
            at: crate::texts::parse_local_time("17/12/2026 10:00").unwrap(),
            pinned: false,
            flagged: false,
            important: false,
            junk: false,
            seen: true,
        };
        let mut view = view();
        view.remote_images.status = vietmail_engine::RemoteImagesStatus::Shown;
        view.blocks.push(DisplayBlock::Image(ImageBlock {
            source: ImageSource::Remote { url: "https://a.example/x.png".into() },
            alt: None,
            state: ImageState::RemoteAllowed,
        }));
        let context = ReadContext::default();
        let bar = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 800.0))),
                events,
                ..Default::default()
            };
            let mut intent = None;
            let mut out = ctx.run_ui(input, |ui| {
                intent = action_bar(ui, &summary, Some(&view), &context);
            });
            out.textures_delta.clear();
            let words: Vec<(String, egui::Rect)> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                    _ => None,
                })
                .collect();
            (intent, words)
        };
        let click = |pos| {
            [true, false].map(|pressed| egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            })
        };
        bar(Vec::new());
        // "Thêm" is the last button of the bar: found by trying along it.
        let words = (0..90).rev().map(|n| egui::pos2(n as f32 * 10.0, 20.0)).find_map(|pos| {
            bar(vec![egui::Event::PointerMoved(pos)]);
            let [down, up] = click(pos);
            bar(vec![down]);
            bar(vec![up]);
            bar(Vec::new());
            let words = bar(Vec::new()).1;
            words.iter().any(|(w, _)| w == "Ẩn ảnh trong thư này").then_some(words)
        });
        let words = words.expect("the menu has the image items");
        let never = words.iter().find(|(w, _)| w == "Không bao giờ hiện ảnh từ người gửi này").expect("and the sender's").1;
        bar(vec![egui::Event::PointerMoved(never.center())]);
        let [down, up] = click(never.center());
        bar(vec![down]);
        let (intent, _) = bar(vec![up]);
        assert!(matches!(intent, Some((id, ReadIntent::SenderImages { allow: false })) if id == summary.id), "{intent:?}");
    }

    fn view() -> MessageView {
        MessageView {
            blocks: Vec::new(),
            bodies: Vec::new(),
            inline_images: Default::default(),
            attachments: Vec::new(),
            signatures: Vec::new(),
            decrypted: false,
            problems: Vec::new(),
            warnings: Vec::new(),
            auth_warnings: Vec::new(),
            unsubscribe: None,
            invitation: None,
            read_receipt: None,
            remote_images: Default::default(),
        }
    }

    fn invoice(
        signatures: vietmail_core_types::EInvoiceSignatures,
        checks: Option<vietmail_engine::EInvoiceCertificateChecks>,
    ) -> vietmail_engine::EInvoiceView {
        let party = |name: &str| vietmail_core_types::EInvoiceParty { name: name.into(), tax_code: None };
        vietmail_engine::EInvoiceView {
            index: 0,
            name: vietmail_core_types::SafeFileName::sanitize("hoadon.xml"),
            summary: Some(vietmail_core_types::EInvoiceSummary {
                form_no: None,
                series: "C26TAA".into(),
                number: "1".into(),
                issued_on: "2026-12-10".into(),
                currency: Some("VND".into()),
                seller: party("Công ty A"),
                buyer: party("Công ty B"),
                total: "1000".into(),
                total_in_words: None,
                tax_authority_code: None,
                signatures,
            }),
            error: None,
            certificate_checks: checks,
        }
    }

    fn check(status: vietmail_engine::EInvoiceCertificateStatus) -> vietmail_engine::EInvoiceCertificateCheck {
        vietmail_engine::EInvoiceCertificateCheck { status, signer: None, revocation_checked: true }
    }

    #[test]
    fn invoice_cards_show_one_trust_pill_per_signature_present() {
        use vietmail_engine::{EInvoiceCertificateChecks, EInvoiceCertificateStatus as S};
        let signed = vietmail_core_types::EInvoiceSignatures {
            seller_signed: true,
            tax_authority_signed: true,
            well_formed: true,
        };
        let both = invoice(
            signed,
            Some(EInvoiceCertificateChecks { seller: check(S::Valid), tax_authority: check(S::Valid) }),
        );
        let rows = invoice_trust(&both);
        assert_eq!(
            rows.iter().map(|r| r.pill.as_str()).collect::<Vec<_>>(),
            ["Chữ ký người bán: hợp lệ", "Chữ ký CQT: hợp lệ"]
        );
        assert_eq!(invoice_tone(true, &rows), Tone::Info);

        let seller_only = invoice(
            signed,
            Some(EInvoiceCertificateChecks { seller: check(S::Untrusted), tax_authority: check(S::Missing) }),
        );
        let rows = invoice_trust(&seller_only);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tone, Tone::Wait);
        assert_eq!(invoice_tone(true, &rows), Tone::Info);

        let expired = invoice(
            signed,
            Some(EInvoiceCertificateChecks { seller: check(S::Expired), tax_authority: check(S::Valid) }),
        );
        assert_eq!(invoice_tone(true, &invoice_trust(&expired)), Tone::Bad);
    }

    #[test]
    fn invoices_without_certificate_checks_never_claim_a_verified_chain() {
        let shape = |seller_signed, well_formed| {
            let sigs =
                vietmail_core_types::EInvoiceSignatures { seller_signed, tax_authority_signed: false, well_formed };
            invoice_trust(&invoice(sigs, None)).remove(0)
        };
        assert_eq!(
            (shape(true, true).tone, shape(true, true).pill.as_str()),
            (Tone::Wait, "Chữ ký người bán: chưa xác minh")
        );
        assert_eq!(shape(true, false).tone, Tone::Bad);
        assert_eq!(shape(false, true).pill, "Chữ ký người bán: không có");
        assert_eq!(invoice_tone(false, &[]), Tone::Bad);
    }

    #[test]
    fn table_columns_share_the_pane_in_proportion_to_their_content() {
        // Two phrases that used to wrap word by word: each column gets room for its text.
        let widths = column_widths(
            &["Yêu cầu mật khẩu".chars().count(), "Tệp nén có mật khẩu, gửi mật khẩu qua kênh khác".chars().count()],
            1200.0,
        );
        assert_eq!(widths.len(), 2);
        assert!(widths[0] >= 16.0 * CHAR_WIDTH, "{widths:?}");
        assert!(widths[1] > widths[0]);
        assert!(widths.iter().sum::<f32>() <= 1200.0 + 0.5);
        // A narrow pane shrinks the columns proportionally but never below a readable minimum.
        let narrow = column_widths(&[60, 60, 60], 300.0);
        assert!(narrow.iter().all(|w| *w >= 99.0), "{narrow:?}");
        assert!(column_widths(&[], 500.0).is_empty());
    }

    #[test]
    fn the_pill_only_claims_what_was_checked() {
        // Nothing found and nothing signed: no pill at all.
        assert_eq!(verification(&view()), None);

        let mut signed = view();
        signed.signatures.push(SignatureView {
            protocol: SecureProtocol::Smime,
            report: SignatureReport::new(SignatureStatus::Verified, true, SignatureCoverage::Whole),
            signer: Some("Trần Thị Bình".into()),
        });
        assert_eq!(verification(&signed).map(|v| v.2), Some("Người gửi đã xác thực"));

        let mut external = signed.clone();
        external.warnings.push(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() });
        assert_eq!(verification(&external), Some((Tone::Wait, Icon::Alert, "Người gửi bên ngoài")));

        let mut failed = view();
        failed.auth_warnings.push(vietmail_core_types::AuthWarning::DmarcFail);
        assert_eq!(verification(&failed), Some((Tone::Bad, Icon::ShieldAlert, "Cảnh báo bảo mật")));
    }

    #[test]
    fn only_suspicious_links_ask_before_opening() {
        let clean = view();
        assert_eq!(link_risk("https://example.com/a?b=1", None, Some(&clean), false), None);
        assert_eq!(link_risk("mailto:an@x.vn", None, Some(&clean), true), None);

        let mut tricked = view();
        tricked.warnings.push(PhishingWarning::LinkDomainMismatch {
            shown_domain: "paypal.com".into(),
            actual_domain: "evil.example".into(),
        });
        assert_eq!(
            link_risk("https://login.evil.example/x", None, Some(&tricked), false),
            Some(LinkRisk { shown: Some("paypal.com".into()), actual: "login.evil.example".into() })
        );
        // Another, ordinary link of the same message opens straight away.
        assert_eq!(link_risk("https://vietsoft.vn", None, Some(&tricked), false), None);

        // The text the pane shows names another site, though the engine warned of nothing.
        assert_eq!(
            link_risk("https://evil.example/x", Some("paypal.com".into()), Some(&clean), false),
            Some(LinkRisk { shown: Some("paypal.com".into()), actual: "evil.example".into() })
        );

        for odd in [
            "http://192.168.1.1/x",
            "https://xn--pypal-4ve.com/",
            "javascript:alert(1)",
            "https://paypal.com@evil.example/",
            "file:///C:/a.exe",
        ] {
            assert!(link_risk(odd, None, Some(&clean), false).is_some(), "{odd}");
        }
        assert_eq!(link_risk("https://paypal.com@evil.example:8443/", None, None, false).unwrap().actual, "evil.example");
        assert!(link_risk("https://example.com", None, Some(&clean), true).is_some(), "anything in Thư rác asks");
    }

    #[test]
    fn junk_reason_names_the_first_real_finding() {
        assert_eq!(junk_reason(&view()), "Bộ lọc thư rác đã đánh dấu thư này.");
        let mut v = view();
        v.warnings.push(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() });
        assert_eq!(junk_reason(&v), "Bộ lọc thư rác đã đánh dấu thư này.");
        v.auth_warnings.push(vietmail_core_types::AuthWarning::DmarcFail);
        assert!(junk_reason(&v).contains("DMARC"));
        v.warnings.push(PhishingWarning::LinkDomainMismatch {
            shown_domain: "paypal.com".into(),
            actual_domain: "evil.example".into(),
        });
        assert!(junk_reason(&v).contains("evil.example"));
    }

    #[test]
    fn the_bar_names_its_reply_buttons_only_when_there_is_room() {
        assert!(bar_labels(720.0));
        assert!(!bar_labels(420.0));
    }

    #[test]
    fn sender_names_drop_the_address() {
        assert_eq!(sender_name("Minh Anh <minh.anh@vietsoft.vn>"), "Minh Anh");
        assert_eq!(sender_name("\"Lê Minh\" <minh@y.vn>"), "Lê Minh");
        assert_eq!(sender_name("<an@x.vn>"), "an@x.vn");
        assert_eq!(sender_name("an@x.vn"), "an@x.vn");
    }

    #[test]
    fn file_badges_use_the_suite_app_colour() {
        let (word, short) = file_badge("Biên bản họp nhóm.docx", Some(SuiteApp::VietWord));
        assert_eq!(word, Color32::from_rgb(0x23, 0x54, 0xCE));
        assert_eq!(short, "DOCX");
        assert_eq!(file_badge("bang-ke.xlsx", Some(SuiteApp::VietCell)).0, Color32::from_rgb(0x08, 0x77, 0x4D));
        assert_eq!(file_badge("README", None).1, "TỆP");
        assert_eq!(file_badge("anh.jpeg", None).1, "JPEG");
    }

    #[test]
    fn the_band_shows_the_worst_finding_first() {
        assert!(SecurityBand::of(&view()).lines.is_empty());

        let mut v = view();
        v.warnings.push(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() });
        v.signatures.push(SignatureView {
            protocol: SecureProtocol::Smime,
            report: SignatureReport::new(SignatureStatus::Verified, true, SignatureCoverage::Whole),
            signer: Some("Trần Thị Bình".into()),
        });
        // Outside the organisation is no risk: only the signature is left, and it is good.
        let band = SecurityBand::of(&v);
        assert_eq!(band.level, BandLevel::Trusted);
        assert_eq!(band.lines.len(), 1);
        assert!(band.lines[0].1.contains("hợp lệ"), "{band:?}");

        let mut only_external = view();
        only_external.warnings.push(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() });
        assert!(SecurityBand::of(&only_external).lines.is_empty());

        let mut file = view();
        file.attachments.push(vietmail_core_types::SafeFileName::sanitize("hoa-don.pdf.exe"));
        let band = SecurityBand::of(&file);
        assert_eq!(band.level, BandLevel::Danger);
        assert!(band.lines[0].1.contains("hoa-don.pdf.exe"), "{band:?}");

        v.signatures[0].report = SignatureReport::new(SignatureStatus::Tampered, true, SignatureCoverage::Whole);
        let band = SecurityBand::of(&v);
        assert_eq!(band.level, BandLevel::Danger);
        assert!(band.lines[0].1.contains("đã bị sửa"), "{band:?}");
    }

    #[test]
    fn reply_strip_renders_reply_reply_all_and_forward_actions() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let msg = MessageId::new();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                let _ = reply_strip(ui, msg);
            });
        });
        let labels: Vec<String> = output
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        output.textures_delta.clear();
        assert!(labels.iter().any(|l| l == "Trả lời"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Trả lời tất cả"), "{labels:?}");
        assert!(labels.iter().any(|l| l == "Chuyển tiếp"), "{labels:?}");
    }
}
