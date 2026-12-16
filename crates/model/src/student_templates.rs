//! The built-in pack of Vietnamese student e-mail templates (compose-automation spec).
//!
//! Static data: a template is never modified, a draft gets a rendered copy. Each one follows
//! the standard structure `Kính gửi …` / `Em là …` / `Trân trọng` and offers quick-fill fields
//! written `{field}` in its subject and body; a field left empty shows as `[Label]`.

use std::collections::BTreeMap;

use vietmail_core_types::{ErrorCode, InputField};

/// A quick-fill field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TemplateField {
    pub id: &'static str,
    pub label: &'static str,
    /// Used when the user gives no value.
    pub default: Option<&'static str>,
}

/// A built-in template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StudentTemplate {
    /// Stable id (`xin-phep-nghi`, `hoi-diem`, `xin-xac-nhan`, `nop-bai-gui-tai-lieu`).
    pub id: &'static str,
    pub name: &'static str,
    pub subject: &'static str,
    pub body: &'static str,
    pub fields: &'static [TemplateField],
}

const fn field(id: &'static str, label: &'static str) -> TemplateField {
    TemplateField { id, label, default: None }
}

const XUNG_HO: TemplateField = TemplateField { id: "xung_ho", label: "Xưng hô người nhận", default: Some("Thầy/Cô") };
const TEN_GIANG_VIEN: TemplateField = field("ten_giang_vien", "Tên giảng viên");
const HO_TEN: TemplateField = field("ho_ten", "Họ và tên");
const MA_SV: TemplateField = field("ma_sv", "Mã số sinh viên");
const LOP: TemplateField = field("lop", "Lớp");
const MON_HOC: TemplateField = field("mon_hoc", "Môn học");

/// The pack, in display order.
pub const STUDENT_TEMPLATES: &[StudentTemplate] = &[
    StudentTemplate {
        id: "xin-phep-nghi",
        name: "Xin phép nghỉ học",
        subject: "[{mon_hoc}] Xin phép nghỉ học ngày {ngay} - {ho_ten} - {ma_sv}",
        body: "Kính gửi {xung_ho} {ten_giang_vien},\n\n\
               Em là {ho_ten}, sinh viên lớp {lop}, mã số sinh viên {ma_sv}.\n\n\
               Em xin phép {xung_ho} cho em được nghỉ buổi học môn {mon_hoc} ngày {ngay} vì lý do: {ly_do}.\n\
               Em sẽ chủ động học bù nội dung buổi học và hoàn thành đầy đủ các bài tập được giao.\n\n\
               Em xin chân thành cảm ơn {xung_ho}.\n\n\
               Trân trọng,\n\
               {ho_ten}\n",
        fields: &[
            XUNG_HO,
            TEN_GIANG_VIEN,
            HO_TEN,
            MA_SV,
            LOP,
            MON_HOC,
            field("ngay", "Ngày nghỉ"),
            field("ly_do", "Lý do"),
        ],
    },
    StudentTemplate {
        id: "hoi-diem",
        name: "Hỏi điểm / xin phúc khảo",
        subject: "[{mon_hoc}] Xin phép hỏi về điểm {dau_diem} - {ho_ten} - {ma_sv}",
        body: "Kính gửi {xung_ho} {ten_giang_vien},\n\n\
               Em là {ho_ten}, sinh viên lớp {lop}, mã số sinh viên {ma_sv}.\n\n\
               Em xin phép hỏi {xung_ho} về điểm {dau_diem} môn {mon_hoc} của em. \
               Theo kết quả đã công bố, điểm của em là {diem}. {thac_mac}\n\
               Em kính mong {xung_ho} xem xét giúp em, hoặc hướng dẫn em thủ tục phúc khảo nếu cần.\n\n\
               Em xin chân thành cảm ơn {xung_ho} đã dành thời gian đọc thư.\n\n\
               Trân trọng,\n\
               {ho_ten}\n",
        fields: &[
            XUNG_HO,
            TEN_GIANG_VIEN,
            HO_TEN,
            MA_SV,
            LOP,
            MON_HOC,
            field("dau_diem", "Đầu điểm (giữa kỳ, cuối kỳ…)"),
            field("diem", "Điểm đã công bố"),
            field("thac_mac", "Nội dung thắc mắc"),
        ],
    },
    StudentTemplate {
        id: "xin-xac-nhan",
        name: "Xin giấy xác nhận",
        subject: "Xin giấy xác nhận {loai_xac_nhan} - {ho_ten} - {ma_sv}",
        body: "Kính gửi {noi_nhan},\n\n\
               Em là {ho_ten}, sinh viên lớp {lop}, mã số sinh viên {ma_sv}.\n\n\
               Em xin phép được cấp giấy xác nhận {loai_xac_nhan} để {muc_dich}.\n\
               Em sẵn sàng bổ sung giấy tờ theo hướng dẫn của {noi_nhan}.\n\n\
               Em xin chân thành cảm ơn.\n\n\
               Trân trọng,\n\
               {ho_ten}\n",
        fields: &[
            TemplateField { id: "noi_nhan", label: "Nơi nhận", default: Some("Phòng Công tác Sinh viên") },
            HO_TEN,
            MA_SV,
            LOP,
            field("loai_xac_nhan", "Loại giấy xác nhận (sinh viên, vay vốn…)"),
            field("muc_dich", "Mục đích sử dụng"),
        ],
    },
    StudentTemplate {
        id: "nop-bai-gui-tai-lieu",
        name: "Nộp bài / gửi tài liệu",
        subject: "[{mon_hoc}] Nộp {ten_bai} - {ho_ten} - {ma_sv}",
        body: "Kính gửi {xung_ho} {ten_giang_vien},\n\n\
               Em là {ho_ten}, sinh viên lớp {lop}, mã số sinh viên {ma_sv}.\n\n\
               Em xin gửi {xung_ho} {ten_bai} môn {mon_hoc} trong tệp đính kèm.\n\
               Em kính mong {xung_ho} xem xét và góp ý giúp em.\n\n\
               Em xin chân thành cảm ơn {xung_ho}.\n\n\
               Trân trọng,\n\
               {ho_ten}\n",
        fields: &[XUNG_HO, TEN_GIANG_VIEN, HO_TEN, MA_SV, LOP, MON_HOC, field("ten_bai", "Tên bài / tài liệu")],
    },
];

/// The built-in template with this id.
#[must_use]
pub fn student_template(id: &str) -> Option<&'static StudentTemplate> {
    STUDENT_TEMPLATES.iter().find(|t| t.id == id)
}

/// The `[Label]` placeholders of the built-in templates still in `subject` or `body` (a field the
/// user left empty), each once, in the order they first appear. Fields with a default never show
/// as a placeholder and are not looked for.
#[must_use]
pub fn unfilled_placeholders(subject: &str, body: &str) -> Vec<String> {
    let text = format!("{subject}\n{body}");
    let mut found: Vec<(usize, String)> = Vec::new();
    for f in STUDENT_TEMPLATES.iter().flat_map(|t| t.fields).filter(|f| f.default.is_none()) {
        let placeholder = format!("[{}]", f.label);
        if found.iter().any(|(_, p)| *p == placeholder) {
            continue;
        }
        if let Some(at) = text.find(&placeholder) {
            found.push((at, placeholder));
        }
    }
    found.sort_by_key(|(at, _)| *at);
    found.into_iter().map(|(_, p)| p).collect()
}

impl StudentTemplate {
    /// The subject and body with `values` filled in (blank values count as missing).
    ///
    /// # Errors
    /// `invalid_input { draft }` for a value naming no field of this template.
    pub fn render(&self, values: &BTreeMap<String, String>) -> Result<(String, String), ErrorCode> {
        if values.keys().any(|k| !self.fields.iter().any(|f| f.id == k)) {
            return Err(ErrorCode::InvalidInput { field: InputField::Draft });
        }
        Ok((self.fill(self.subject, values), self.fill(self.body, values)))
    }

    /// One pass over `text`: a value is never scanned again for placeholders.
    fn fill(&self, text: &str, values: &BTreeMap<String, String>) -> String {
        let mut out = String::with_capacity(text.len() + 64);
        let mut rest = text;
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let after = &rest[open + 1..];
            let Some(close) = after.find('}') else { break };
            let name = &after[..close];
            match self.fields.iter().find(|f| f.id == name) {
                Some(f) => match values.get(f.id).map(|v| v.trim()).filter(|v| !v.is_empty()) {
                    Some(v) => out.push_str(v),
                    None => match f.default {
                        Some(d) => out.push_str(d),
                        None => {
                            out.push('[');
                            out.push_str(f.label);
                            out.push(']');
                        }
                    },
                },
                None => {
                    out.push('{');
                    out.push_str(name);
                    out.push('}');
                }
            }
            rest = &after[close + 1..];
        }
        out.push_str(rest);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compose::{attachment_mention, missing_salutation_parts};

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn the_pack_has_the_four_student_templates() {
        let ids: Vec<_> = STUDENT_TEMPLATES.iter().map(|t| t.id).collect();
        assert_eq!(ids, ["xin-phep-nghi", "hoi-diem", "xin-xac-nhan", "nop-bai-gui-tai-lieu"]);
    }

    #[test]
    fn every_template_has_the_standard_structure_and_declares_its_fields() {
        for t in STUDENT_TEMPLATES {
            let (subject, body) = t.render(&BTreeMap::new()).unwrap();
            assert!(missing_salutation_parts(&body, "").is_empty(), "{}", t.id);
            for text in [&subject, &body] {
                assert!(!text.contains('{') && !text.contains('}'), "{}: undeclared field in {text}", t.id);
            }
            let mut ids: Vec<_> = t.fields.iter().map(|f| f.id).collect();
            ids.sort_unstable();
            ids.dedup();
            assert_eq!(ids.len(), t.fields.len(), "{}: duplicate field", t.id);
        }
    }

    #[test]
    fn values_defaults_and_labels_fill_the_fields_once() {
        let t = student_template("xin-phep-nghi").unwrap();
        let (subject, body) = t
            .render(&values(&[("ho_ten", "Nguyễn Văn An"), ("ma_sv", "20210001"), ("ten_giang_vien", "{ho_ten}")]))
            .unwrap();
        assert_eq!(subject, "[[Môn học]] Xin phép nghỉ học ngày [Ngày nghỉ] - Nguyễn Văn An - 20210001");
        assert!(body.starts_with("Kính gửi Thầy/Cô {ho_ten},\n\nEm là Nguyễn Văn An, sinh viên lớp [Lớp]"));
        assert!(body.ends_with("Trân trọng,\nNguyễn Văn An\n"));
    }

    #[test]
    fn unfilled_placeholders_are_found_until_every_field_is_filled() {
        let t = student_template("xin-phep-nghi").unwrap();
        let (subject, body) = t.render(&values(&[("ho_ten", "Nguyễn Văn An")])).unwrap();
        assert_eq!(
            unfilled_placeholders(&subject, &body),
            ["[Môn học]", "[Ngày nghỉ]", "[Mã số sinh viên]", "[Tên giảng viên]", "[Lớp]", "[Lý do]"]
        );
        let all: BTreeMap<String, String> = t.fields.iter().map(|f| (f.id.to_owned(), "x".to_owned())).collect();
        let (subject, body) = t.render(&all).unwrap();
        assert!(unfilled_placeholders(&subject, &body).is_empty());
        assert!(unfilled_placeholders("Chào thầy", "Em gửi bài [đính kèm].").is_empty());
    }

    #[test]
    fn unknown_fields_are_refused() {
        let t = student_template("hoi-diem").unwrap();
        assert_eq!(t.render(&values(&[("ngay", "1/1")])), Err(ErrorCode::InvalidInput { field: InputField::Draft }));
        assert!(student_template("khong-co").is_none());
    }

    #[test]
    fn the_submission_template_triggers_the_attachment_reminder() {
        let (subject, body) = student_template("nop-bai-gui-tai-lieu").unwrap().render(&BTreeMap::new()).unwrap();
        assert_eq!(attachment_mention(&subject, &body).as_deref(), Some("đính kèm"));
    }
}
