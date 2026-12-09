//! Vietnamese wording of the engine's structured values (errors, warnings, dates). The engine
//! speaks codes; only the frontend chooses words.

use vietmail_core_types::{AttachmentBlockReason, AuthWarning, ErrorCode, PhishingWarning, UtcTimestamp};

/// Vietnam has one time zone without daylight saving (UTC+7). The demo shows every date in it.
pub const ICT_OFFSET_MINUTES: i64 = 7 * 60;

/// `dd/mm/yyyy hh:mm` in Vietnam time.
#[must_use]
pub fn date_time(at: UtcTimestamp) -> String {
    let c = at.saturating_add_millis(ICT_OFFSET_MINUTES * 60_000).to_civil();
    format!("{:02}/{:02}/{} {:02}:{:02}", c.day, c.month, c.year, c.hour, c.minute)
}

/// Short form for lists: `hh:mm` today, else `dd/mm`.
#[must_use]
pub fn short_date(at: UtcTimestamp, now: UtcTimestamp) -> String {
    let shift = ICT_OFFSET_MINUTES * 60_000;
    let c = at.saturating_add_millis(shift).to_civil();
    let today = now.saturating_add_millis(shift).to_civil();
    if (c.year, c.month, c.day) == (today.year, today.month, today.day) {
        format!("{:02}:{:02}", c.hour, c.minute)
    } else {
        format!("{:02}/{:02}", c.day, c.month)
    }
}

/// The user-facing sentence for an engine error.
#[must_use]
pub fn error(e: &ErrorCode) -> String {
    match e {
        ErrorCode::StoreLocked => "Dữ liệu đang được một tiến trình VietMail khác sử dụng.".into(),
        ErrorCode::AuthRequired { .. } => "Máy chủ từ chối đăng nhập: kiểm tra tên đăng nhập / mật khẩu ứng dụng.".into(),
        ErrorCode::NetworkUnavailable => "Không kết nối được mạng hoặc máy chủ.".into(),
        ErrorCode::TlsHandshakeFailed { .. } => "Kết nối bảo mật TLS thất bại.".into(),
        ErrorCode::StarttlsRefused => "Máy chủ không hỗ trợ STARTTLS: VietMail không gửi mật khẩu qua kết nối thường.".into(),
        ErrorCode::SmtpAuthDisabledByTenant => "Tổ chức đã tắt đăng nhập SMTP cho tài khoản này.".into(),
        ErrorCode::CapabilityMissing { capability } => format!("Chưa có dịch vụ cần thiết: {}.", code(capability)),
        ErrorCode::PermissionDenied { .. } => "Bạn không có quyền thao tác trong thư mục này.".into(),
        ErrorCode::SystemFolderProtected { .. } => "Không thể xóa thư mục hệ thống.".into(),
        ErrorCode::DangerousAttachmentBlocked { reason } => format!("Đã chặn tệp nguy hiểm: {}.", block_reason(reason)),
        ErrorCode::UnsubscribeUnavailable { .. } => "Không thể hủy đăng ký cho thư này.".into(),
        ErrorCode::PossibleMissingAttachment { matched_phrase } => {
            format!("Thư nhắc tới tệp đính kèm (\"{matched_phrase}\") nhưng chưa có tệp nào.")
        }
        ErrorCode::InvalidInput { field } => format!("Dữ liệu chưa hợp lệ: {}.", code(field)),
        ErrorCode::LimitExceeded { limit } => format!("Vượt giới hạn: {}.", code(limit)),
        ErrorCode::EngineShutDown => "Engine đã dừng.".into(),
        other => format!("Lỗi: {}", code(other)),
    }
}

/// Why an attachment is blocked.
#[must_use]
pub fn block_reason(reason: &AttachmentBlockReason) -> String {
    match reason {
        AttachmentBlockReason::DangerousExtension { extension } => format!("đuôi .{extension} có thể chạy mã"),
        AttachmentBlockReason::DoubleExtension { extension } => format!("đuôi kép giả dạng, đuôi thật là .{extension}"),
        AttachmentBlockReason::ExecutableContent => "nội dung là chương trình chạy được".into(),
        AttachmentBlockReason::ArchiveContainsExecutable { entry_extension } => {
            format!("tệp nén chứa tệp .{entry_extension}")
        }
        AttachmentBlockReason::PasswordProtectedArchive => "tệp nén có mật khẩu, không kiểm tra được".into(),
    }
}

/// A sender or link warning.
#[must_use]
pub fn phishing(w: &PhishingWarning) -> String {
    match w {
        PhishingWarning::ExternalSender { sender_domain } => {
            format!("Người gửi bên ngoài tổ chức ({sender_domain}). Cẩn trọng với liên kết và tệp đính kèm.")
        }
        PhishingWarning::HomographDomain { actual_ascii, resembles } => {
            format!("Tên miền giả mạo: \"{actual_ascii}\" trông giống \"{resembles}\" nhưng là tên miền khác.")
        }
        PhishingWarning::DisplayNameAddressMismatch { shown, actual } => {
            format!("Tên hiển thị ghi \"{shown}\" nhưng địa chỉ gửi thật là \"{actual}\".")
        }
        PhishingWarning::LinkDomainMismatch { shown_domain, actual_domain } => {
            format!("Liên kết ghi \"{shown_domain}\" nhưng thực tế dẫn tới \"{actual_domain}\".")
        }
        other => code(other),
    }
}

/// A failed SPF / DMARC verdict.
#[must_use]
pub fn auth(w: &AuthWarning) -> String {
    match w {
        AuthWarning::DmarcFail => "Thư không vượt qua kiểm tra DMARC của máy chủ.".into(),
        AuthWarning::SpfFail => "Thư không vượt qua kiểm tra SPF của máy chủ.".into(),
        other => code(other),
    }
}

/// A value's wire code (`{"kind":"…"}` → its JSON), for anything without wording yet.
fn code<V: serde::Serialize>(v: &V) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_shown_in_vietnam_time() {
        // 2026-12-08 17:30 UTC = 2026-12-09 00:30 ICT.
        let at = UtcTimestamp::from_millis(1_796_751_000_000);
        assert_eq!(date_time(at), "09/12/2026 00:30");
        assert_eq!(short_date(at, at), "00:30");
        assert_eq!(short_date(at, at.saturating_add_millis(86_400_000)), "09/12");
    }
}
