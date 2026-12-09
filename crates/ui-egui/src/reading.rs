//! The reading pane: one message's header, security banners, a meeting invitation card, safe
//! display blocks and files (save, or open in a VietSoft Suite application).
//!
//! Only the engine's display tree is drawn (never the mail's HTML): text, links, lists, quotes,
//! tables and image placeholders. A remote image is never fetched by the demo, even when the
//! engine allows it; it is named instead.

use eframe::egui::{self, Color32, RichText, Ui};
use vietmail_core_types::{
    DisplayBlock, EmailAddress, ImageSource, ImageState, Inline, ItipMethod, Keyword, MessageId, RsvpResponse, UtcTimestamp,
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
}

const DANGER: Color32 = Color32::from_rgb(190, 40, 40);
const CAUTION: Color32 = Color32::from_rgb(180, 110, 0);

/// Draws one message; returns the user's request, with the message it concerns.
pub fn message(
    ui: &mut Ui,
    summary: &MessageSummary,
    view: Option<&Result<MessageView, String>>,
    files: Option<&Vec<AttachmentView>>,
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
            ui.colored_label(DANGER, "⚑");
        }
    });
    if !summary.to.is_empty() {
        ui.label(RichText::new(format!("Đến: {}", summary.to)).weak());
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
        if ui.button("🖨 In / xuất HTML").clicked() {
            ask(ReadIntent::Print);
        }
    });
    ui.separator();

    match view {
        None => {
            ui.spinner();
        }
        Some(Err(e)) => {
            ui.colored_label(DANGER, e);
        }
        Some(Ok(view)) => {
            for w in &view.warnings {
                banner(ui, DANGER, &texts::phishing(w));
            }
            for w in &view.auth_warnings {
                banner(ui, DANGER, &texts::auth(w));
            }
            for p in &view.problems {
                banner(ui, CAUTION, &texts::error(p));
            }
            for s in &view.signatures {
                let who = s.signer.clone().unwrap_or_default();
                banner(ui, Color32::from_rgb(30, 120, 60), &format!("Chữ ký số {:?}: {who} — {:?}", s.protocol, s.report));
            }
            if view.decrypted {
                banner(ui, Color32::from_rgb(30, 90, 160), "Thư đã được giải mã: nội dung bên ngoài bị chặn hoàn toàn.");
            }
            let blocked = count_blocked_images(&view.blocks);
            if blocked > 0 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(format!("🛡 Đã chặn {blocked} ảnh từ Internet để bảo vệ quyền riêng tư.")).color(CAUTION));
                    if !view.decrypted && ui.small_button("Luôn hiện ảnh từ người gửi này").clicked() {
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
                                ui.colored_label(DANGER, format!("⛔ {name}"))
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

/// One attached file: its name and size, why it is blocked, or how to save / open it.
fn file_row(ui: &mut Ui, file: &AttachmentView, ask: &mut impl FnMut(ReadIntent)) {
    ui.horizontal_wrapped(|ui| {
        let size = format!("{} KB", file.size.div_ceil(1024));
        match &file.blocked {
            Some(reason) => {
                ui.colored_label(DANGER, format!("⛔ {} ({size})", file.name))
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

fn banner(ui: &mut Ui, color: Color32, text: &str) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0, color))
        .inner_margin(6.0)
        .corner_radius(4.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.add(egui::Label::new(RichText::new(text).color(color).strong()).wrap());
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
        DisplayBlock::Table { rows } => {
            egui::Grid::new(ui.next_auto_id()).striped(true).show(ui, |ui| {
                for row in rows {
                    for cell in row {
                        ui.vertical(|ui| {
                            for b in cell {
                                clicked = clicked.take().or_else(|| draw_block(ui, b));
                            }
                        });
                    }
                    ui.end_row();
                }
            });
        }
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
