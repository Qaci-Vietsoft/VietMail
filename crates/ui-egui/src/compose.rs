//! The compose window: a draft's fields, attachments, save / send / discard.
//!
//! The window edits a copy of the draft's content; the engine sees it on save or send
//! ([`Command::UpdateDraft`]), so every rule (signature, missing-attachment reminder, outbox)
//! stays the engine's.

use vietmail_core_types::{AccountId, DraftId, EmailAddress};
use vietmail_engine::{Draft, DraftAttachment, DraftContent};

/// What the user asked of the compose window this frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposeIntent {
    Save,
    /// `acknowledge`: send even though the text mentions a missing attachment.
    Send { acknowledge: bool },
    Discard,
    AttachFiles,
    CheckSalutation,
}

/// An open draft.
pub struct Compose {
    pub account: AccountId,
    pub draft: DraftId,
    pub from: String,
    pub to: String,
    pub cc: String,
    pub bcc: String,
    pub subject: String,
    pub text: String,
    /// Kept as the engine made it (rich drafts keep their HTML; the demo edits the text).
    base: DraftContent,
    pub attachments: Vec<DraftAttachment>,
    /// The engine's reminder, waiting for the user's answer.
    pub reminder: Option<String>,
    pub hint: Option<String>,
    pub busy: bool,
    pub by_agent: bool,
}

impl Compose {
    #[must_use]
    pub fn from_draft(draft: &Draft) -> Self {
        let c = &draft.content;
        Self {
            account: draft.account,
            draft: draft.id,
            from: draft.from.addr.clone(),
            to: join(&c.to),
            cc: join(&c.cc),
            bcc: join(&c.bcc),
            subject: c.subject.clone(),
            text: c.text.clone(),
            base: c.clone(),
            attachments: c.attachments.clone(),
            reminder: None,
            hint: None,
            busy: false,
            by_agent: draft.created_by_agent,
        }
    }

    /// The content to save: the fields edited here over what the engine gave.
    #[must_use]
    pub fn content(&self) -> DraftContent {
        let mut c = self.base.clone();
        c.to = split(&self.to);
        c.cc = split(&self.cc);
        c.bcc = split(&self.bcc);
        c.subject.clone_from(&self.subject);
        // The plain text is what the user edits; a rich body would no longer match it.
        if c.text != self.text {
            c.html = None;
        }
        c.text.clone_from(&self.text);
        c.attachments.clone_from(&self.attachments);
        c
    }

    /// Draws the window; returns what the user asked for.
    pub fn show(&mut self, ctx: &eframe::egui::Context, open: &mut bool) -> Option<ComposeIntent> {
        use eframe::egui::{self, RichText, TextEdit};
        let mut intent = None;
        egui::Window::new("Soạn thư").open(open).default_size([640.0, 520.0]).resizable(true).show(ctx, |ui| {
            egui::Grid::new("compose-fields").num_columns(2).spacing([8.0, 6.0]).show(ui, |ui| {
                ui.label("Từ");
                ui.label(&self.from);
                ui.end_row();
                for (label, value) in [("Đến", &mut self.to), ("Cc", &mut self.cc), ("Bcc", &mut self.bcc)] {
                    ui.label(label);
                    ui.add(TextEdit::singleline(value).hint_text("địa chỉ, cách nhau bằng dấu phẩy").desired_width(f32::INFINITY));
                    ui.end_row();
                }
                ui.label("Tiêu đề");
                ui.add(TextEdit::singleline(&mut self.subject).desired_width(f32::INFINITY));
                ui.end_row();
            });
            if self.by_agent {
                ui.colored_label(egui::Color32::from_rgb(150, 90, 0), "Bản nháp do trợ lý AI tạo: hãy đọc kỹ trước khi gửi.");
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if ui.button("📎 Đính kèm tệp").clicked() {
                    intent = Some(ComposeIntent::AttachFiles);
                }
                let mut remove = None;
                for (i, a) in self.attachments.iter().enumerate() {
                    if ui.button(format!("{} ✕", a.filename)).on_hover_text("Bỏ tệp này").clicked() {
                        remove = Some(i);
                    }
                }
                if let Some(i) = remove {
                    self.attachments.remove(i);
                }
            });
            ui.add_space(4.0);
            let body_height = (ui.available_height() - 70.0).max(120.0);
            egui::ScrollArea::vertical().max_height(body_height).show(ui, |ui| {
                ui.add(TextEdit::multiline(&mut self.text).desired_width(f32::INFINITY).desired_rows(14));
            });
            if let Some(reminder) = self.reminder.clone() {
                ui.colored_label(egui::Color32::from_rgb(170, 90, 0), RichText::new(reminder).strong());
                ui.horizontal(|ui| {
                    if ui.button("Vẫn gửi không có tệp").clicked() {
                        intent = Some(ComposeIntent::Send { acknowledge: true });
                    }
                    if ui.button("Quay lại đính kèm").clicked() {
                        self.reminder = None;
                    }
                });
            }
            if let Some(hint) = &self.hint {
                ui.label(RichText::new(hint).italics());
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.busy, |ui| {
                    if ui.button(RichText::new("Gửi").strong()).clicked() {
                        intent = Some(ComposeIntent::Send { acknowledge: false });
                    }
                    if ui.button("Lưu nháp").clicked() {
                        intent = Some(ComposeIntent::Save);
                    }
                    if ui.button("Kiểm tra lời chào").clicked() {
                        intent = Some(ComposeIntent::CheckSalutation);
                    }
                    if ui.button("Hủy bản nháp").clicked() {
                        intent = Some(ComposeIntent::Discard);
                    }
                });
                if self.busy {
                    ui.spinner();
                }
            });
        });
        intent
    }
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
}
