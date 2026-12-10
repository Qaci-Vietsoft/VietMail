//! The reading pane: the action bar, each message's sender row and verification pill, security
//! banners (VietSoft `Message` style), a meeting invitation card, the message card with its safe
//! display blocks, and file cards (save, or open in a VietSoft Suite application).
//!
//! Only the engine's display tree is drawn (never the mail's HTML): text, links, lists, quotes,
//! tables and image placeholders. A remote image is never fetched by the demo, even when the
//! engine allows it; it is named instead.

use eframe::egui::{self, Color32, RichText, Ui};
use vietmail_core_types::{
    AiLanguage, AiSummary, DisplayBlock, EmailAddress, ImageSource, ImageState, Inline, ItipMethod, Keyword, MailboxId,
    MessageId, PhishingWarning, RsvpResponse, SuiteApp, UtcTimestamp, dangerous_extension,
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
    ReportPhishing,
    Print,
    ImmersiveReader,
    AllowImages {
        sender: String,
    },
    Unsubscribe,
    OpenLink {
        href: String,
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
    /// AI assistant: summarise the conversation of this message.
    AiSummarize,
    /// AI assistant: translate this message.
    AiTranslate {
        target: AiLanguage,
    },
    /// AI assistant: suggest up to three short replies.
    AiSuggestReplies,
    /// Open a reply draft starting with this suggestion (never sent by itself).
    AiUseReply {
        text: String,
    },
    /// Hide the assistant's answer.
    AiDismiss,
}

/// What the AI assistant answered about a message, shown above its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiPanel {
    Busy,
    Summary { summary: AiSummary, messages: u32 },
    Translation(String),
    Suggestions(Vec<String>),
    Error(String),
}

/// The wake times offered by the "Tạm ẩn" menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnoozeChoice {
    /// In three hours.
    LaterToday,
    /// 08:00 tomorrow (Vietnam time).
    Tomorrow,
    /// 08:00 next Monday.
    NextWeek,
}

impl SnoozeChoice {
    pub const ALL: [Self; 3] = [Self::LaterToday, Self::Tomorrow, Self::NextWeek];

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::LaterToday => "Ba giờ nữa",
            Self::Tomorrow => "8:00 sáng mai",
            Self::NextWeek => "8:00 thứ Hai tuần sau",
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
            Self::Tomorrow => 1,
            // 1970-01-01 was a Thursday: day 0 → weekday 3 counting from Monday.
            Self::NextWeek => 7 - (local.div_euclid(DAY) + 3).rem_euclid(7),
        };
        UtcTimestamp::from_millis(today + days * DAY + eight - shift)
    }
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
    /// The AI assistant's last answer about this message.
    pub ai: Option<AiPanel>,
    /// The message is in Thư rác: remote images stay blocked whatever the sender.
    pub in_junk: bool,
}

/// What the blocked-images banner offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageControls {
    /// "Luôn hiện ảnh từ người gửi này" is offered.
    pub allow_sender: bool,
    /// Why images cannot be allowed here.
    pub note: Option<&'static str>,
}

/// Junk isolation wins over a sender exception, and decrypted mail never loads remote content:
/// neither offers to allow the sender's images.
#[must_use]
pub fn image_controls(in_junk: bool, decrypted: bool) -> ImageControls {
    if in_junk {
        ImageControls { allow_sender: false, note: Some(texts::JUNK_IMAGES_BLOCKED) }
    } else {
        ImageControls { allow_sender: !decrypted, note: None }
    }
}

/// The verification pill next to the sender: what the checks found, in a few words. Only what
/// was confirmed is claimed: "đã xác thực" needs a valid digital signature, a clean message with
/// no signature only says that nothing was found.
#[must_use]
pub fn verification(view: &MessageView) -> (Tone, Icon, &'static str) {
    let band = SecurityBand::of(view);
    let signed = view
        .signatures
        .iter()
        .any(|s| matches!(texts::signature(s.protocol, &s.report, s.signer.as_deref()).0, BandLevel::Trusted));
    let external = view.warnings.iter().filter(|w| matches!(w, PhishingWarning::ExternalSender { .. })).count();
    let cautions = band.lines.iter().filter(|l| l.0 == BandLevel::Caution).count();
    match band.level {
        BandLevel::Danger => (Tone::Bad, Icon::ShieldAlert, "Cảnh báo bảo mật"),
        // Mail from outside the organisation, and nothing else to note.
        BandLevel::Caution if external > 0 && cautions == external => (Tone::Wait, Icon::Alert, "Người gửi bên ngoài"),
        BandLevel::Caution => (Tone::Wait, Icon::Alert, "Cần lưu ý"),
        BandLevel::Trusted if signed => (Tone::Ok, Icon::ShieldCheck, "Người gửi đã xác thực"),
        BandLevel::Trusted => (Tone::Ok, Icon::ShieldCheck, "Không có cảnh báo"),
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

/// The action bar over the open conversation (acting on its newest message): reply, reply all,
/// forward, archive, delete as icons, then "Thêm" with everything else.
pub fn action_bar(
    ui: &mut Ui,
    summary: &MessageSummary,
    readable: bool,
    context: &ReadContext,
) -> Option<(MessageId, ReadIntent)> {
    let mut intent = None;
    let mut ask = |i: ReadIntent| intent = Some((summary.id, i));
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for (icon, tip, i) in [
            (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
            (Icon::ReplyAll, "Trả lời tất cả", ReadIntent::Reply { all: true }),
            (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
            (Icon::Archive, "Lưu trữ", ReadIntent::Archive),
            (Icon::Trash, "Xoá", ReadIntent::Delete),
        ] {
            if widgets::icon_button(ui, icon, tip, 36.0).clicked() {
                ask(i);
            }
        }
        let more = widgets::icon_button(ui, Icon::More, "Thêm", 36.0);
        more_menu(&more, summary, readable, context, &mut ask);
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
    readable: bool,
    context: &ReadContext,
    ask: &mut impl FnMut(ReadIntent),
) {
    use egui::containers::menu::SubMenuButton;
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
            for choice in SnoozeChoice::ALL {
                if ui.button(choice.label()).clicked() {
                    ask(ReadIntent::Snooze { choice });
                }
            }
        });
        SubMenuButton::new((icons::atom(Icon::Broom, 16.0), "Dọn thư")).ui(ui, |ui| {
            use vietmail_model::{Focus, SweepMode};
            ui.label(RichText::new(format!("Thư từ {} trong thư mục này:", sender_name(&summary.from))).weak());
            for (mode, label) in [
                (SweepMode::MoveAll, "Xoá tất cả"),
                (SweepMode::MoveAllAndFuture, "Xoá tất cả và cả thư sau này"),
                (SweepMode::KeepLatest, "Chỉ giữ thư mới nhất"),
                (SweepMode::KeepRecent { days: 10 }, "Xoá thư cũ hơn 10 ngày"),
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
        SubMenuButton::new((icons::atom(Icon::Sparkles, 16.0), "Trợ lý AI")).ui(ui, |ui| {
            for (label, i) in [
                ("Tóm tắt hội thoại", ReadIntent::AiSummarize),
                ("Dịch sang tiếng Việt", ReadIntent::AiTranslate { target: AiLanguage::Vietnamese }),
                ("Dịch sang tiếng Anh", ReadIntent::AiTranslate { target: AiLanguage::English }),
                ("Gợi ý trả lời nhanh", ReadIntent::AiSuggestReplies),
            ] {
                if ui.button(label).clicked() {
                    ask(i);
                }
            }
            ui.label(RichText::new("Thư mã hoá không bao giờ được gửi tới AI đám mây.").weak().small());
        });
        if ui
            .add_enabled(
                readable,
                egui::Button::new((icons::atom(Icon::BookOpen, 16.0), "Đọc tập trung")).frame_when_inactive(false),
            )
            .clicked()
        {
            ask(ReadIntent::ImmersiveReader);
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
        if item(ui, Icon::Junk, "Báo thư rác") {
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
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        widgets::avatar(ui, &summary.from, 40.0, 12.0);
        // Room on the right for the pill (and the message's own buttons).
        let reserve = if with_menu { 330.0 } else { 220.0 };
        let text_width = (ui.available_width() - reserve).max(140.0);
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
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if with_menu {
                let more = widgets::icon_button(ui, Icon::More, "Thao tác với thư này", 32.0);
                more_menu(&more, summary, view.is_some_and(Result::is_ok), context, &mut ask);
                for (icon, tip, i) in [
                    (Icon::Forward, "Chuyển tiếp", ReadIntent::Forward),
                    (Icon::Reply, "Trả lời", ReadIntent::Reply { all: false }),
                ] {
                    if widgets::icon_button(ui, icon, tip, 32.0).clicked() {
                        ask(i);
                    }
                }
            }
            if let Some(Ok(view)) = view {
                let (tone, icon, text) = verification(view);
                widgets::pill(ui, Some(icon), text, tone);
            }
        });
    });
    if !context.labels.is_empty() {
        ui.horizontal_wrapped(|ui| {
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
            security_band(ui, &SecurityBand::of(view));
            if let Some(panel) = &context.ai {
                ai_panel(ui, panel, &mut ask);
            }
            let blocked = count_blocked_images(&view.blocks);
            if blocked > 0 {
                let controls = image_controls(context.in_junk, view.decrypted);
                widgets::banner(ui, Tone::Wait, Some(Icon::Image), |ui| {
                    ui.label(format!("Đã chặn {blocked} ảnh từ Internet để bảo vệ quyền riêng tư."));
                    if let Some(note) = controls.note {
                        ui.label(note);
                    }
                    if controls.allow_sender && ui.small_button("Luôn hiện ảnh từ người gửi này").clicked()
                    {
                        ask(ReadIntent::AllowImages { sender: summary.from_addr.clone() });
                    }
                });
            }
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
            ui.add_space(2.0);
            widgets::card(ui, |ui| {
                ui.style_mut()
                    .text_styles
                    .insert(egui::TextStyle::Body, egui::FontId::proportional(theme::SIZE_READING));
                ui.spacing_mut().item_spacing.y = 10.0;
                for block in &view.blocks {
                    if let Some(href) = draw_block(ui, block) {
                        ask(ReadIntent::OpenLink { href });
                    }
                }
                if view.blocks.is_empty() {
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

/// The assistant's answer: a summary with its action items, a translation, or reply
/// suggestions that each open a draft (nothing is sent from here).
fn ai_panel(ui: &mut Ui, panel: &AiPanel, ask: &mut impl FnMut(ReadIntent)) {
    widgets::banner(ui, Tone::Info, Some(Icon::Sparkles), |ui| {
        ui.horizontal(|ui| {
            ui.label(theme::bold("Trợ lý AI", theme::SIZE_BODY));
            if !matches!(panel, AiPanel::Busy) {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::icon_button(ui, Icon::Close, "Ẩn", 24.0).clicked() {
                        ask(ReadIntent::AiDismiss);
                    }
                });
            }
        });
        match panel {
            AiPanel::Busy => {
                ui.spinner();
            }
            AiPanel::Summary { summary, messages } => {
                ui.label(RichText::new(format!("Tóm tắt {messages} thư:")).small());
                ui.label(&summary.summary);
                if !summary.action_items.is_empty() {
                    ui.label(theme::bold("Việc cần làm:", theme::SIZE_BODY));
                    for item in &summary.action_items {
                        // Long items wrap inside the pane instead of widening it.
                        ui.horizontal_top(|ui| {
                            let color = ui.visuals().text_color();
                            icons::show(ui, Icon::Check, 14.0, color);
                            ui.add(egui::Label::new(item).wrap());
                        });
                    }
                }
            }
            AiPanel::Translation(text) => {
                ui.label(text);
            }
            AiPanel::Suggestions(list) if list.is_empty() => {
                ui.label("Không có gợi ý nào.");
            }
            AiPanel::Suggestions(list) => {
                ui.label(RichText::new("Chọn một gợi ý để mở bản nháp trả lời (bạn tự kiểm tra và bấm Gửi):").small());
                for s in list {
                    if ui.add(egui::Button::new(s).wrap()).clicked() {
                        ask(ReadIntent::AiUseReply { text: s.clone() });
                    }
                }
            }
            AiPanel::Error(e) => {
                ui.label(theme::bold(e, theme::SIZE_BODY).color(Palette::get(ui).bad_fg));
            }
        }
    });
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
                    "Lời mời từ người bạn chưa từng liên hệ (hoặc thư có dấu hiệu đáng ngờ): chưa được thêm vào lịch. Chỉ trả lời nếu bạn tin người gửi.",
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
                if ui.button("Xoá khỏi lịch").clicked() {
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
        ui.label(
            theme::bold(
                format!("Hoá đơn {} số {} — ngày {}", s.series, s.number, texts::invoice_date(&s.issued_on)),
                theme::SIZE_BODY,
            ),
        );
        let party = |p: &vietmail_core_types::EInvoiceParty| match &p.tax_code {
            Some(mst) => format!("{} (MST {mst})", p.name),
            None => p.name.clone(),
        };
        ui.label(format!("Bán: {}", party(&s.seller)));
        ui.label(format!("Mua: {}", party(&s.buyer)));
        ui.label(format!("Tổng thanh toán: {} {}", texts::amount(&s.total), s.currency.as_deref().unwrap_or("")).trim_end());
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
        (true, true) => (Tone::Wait, format!("{label}: chưa xác minh"), "Có chữ ký số của người bán (đúng cấu trúc, chưa xác minh chứng thư).".to_owned()),
        (true, false) => (Tone::Bad, format!("{label}: không hợp lệ"), "Khối chữ ký số không đúng cấu trúc.".to_owned()),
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
    /// The band for a message; empty `lines` means there is nothing to say.
    #[must_use]
    pub fn of(view: &MessageView) -> Self {
        let mut lines: Vec<(BandLevel, String)> = Vec::new();
        lines.extend(view.warnings.iter().map(|w| {
            // Mail from outside the organisation is normal; the other signs are not.
            let level = if matches!(w, PhishingWarning::ExternalSender { .. }) {
                BandLevel::Caution
            } else {
                BandLevel::Danger
            };
            (level, texts::phishing(w))
        }));
        lines.extend(view.auth_warnings.iter().map(|w| (BandLevel::Danger, texts::auth(w))));
        lines.extend(view.problems.iter().map(|p| (BandLevel::Caution, texts::error(p))));
        for s in &view.signatures {
            let (level, text) = texts::signature(s.protocol, &s.report, s.signer.as_deref());
            lines.push((level, text));
        }
        if view.decrypted {
            lines.push((
                BandLevel::Trusted,
                "Thư đã được giải mã trên máy này: mọi nội dung từ Internet bị chặn.".into(),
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

fn security_band(ui: &mut Ui, band: &SecurityBand) {
    if band.lines.is_empty() {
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

fn count_blocked_images(blocks: &[DisplayBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            DisplayBlock::Image(img) => {
                usize::from(img.state == ImageState::Blocked && matches!(img.source, ImageSource::Remote { .. }))
            }
            DisplayBlock::Quote { blocks } => count_blocked_images(blocks),
            DisplayBlock::List { items, .. } => items.iter().map(|i| count_blocked_images(&i.blocks)).sum(),
            DisplayBlock::Table { rows } => rows.iter().flatten().map(|cell| count_blocked_images(cell)).sum(),
            _ => 0,
        })
        .sum()
}

/// Draws a block; returns a link the user clicked.
fn draw_block(ui: &mut Ui, block: &DisplayBlock) -> Option<String> {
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
                            clicked = clicked.take().or_else(|| draw_block(ui, b));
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
                        clicked = clicked.take().or_else(|| draw_block(ui, b));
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
        DisplayBlock::Table { rows } => clicked = table(ui, rows),
        DisplayBlock::Image(img) => {
            let alt = img.alt.clone().unwrap_or_else(|| "ảnh".into());
            let text = match (&img.source, img.state) {
                (ImageSource::Remote { .. }, ImageState::Blocked) => format!("{alt} — ảnh từ Internet đã bị chặn"),
                (ImageSource::Remote { url }, ImageState::RemoteAllowed) => format!("{alt} — {url}"),
                (_, ImageState::Rejected) => format!("{alt} — ảnh bị từ chối"),
                _ => alt,
            };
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
fn table(ui: &mut Ui, rows: &[Vec<Vec<DisplayBlock>>]) -> Option<String> {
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
                                    clicked = clicked.take().or_else(|| draw_block(ui, b));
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

    use vietmail_core_types::{SignatureCoverage, SignatureReport, SignatureStatus};
    use vietmail_engine::{SecureProtocol, SignatureView};

    use super::*;

    fn view() -> MessageView {
        MessageView {
            blocks: Vec::new(),
            attachments: Vec::new(),
            signatures: Vec::new(),
            decrypted: false,
            problems: Vec::new(),
            warnings: Vec::new(),
            auth_warnings: Vec::new(),
            unsubscribe: None,
            invitation: None,
            read_receipt: None,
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
        let signed = vietmail_core_types::EInvoiceSignatures { seller_signed: true, tax_authority_signed: true, well_formed: true };
        let both = invoice(signed, Some(EInvoiceCertificateChecks { seller: check(S::Valid), tax_authority: check(S::Valid) }));
        let rows = invoice_trust(&both);
        assert_eq!(rows.iter().map(|r| r.pill.as_str()).collect::<Vec<_>>(), ["Chữ ký người bán: hợp lệ", "Chữ ký CQT: hợp lệ"]);
        assert_eq!(invoice_tone(true, &rows), Tone::Info);

        let seller_only =
            invoice(signed, Some(EInvoiceCertificateChecks { seller: check(S::Untrusted), tax_authority: check(S::Missing) }));
        let rows = invoice_trust(&seller_only);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].tone, Tone::Wait);
        assert_eq!(invoice_tone(true, &rows), Tone::Info);

        let expired = invoice(signed, Some(EInvoiceCertificateChecks { seller: check(S::Expired), tax_authority: check(S::Valid) }));
        assert_eq!(invoice_tone(true, &invoice_trust(&expired)), Tone::Bad);
    }

    #[test]
    fn invoices_without_certificate_checks_never_claim_a_verified_chain() {
        let shape = |seller_signed, well_formed| {
            let sigs = vietmail_core_types::EInvoiceSignatures { seller_signed, tax_authority_signed: false, well_formed };
            invoice_trust(&invoice(sigs, None)).remove(0)
        };
        assert_eq!((shape(true, true).tone, shape(true, true).pill.as_str()), (Tone::Wait, "Chữ ký người bán: chưa xác minh"));
        assert_eq!(shape(true, false).tone, Tone::Bad);
        assert_eq!(shape(false, true).pill, "Chữ ký người bán: không có");
        assert_eq!(invoice_tone(false, &[]), Tone::Bad);
    }

    #[test]
    fn junk_never_offers_to_allow_a_senders_images() {
        let junk = image_controls(true, false);
        assert!(!junk.allow_sender);
        assert!(junk.note.is_some_and(|n| n.contains("Thư rác")), "{junk:?}");
        assert!(!image_controls(true, true).allow_sender);
        assert_eq!(image_controls(false, false), ImageControls { allow_sender: true, note: None });
        assert!(!image_controls(false, true).allow_sender, "decrypted mail never loads remote content");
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
        // Nothing found and nothing signed: no claim that the sender was verified.
        assert_eq!(verification(&view()), (Tone::Ok, Icon::ShieldCheck, "Không có cảnh báo"));

        let mut signed = view();
        signed.signatures.push(SignatureView {
            protocol: SecureProtocol::Smime,
            report: SignatureReport::new(SignatureStatus::Verified, true, SignatureCoverage::Whole),
            signer: Some("Trần Thị Bình".into()),
        });
        assert_eq!(verification(&signed).2, "Người gửi đã xác thực");

        let mut external = signed.clone();
        external.warnings.push(PhishingWarning::ExternalSender { sender_domain: "gmail.com".into() });
        assert_eq!(verification(&external), (Tone::Wait, Icon::Alert, "Người gửi bên ngoài"));

        let mut failed = view();
        failed.auth_warnings.push(vietmail_core_types::AuthWarning::DmarcFail);
        assert_eq!(verification(&failed), (Tone::Bad, Icon::ShieldAlert, "Cảnh báo bảo mật"));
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
        let band = SecurityBand::of(&v);
        assert_eq!(band.level, BandLevel::Caution);
        assert_eq!(band.lines.len(), 2);
        assert!(band.lines[1].1.contains("hợp lệ"), "{band:?}");

        v.signatures[0].report = SignatureReport::new(SignatureStatus::Tampered, true, SignatureCoverage::Whole);
        let band = SecurityBand::of(&v);
        assert_eq!(band.level, BandLevel::Danger);
        assert!(band.lines[0].1.contains("đã bị sửa"), "{band:?}");
    }
}
