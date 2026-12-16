//! "Mẫu cho sinh viên": the quick-fill form shown when a student template is picked, and the
//! question asked on Gửi while the message still holds a `[Label]` placeholder of one.
//!
//! The engine fills the template ([`DraftKind::StudentTemplate`]); a field left empty shows as
//! `[Label]` ([`vietmail_model::unfilled_placeholders`] finds those again before sending).

use std::collections::BTreeMap;

use eframe::egui::{self, RichText};
use vietmail_engine::{DraftKind, TemplateInfo};

use crate::icons::Icon;
use crate::theme::Tone;
use crate::widgets::{self, Kind};

pub const CREATE: &str = "Tạo thư";
pub const SKIP: &str = "Bỏ qua";
pub const SEND_ANYWAY: &str = "Vẫn gửi";
pub const BACK_TO_EDIT: &str = "Quay lại sửa";
const FORM_NOTE: &str = "Điền nhanh các thông tin dưới đây. Ô để trống sẽ hiện trong thư dạng [Tên ô] để bạn sửa sau.";

/// "Thư còn chỗ chưa điền: [Họ và tên], …. Vẫn gửi?"
#[must_use]
pub fn unfilled_question(placeholders: &[String]) -> String {
    format!("Thư còn chỗ chưa điền: {}. Vẫn gửi?", placeholders.join(", "))
}

/// The form's answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormAnswer {
    /// "Tạo thư" or "Bỏ qua": open this draft.
    Open(DraftKind),
    /// The window was closed: nothing opens.
    Cancel,
}

/// The quick-fill form of one student template.
#[derive(Debug, Clone)]
pub struct TemplateForm {
    template: TemplateInfo,
    /// One value per field, in the template's order (defaults filled in).
    values: Vec<String>,
}

impl TemplateForm {
    #[must_use]
    pub fn new(template: &TemplateInfo) -> Self {
        let values = template.fields.iter().map(|f| f.default.clone().unwrap_or_default()).collect();
        Self { template: template.clone(), values }
    }

    /// Sets a field's value by id (the user typing, or a test).
    pub fn set(&mut self, id: &str, value: &str) {
        let at = self.template.fields.iter().position(|f| f.id == id);
        if let Some(slot) = at.and_then(|i| self.values.get_mut(i)) {
            value.clone_into(slot);
        }
    }

    /// The draft "Tạo thư" opens: the non-blank values typed.
    #[must_use]
    pub fn filled(&self) -> DraftKind {
        let fields: BTreeMap<String, String> = self
            .template
            .fields
            .iter()
            .zip(&self.values)
            .filter(|(_, v)| !v.trim().is_empty())
            .map(|(f, v)| (f.id.clone(), v.trim().to_owned()))
            .collect();
        DraftKind::StudentTemplate { template: self.template.id.clone(), fields }
    }

    /// The draft "Bỏ qua" opens: the template as it is.
    #[must_use]
    pub fn skipped(&self) -> DraftKind {
        DraftKind::StudentTemplate { template: self.template.id.clone(), fields: BTreeMap::new() }
    }

    /// Draws the form as a window; `Some` once the user answered.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<FormAnswer> {
        let mut answer = None;
        let mut open = true;
        let screen = ctx.content_rect();
        egui::Window::new(self.template.name.clone())
            .id(egui::Id::unique("student-template-form"))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .constrain_to(screen.shrink(8.0))
            .max_width((screen.width() - 24.0).clamp(280.0, 460.0))
            .show(ctx, |ui| answer = self.ui(ui));
        if !open {
            return Some(FormAnswer::Cancel);
        }
        answer
    }

    /// The form's content (labels, boxes, "Tạo thư" and "Bỏ qua").
    pub fn ui(&mut self, ui: &mut egui::Ui) -> Option<FormAnswer> {
        let mut answer = None;
        ui.add(egui::Label::new(RichText::new(FORM_NOTE).small().weak()).wrap());
        ui.add_space(6.0);
        egui::Grid::new("student-template-fields").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            for (field, value) in self.template.fields.iter().zip(&mut self.values) {
                ui.label(&field.label);
                ui.add(egui::TextEdit::singleline(value).desired_width(240.0));
                ui.end_row();
            }
        });
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            if widgets::button(ui, Kind::Primary, Some(Icon::Pen), CREATE, 32.0).clicked() {
                answer = Some(FormAnswer::Open(self.filled()));
            }
            if widgets::button(ui, Kind::Secondary, None, SKIP, 32.0).clicked() {
                answer = Some(FormAnswer::Open(self.skipped()));
            }
        });
        answer
    }
}

/// The question on Gửi while placeholders are left: `Some(true)` "Vẫn gửi", `Some(false)` "Quay
/// lại sửa". `focus` gives "Quay lại sửa" the keyboard focus (the first frame it shows), so Enter
/// goes back rather than sending.
pub fn unfilled_banner(ui: &mut egui::Ui, placeholders: &[String], focus: bool) -> Option<bool> {
    let mut answer = None;
    widgets::banner(ui, Tone::Wait, Some(Icon::Alert), |ui| {
        ui.add(egui::Label::new(RichText::new(unfilled_question(placeholders)).strong()).wrap());
        ui.horizontal(|ui| {
            let back = widgets::button(ui, Kind::Primary, None, BACK_TO_EDIT, 30.0);
            if focus {
                back.request_focus();
            }
            if back.clicked() {
                answer = Some(false);
            }
            if widgets::button(ui, Kind::Secondary, None, SEND_ANYWAY, 30.0).clicked() {
                answer = Some(true);
            }
        });
    });
    answer
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;
    use crate::theme;
    use vietmail_engine::TemplateFieldInfo;

    fn template() -> TemplateInfo {
        let field = |id: &str, label: &str, default: Option<&str>| TemplateFieldInfo {
            id: id.into(),
            label: label.into(),
            default: default.map(str::to_owned),
        };
        TemplateInfo {
            id: "xin-phep-nghi".into(),
            name: "Xin phép nghỉ học".into(),
            fields: vec![
                field("xung_ho", "Xưng hô người nhận", Some("Thầy/Cô")),
                field("ho_ten", "Họ và tên", None),
                field("ma_sv", "Mã số sinh viên", None),
            ],
        }
    }

    /// Runs one frame of `draw` with `events`; returns what it answered and the texts drawn.
    fn frame<T>(
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        mut draw: impl FnMut(&mut egui::Ui) -> T,
    ) -> (T, Vec<(String, egui::Rect)>) {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(600.0, 500.0))),
            events,
            ..Default::default()
        };
        let mut result = None;
        let mut out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| result = Some(draw(ui)));
        });
        out.textures_delta.clear();
        let texts = out
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
                _ => None,
            })
            .collect();
        (result.unwrap(), texts)
    }

    /// Clicks the button labelled `label`; returns what `draw` answered on the release frame.
    fn click<T>(ctx: &egui::Context, label: &str, mut draw: impl FnMut(&mut egui::Ui) -> T) -> T {
        let (_, texts) = frame(ctx, Vec::new(), &mut draw);
        let at = texts.iter().find(|(t, _)| t == label).unwrap_or_else(|| panic!("no {label} in {texts:?}")).1.center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = frame(ctx, vec![egui::Event::PointerMoved(at)], &mut draw);
        let _ = frame(ctx, vec![button(true)], &mut draw);
        frame(ctx, vec![button(false)], &mut draw).0
    }

    #[test]
    fn the_form_shows_every_field_with_its_vietnamese_label_and_defaults() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let mut form = TemplateForm::new(&template());
        let (answer, texts) = frame(&ctx, Vec::new(), |ui| form.ui(ui));
        assert_eq!(answer, None);
        for label in ["Xưng hô người nhận", "Họ và tên", "Mã số sinh viên", CREATE, SKIP] {
            assert!(texts.iter().any(|(t, _)| t == label), "{label} shown");
        }
        assert!(texts.iter().any(|(t, _)| t == "Thầy/Cô"), "default filled in");
    }

    #[test]
    fn create_fills_the_typed_fields_and_skip_opens_the_template_as_it_is() {
        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let mut form = TemplateForm::new(&template());
        form.set("ho_ten", "  Nguyễn Văn An ");
        let answer = click(&ctx, CREATE, |ui| form.ui(ui));
        let Some(FormAnswer::Open(DraftKind::StudentTemplate { template: id, fields })) = answer else {
            panic!("{answer:?}")
        };
        assert_eq!(id, "xin-phep-nghi");
        let fields: Vec<_> = fields.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(fields, [("ho_ten", "Nguyễn Văn An"), ("xung_ho", "Thầy/Cô")], "blank ma_sv left out");

        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let mut form = TemplateForm::new(&template());
        form.set("ho_ten", "Nguyễn Văn An");
        let answer = click(&ctx, SKIP, |ui| form.ui(ui));
        assert_eq!(answer, Some(FormAnswer::Open(form.skipped())));
        assert!(matches!(form.skipped(), DraftKind::StudentTemplate { fields, .. } if fields.is_empty()));
    }

    #[test]
    fn the_unfilled_question_names_the_placeholders_and_enter_goes_back() {
        let left = vec!["[Họ và tên]".to_owned(), "[Mã số sinh viên]".to_owned()];
        assert_eq!(unfilled_question(&left), "Thư còn chỗ chưa điền: [Họ và tên], [Mã số sinh viên]. Vẫn gửi?");

        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        let (answer, texts) = frame(&ctx, Vec::new(), |ui| unfilled_banner(ui, &left, true));
        assert_eq!(answer, None);
        assert!(texts.iter().any(|(t, _)| t == BACK_TO_EDIT) && texts.iter().any(|(t, _)| t == SEND_ANYWAY));
        // "Quay lại sửa" holds the focus: Enter answers "go back", never "send".
        let enter = |pressed| egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let (pressed, _) = frame(&ctx, vec![enter(true)], |ui| unfilled_banner(ui, &left, false));
        let (released, _) = frame(&ctx, vec![enter(false)], |ui| unfilled_banner(ui, &left, false));
        assert_eq!(pressed.or(released), Some(false));

        let ctx = egui::Context::default();
        theme::install(&ctx, false);
        assert_eq!(click(&ctx, SEND_ANYWAY, |ui| unfilled_banner(ui, &left, false)), Some(true));
    }
}
