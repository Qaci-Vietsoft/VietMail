//! The reading pane: one message's header, security banners, a meeting invitation card, safe
//! display blocks and files (save, or open in a VietSoft Suite application).
//!
//! Only the engine's display tree is drawn (never the mail's HTML): text, links, lists, quotes,
//! tables and image placeholders. A remote image is never fetched by the demo, even when the
//! engine allows it; it is named instead.

use eframe::egui::{self, Color32, RichText, Ui};
use vietmail_core_types::{
    AiLanguage, AiSummary, DisplayBlock, EmailAddress, ImageSource, ImageState, Inline, ItipMethod, Keyword, MailboxId, MessageId, PhishingWarning, RsvpResponse, UtcTimestamp,
    dangerous_extension,
};
use vietmail_engine::{AttachmentView, InvitationApproval, InvitationView, MessageView, UnsubscribeOption};
use vietmail_ports::MessageRecord;

use crate::texts;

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
    Reply { all: bool },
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
    AllowImages { sender: String },
    Unsubscribe,
    OpenLink { href: String },
    /// Answer the meeting invitation.
    Rsvp { response: RsvpResponse },
    /// Remove a cancelled meeting from VietCalendar.
    RemoveCancelled,
    /// Save attachment `index` into a folder the user picks.
    SaveFile { index: u32 },
    /// Open attachment `index` in its VietSoft Suite application.
    OpenFile { index: u32 },
    /// Print on a printer (the engine's print service).
    PrintDevice,
    MoveTo { mailbox: MailboxId },
    AddLabel { label: String },
    RemoveLabel { label: String },
    /// Shared mailbox work status (`None` clears it); `assign_me` takes the message.
    Workflow { status: Option<String>, assign_me: bool },
    /// Hide from Hộp thư đến until the chosen time.
    Snooze { choice: SnoozeChoice },
    /// Answer the sender's read receipt request.
    ReadReceipt { send: bool },
    /// Clear this sender's mail out of the folder into Thùng rác.
    Sweep { mode: vietmail_model::SweepMode },
    /// Always show this sender in that tab of Hộp thư đến.
    FocusSender { focus: vietmail_model::Focus },
    QuickStep { name: String },
    /// Save the summary table of this message's invoices (CSV).
    ExportInvoices,
    /// AI assistant: summarise the conversation of this message.
    AiSummarize,
    /// AI assistant: translate this message.
    AiTranslate { target: AiLanguage },
    /// AI assistant: suggest up to three short replies.
    AiSuggestReplies,
    /// Open a reply draft starting with this suggestion (never sent by itself).
    AiUseReply { text: String },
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

const DANGER: Color32 = Color32::from_rgb(190, 40, 40);
const CAUTION: Color32 = Color32::from_rgb(180, 110, 0);
const TRUSTED: Color32 = Color32::from_rgb(30, 120, 60);

/// A status colour readable on the current theme: on a dark background it is lightened, so
/// red / amber / green text stays easy to scan.
pub(crate) fn readable(ui: &Ui, color: Color32) -> Color32 {
    if ui.visuals().dark_mode { color.lerp_to_gamma(Color32::WHITE, 0.45) } else { color }
}

/// Draws one message; returns the user's request, with the message it concerns.
pub fn message(
    ui: &mut Ui,
    summary: &MessageSummary,
    view: Option<&Result<MessageView, String>>,
    files: Option<&Vec<AttachmentView>>,
    context: &ReadContext,
) -> Option<(MessageId, ReadIntent)> {
    let mut intent = None;
    let mut ask = |i: ReadIntent| intent = Some((summary.id, i));
    ui.heading(&summary.subject);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&summary.from).strong());
        ui.label(RichText::new(texts::date_time(summary.at)).weak());
        if summary.pinned {
            ui.label("📌");
        }
        if summary.flagged {
            ui.colored_label(readable(ui, DANGER), "⚑");
        }
    });
    if !summary.to.is_empty() {
        ui.label(RichText::new(format!("Đến: {}", summary.to)).weak());
    }
    if !context.labels.is_empty() {
        ui.horizontal_wrapped(|ui| {
            for label in &context.labels {
                if ui.small_button(format!("🏷 {label} ✕")).on_hover_text("Bỏ nhãn").clicked() {
                    ask(ReadIntent::RemoveLabel { label: label.clone() });
                }
            }
        });
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("↩ Trả lời").clicked() {
            ask(ReadIntent::Reply { all: false });
        }
        if ui.button("↩↩ Trả lời tất cả").clicked() {
            ask(ReadIntent::Reply { all: true });
        }
        if ui.button("➡ Chuyển tiếp").clicked() {
            ask(ReadIntent::Forward);
        }
        if ui.add_enabled(view.is_some_and(Result::is_ok), egui::Button::new("Đọc tập trung")).clicked() {
            ask(ReadIntent::ImmersiveReader);
        }
        ui.separator();
        if ui.button(if summary.pinned { "Bỏ ghim" } else { "📌 Ghim" }).clicked() {
            ask(ReadIntent::TogglePin);
        }
        if ui.button(if summary.flagged { "Bỏ cờ" } else { "⚑ Gắn cờ" }).clicked() {
            ask(ReadIntent::ToggleFlag);
        }
        if ui.button("Chưa đọc").clicked() {
            ask(ReadIntent::MarkUnread);
        }
        if !context.quick_steps.is_empty() {
            ui.menu_button("⚡ Thao tác nhanh", |ui| {
                for name in &context.quick_steps {
                    if ui.button(name).clicked() {
                        ask(ReadIntent::QuickStep { name: name.clone() });
                        ui.close();
                    }
                }
            });
        }
        ui.menu_button("🧹 Dọn thư", |ui| {
            use vietmail_model::{Focus, SweepMode};
            ui.label(RichText::new(format!("Thư từ {} trong thư mục này:", summary.from)).weak());
            for (mode, label) in [
                (SweepMode::MoveAll, "Xóa tất cả"),
                (SweepMode::MoveAllAndFuture, "Xóa tất cả và cả thư sau này"),
                (SweepMode::KeepLatest, "Chỉ giữ thư mới nhất"),
                (SweepMode::KeepRecent { days: 10 }, "Xóa thư cũ hơn 10 ngày"),
            ] {
                if ui.button(label).clicked() {
                    ask(ReadIntent::Sweep { mode });
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Luôn đưa người gửi này vào Ưu tiên").clicked() {
                ask(ReadIntent::FocusSender { focus: Focus::Focused });
                ui.close();
            }
            if ui.button("Luôn đưa người gửi này vào Khác").clicked() {
                ask(ReadIntent::FocusSender { focus: Focus::Other });
                ui.close();
            }
        });
        ui.menu_button("⏰ Tạm ẩn", |ui| {
            for choice in SnoozeChoice::ALL {
                if ui.button(choice.label()).clicked() {
                    ask(ReadIntent::Snooze { choice });
                    ui.close();
                }
            }
        });
        if ui.button("🗄 Lưu trữ").clicked() {
            ask(ReadIntent::Archive);
        }
        if ui.button("🗑 Xóa").clicked() {
            ask(ReadIntent::Delete);
        }
        ui.menu_button("⚠ Báo cáo", |ui| {
            if ui.button("Thư rác").clicked() {
                ask(ReadIntent::ReportSpam);
            }
            if ui.button("Lừa đảo").clicked() {
                ask(ReadIntent::ReportPhishing);
            }
        });
        ui.menu_button("✨ Trợ lý AI", |ui| {
            for (label, i) in [
                ("Tóm tắt hội thoại", ReadIntent::AiSummarize),
                ("Dịch sang tiếng Việt", ReadIntent::AiTranslate { target: AiLanguage::Vietnamese }),
                ("Dịch sang tiếng Anh", ReadIntent::AiTranslate { target: AiLanguage::English }),
                ("Gợi ý trả lời nhanh", ReadIntent::AiSuggestReplies),
            ] {
                if ui.button(label).clicked() {
                    ask(i);
                    ui.close();
                }
            }
            ui.label(RichText::new("Thư mã hóa không bao giờ được gửi tới AI đám mây.").weak().small());
        });
        ui.menu_button("🖨 In", |ui| {
            if ui.button("Xuất bản in HTML…").clicked() {
                ask(ReadIntent::Print);
            }
            if ui.button("In ra máy in").clicked() {
                ask(ReadIntent::PrintDevice);
            }
        });
        ui.menu_button("📁 Chuyển tới", |ui| {
            for (id, name) in &context.folders {
                if ui.button(name).clicked() {
                    ask(ReadIntent::MoveTo { mailbox: *id });
                }
            }
        });
        ui.menu_button("🏷 Nhãn", |ui| {
            for label in context.known_labels.iter().filter(|l| !context.labels.contains(l)) {
                if ui.button(label).clicked() {
                    ask(ReadIntent::AddLabel { label: label.clone() });
                }
            }
            ui.separator();
            let id = ui.make_persistent_id(("new-label", summary.id));
            let mut text = ui.data_mut(|d| d.get_temp::<String>(id).unwrap_or_default());
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut text).hint_text("Nhãn mới").desired_width(120.0));
                if ui.button("Gắn").clicked() && !text.trim().is_empty() {
                    ask(ReadIntent::AddLabel { label: text.trim().to_owned() });
                    text.clear();
                }
            });
            ui.data_mut(|d| d.insert_temp(id, text));
        });
        if context.shared {
            ui.menu_button("👥 Trạng thái", |ui| {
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
    });
    ui.separator();

    match view {
        None => {
            ui.spinner();
        }
        Some(Err(e)) => {
            ui.colored_label(readable(ui, DANGER), e);
        }
        Some(Ok(view)) => {
            security_band(ui, &SecurityBand::of(view));
            if let Some(panel) = &context.ai {
                ai_panel(ui, panel, &mut ask);
            }
            let blocked = count_blocked_images(&view.blocks);
            if blocked > 0 {
                let controls = image_controls(context.in_junk, view.decrypted);
                ui.horizontal_wrapped(|ui| {
                    let caution = readable(ui, CAUTION);
                    ui.label(RichText::new(format!("🛡 Đã chặn {blocked} ảnh từ Internet để bảo vệ quyền riêng tư.")).color(caution));
                    if let Some(note) = controls.note {
                        ui.label(RichText::new(note).color(caution));
                    }
                    if controls.allow_sender && ui.small_button("Luôn hiện ảnh từ người gửi này").clicked() {
                        ask(ReadIntent::AllowImages { sender: summary.from_addr.clone() });
                    }
                });
            }
            if let Some(option) = &view.unsubscribe {
                ui.horizontal(|ui| {
                    let how = match option {
                        UnsubscribeOption::OneClick { .. } => "một chạm",
                        UnsubscribeOption::Mailto { .. } => "qua email",
                    };
                    ui.label(format!("Thư từ danh sách gửi thư ({how})."));
                    if ui.small_button("Hủy đăng ký").clicked() {
                        ask(ReadIntent::Unsubscribe);
                    }
                });
            }
            if let Some(inv) = &view.invitation {
                invitation_card(ui, inv, &mut ask);
            }
            if let Some(req) = &view.read_receipt {
                ui.horizontal_wrapped(|ui| {
                    ui.label(format!("Người gửi yêu cầu xác nhận đã đọc (gửi tới {}).", req.to.addr));
                    if req.differs_from_sender {
                        ui.colored_label(readable(ui, DANGER), "Địa chỉ này không phải người gửi.");
                    }
                    if ui.small_button("Gửi xác nhận").clicked() {
                        ask(ReadIntent::ReadReceipt { send: true });
                    }
                    if ui.small_button("Không gửi").clicked() {
                        ask(ReadIntent::ReadReceipt { send: false });
                    }
                });
            }
            if !context.matched_files.is_empty() {
                ui.label(RichText::new(format!("🔎 Khớp trong tệp đính kèm: {}", context.matched_files.join(", "))).strong());
            }
            for inv in &context.invoices {
                invoice_card(ui, inv);
            }
            if context.invoices.iter().any(|i| i.summary.is_some()) && ui.small_button("Xuất bảng kê hóa đơn (CSV)").clicked() {
                ask(ReadIntent::ExportInvoices);
            }
            if let Some(files) = files.filter(|f| !f.is_empty()) {
                for file in files {
                    file_row(ui, file, &mut ask);
                }
            } else if !view.attachments.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("📎");
                    for name in &view.attachments {
                        match dangerous_extension(name.as_str()) {
                            Some(ext) => {
                                ui.colored_label(readable(ui, DANGER), format!("⛔ {name}"))
                                    .on_hover_text(format!("Tệp .{ext} bị chặn: không mở trực tiếp từ email."));
                            }
                            None => {
                                ui.label(RichText::new(name.as_str()).underline());
                            }
                        }
                    }
                });
            }
            ui.add_space(6.0);
            for block in &view.blocks {
                if let Some(href) = draw_block(ui, block) {
                    ask(ReadIntent::OpenLink { href });
                }
            }
        }
    }
    intent
}

/// The assistant's answer: a summary with its action items, a translation, or reply
/// suggestions that each open a draft (nothing is sent from here).
fn ai_panel(ui: &mut Ui, panel: &AiPanel, ask: &mut impl FnMut(ReadIntent)) {
    let accent = Color32::from_rgb(110, 70, 170);
    egui::Frame::new().fill(accent.gamma_multiply(0.10)).inner_margin(8.0).corner_radius(4.0).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label(RichText::new("✨ Trợ lý AI").strong().color(accent));
            if !matches!(panel, AiPanel::Busy) && ui.small_button("✕").on_hover_text("Ẩn").clicked() {
                ask(ReadIntent::AiDismiss);
            }
        });
        match panel {
            AiPanel::Busy => {
                ui.spinner();
            }
            AiPanel::Summary { summary, messages } => {
                ui.label(RichText::new(format!("Tóm tắt {messages} thư:")).weak());
                ui.label(&summary.summary);
                if !summary.action_items.is_empty() {
                    ui.label(RichText::new("Việc cần làm:").strong());
                    for item in &summary.action_items {
                        ui.label(format!("☐ {item}"));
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
                ui.label(RichText::new("Chọn một gợi ý để mở bản nháp trả lời (bạn tự kiểm tra và bấm Gửi):").weak());
                for s in list {
                    if ui.button(s).clicked() {
                        ask(ReadIntent::AiUseReply { text: s.clone() });
                    }
                }
            }
            AiPanel::Error(e) => {
                ui.colored_label(DANGER, e);
            }
        }
    });
    ui.add_space(4.0);
}

/// The meeting card: what, when (Vietnam time), where, who organises, how far it is trusted,
/// and the answers. Nothing is on the calendar until one of the buttons is pressed.
fn invitation_card(ui: &mut Ui, inv: &InvitationView, ask: &mut impl FnMut(ReadIntent)) {
    let cancelled = inv.method == ItipMethod::Cancel;
    let accent = if cancelled { CAUTION } else { Color32::from_rgb(30, 90, 160) };
    egui::Frame::new()
        .fill(accent.gamma_multiply(0.10))
        .stroke(egui::Stroke::new(1.0, accent))
        .inner_margin(8.0)
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let title = if cancelled { "📅 Cuộc họp đã bị hủy" } else { "📅 Lời mời họp" };
            ui.label(RichText::new(title).strong().color(accent));
            let summary = if inv.event.summary.is_empty() { "(không có tiêu đề)" } else { inv.event.summary.as_str() };
            ui.label(RichText::new(summary).strong().size(16.0));
            ui.label(format!("🕑 {}", texts::event_span(&inv.event.start, inv.event.end.as_ref())));
            if let Some(location) = &inv.event.location {
                ui.label(format!("📍 {location}"));
            }
            if let Some(organizer) = &inv.event.organizer {
                ui.label(format!("Người tổ chức: {}", show_address(organizer)));
            }
            if inv.event.rrule.is_some() {
                ui.label(RichText::new("Cuộc họp định kỳ.").weak());
            }
            if inv.approval == InvitationApproval::PendingApproval {
                ui.colored_label(
                    DANGER,
                    "⚠ Lời mời từ người bạn chưa từng liên hệ (hoặc thư có dấu hiệu đáng ngờ): chưa được thêm vào lịch.                      Chỉ trả lời nếu bạn tin người gửi.",
                );
            }
            if let Some(answer) = inv.answered {
                ui.label(RichText::new(format!("Bạn đã trả lời: {}.", rsvp_word(answer))).color(Color32::from_rgb(30, 120, 60)));
            }
            ui.horizontal(|ui| {
                if cancelled {
                    if ui.button("Xóa khỏi lịch").clicked() {
                        ask(ReadIntent::RemoveCancelled);
                    }
                } else if inv.can_respond {
                    for response in [RsvpResponse::Accepted, RsvpResponse::Tentative, RsvpResponse::Declined] {
                        let label = match response {
                            RsvpResponse::Accepted => "✔ Chấp nhận",
                            RsvpResponse::Tentative => "？ Dự định",
                            RsvpResponse::Declined => "✖ Từ chối",
                        };
                        if ui.button(label).clicked() {
                            ask(ReadIntent::Rsvp { response });
                        }
                    }
                }
            });
        });
    ui.add_space(4.0);
}

fn rsvp_word(r: RsvpResponse) -> &'static str {
    match r {
        RsvpResponse::Accepted => "chấp nhận",
        RsvpResponse::Tentative => "dự định tham dự",
        RsvpResponse::Declined => "từ chối",
    }
}

/// An e-invoice read from an XML attachment. The signature is checked for shape only.
fn invoice_card(ui: &mut Ui, inv: &vietmail_engine::EInvoiceView) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        let Some(s) = &inv.summary else {
            ui.colored_label(CAUTION, format!("🧾 {}: không đọc được như hóa đơn điện tử (tệp hỏng hoặc có khai báo DTD bị chặn).", inv.name));
            return;
        };
        ui.label(RichText::new(format!("🧾 Hóa đơn {} số {} — ngày {}", s.series, s.number, s.issued_on)).strong());
        let party = |p: &vietmail_core_types::EInvoiceParty| match &p.tax_code {
            Some(mst) => format!("{} (MST {mst})", p.name),
            None => p.name.clone(),
        };
        ui.label(format!("Bán: {}", party(&s.seller)));
        ui.label(format!("Mua: {}", party(&s.buyer)));
        ui.label(format!("Tổng thanh toán: {} {}", s.total, s.currency.as_deref().unwrap_or("")));
        if let Some(code) = &s.tax_authority_code {
            ui.label(RichText::new(format!("Mã CQT: {code}")).weak());
        }
        let sig = &s.signatures;
        let (color, text) = match (sig.seller_signed, sig.well_formed) {
            (true, true) => (Color32::from_rgb(30, 120, 60), "Có chữ ký số của người bán (đúng cấu trúc, chưa xác minh chứng thư)."),
            (true, false) => (DANGER, "Khối chữ ký số không đúng cấu trúc."),
            (false, _) => (CAUTION, "Không có chữ ký số của người bán."),
        };
        ui.colored_label(color, text);
    });
}

/// One attached file: its name and size, why it is blocked, or how to save / open it.
fn file_row(ui: &mut Ui, file: &AttachmentView, ask: &mut impl FnMut(ReadIntent)) {
    ui.horizontal_wrapped(|ui| {
        let size = format!("{} KB", file.size.div_ceil(1024));
        match &file.blocked {
            Some(reason) => {
                ui.colored_label(readable(ui, DANGER), format!("⛔ {} ({size})", file.name))
                    .on_hover_text(format!("Không mở trực tiếp: {}.", texts::block_reason(reason)));
            }
            None => {
                ui.label(format!("📎 {} ({size})", file.name));
            }
        }
        if ui.small_button("Lưu…").on_hover_text("Lưu kèm Mark-of-the-Web").clicked() {
            ask(ReadIntent::SaveFile { index: file.index });
        }
        if let Some(app) = file.suite_app
            && ui.small_button(format!("Mở bằng {}", app.name())).clicked()
        {
            ask(ReadIntent::OpenFile { index: file.index });
        }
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
            let level = if matches!(w, PhishingWarning::ExternalSender { .. }) { BandLevel::Caution } else { BandLevel::Danger };
            (level, texts::phishing(w))
        }));
        lines.extend(view.auth_warnings.iter().map(|w| (BandLevel::Danger, texts::auth(w))));
        lines.extend(view.problems.iter().map(|p| (BandLevel::Caution, texts::error(p))));
        for s in &view.signatures {
            let (level, text) = texts::signature(s.protocol, &s.report, s.signer.as_deref());
            lines.push((level, text));
        }
        if view.decrypted {
            lines.push((BandLevel::Trusted, "🔓 Thư đã được giải mã trên máy này: mọi nội dung từ Internet bị chặn.".into()));
        }
        lines.sort_by_key(|l| std::cmp::Reverse(l.0));
        let level = lines.first().map_or(BandLevel::Trusted, |l| l.0);
        Self { level, lines }
    }
}

fn level_color(ui: &Ui, level: BandLevel) -> Color32 {
    readable(
        ui,
        match level {
            BandLevel::Danger => DANGER,
            BandLevel::Caution => CAUTION,
            BandLevel::Trusted => TRUSTED,
        },
    )
}

fn security_band(ui: &mut Ui, band: &SecurityBand) {
    if band.lines.is_empty() {
        return;
    }
    let color = level_color(ui, band.level);
    let title = match band.level {
        BandLevel::Danger => "⛔ Cảnh báo bảo mật",
        BandLevel::Caution => "⚠ Lưu ý",
        BandLevel::Trusted => "🛡 Bảo mật",
    };
    let fill = if ui.visuals().dark_mode { color.gamma_multiply(0.18) } else { color.gamma_multiply(0.12) };
    egui::Frame::new()
        .fill(fill)
        .stroke(egui::Stroke::new(1.5, color))
        .inner_margin(6.0)
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).color(color).strong());
            for (level, text) in &band.lines {
                let line = level_color(ui, *level);
                ui.add(egui::Label::new(RichText::new(format!("• {text}")).color(line)).wrap());
            }
        });
    ui.add_space(3.0);
}

fn count_blocked_images(blocks: &[DisplayBlock]) -> usize {
    blocks
        .iter()
        .map(|b| match b {
            DisplayBlock::Image(img) => usize::from(img.state == ImageState::Blocked && matches!(img.source, ImageSource::Remote { .. })),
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
            egui::Frame::new().inner_margin(egui::Margin { left: 10, ..Default::default() }).stroke(egui::Stroke::new(1.0, Color32::GRAY)).show(ui, |ui| {
                for b in blocks {
                    clicked = clicked.take().or_else(|| draw_block(ui, b));
                }
            });
        }
        DisplayBlock::Preformatted { text } => {
            ui.label(RichText::new(text).monospace());
        }
        DisplayBlock::Table { rows } => clicked = table(ui, rows),
        DisplayBlock::Image(img) => {
            let alt = img.alt.clone().unwrap_or_else(|| "ảnh".into());
            let text = match (&img.source, img.state) {
                (ImageSource::Remote { .. }, ImageState::Blocked) => format!("[🛡 {alt} — ảnh từ Internet đã bị chặn]"),
                (ImageSource::Remote { url }, ImageState::RemoteAllowed) => format!("[🖼 {alt} — {url}]"),
                (_, ImageState::Rejected) => format!("[⛔ {alt} — ảnh bị từ chối]"),
                _ => format!("[🖼 {alt}]"),
            };
            ui.label(RichText::new(text).weak().italics());
        }
        DisplayBlock::Rule => {
            ui.separator();
        }
        DisplayBlock::PartBoundary { decrypted, .. } => {
            ui.separator();
            if *decrypted {
                ui.label(RichText::new("🔓 Phần được giải mã").weak());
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
            DisplayBlock::Table { rows } => rows.iter().map(|r| r.iter().map(|c| cell_chars(c)).sum::<usize>()).max().unwrap_or(0),
            _ => 8,
        })
        .max()
        .unwrap_or(0)
}

/// Column widths: each column wants its longest cell (bounded, so one long cell does not
/// starve the others); together they take at most `available`, shared in proportion.
#[must_use]
pub(crate) fn column_widths(wanted_chars: &[usize], available: f32) -> Vec<f32> {
    let wants: Vec<f32> =
        wanted_chars.iter().map(|&c| f32::from(u16::try_from(c.clamp(4, 60)).unwrap_or(60)) * CHAR_WIDTH + 2.0 * CELL_PAD).collect();
    let natural: f32 = wants.iter().sum();
    if natural <= 0.0 {
        return Vec::new();
    }
    // A little more than the content needs, within the pane.
    let total = (natural * 1.25).min(available.max(120.0));
    let min = (4.0 * CHAR_WIDTH + 2.0 * CELL_PAD).min(total / f32::from(u16::try_from(wants.len()).unwrap_or(u16::MAX)));
    wants.iter().map(|w| (w / natural * total).max(min)).collect()
}

/// A table across the reading pane: columns sized from their content, padded cells, a light
/// grid and alternate row shading; returns a clicked link.
fn table(ui: &mut Ui, rows: &[Vec<Vec<DisplayBlock>>]) -> Option<String> {
    let columns = rows.iter().map(Vec::len).max().unwrap_or(0);
    if columns == 0 {
        return None;
    }
    let wanted: Vec<usize> =
        (0..columns).map(|c| rows.iter().filter_map(|r| r.get(c)).map(|cell| cell_chars(cell)).max().unwrap_or(0)).collect();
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
                let cell = egui::Rect::from_min_size(egui::pos2(x, row_rect.top()), egui::vec2(*width, row_rect.height()));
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
        let widths = column_widths(&["Yêu cầu mật khẩu".chars().count(), "Tệp nén có mật khẩu, gửi mật khẩu qua kênh khác".chars().count()], 1200.0);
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
