//! Vietnamese wording of the engine's structured values (errors, warnings, dates). The engine
//! speaks codes; only the frontend chooses words.

use vietmail_core_types::{
    AttachmentBlockReason, AuthWarning, CalendarTime, CryptoAlgorithm, ErrorCode, IoKind, KeyTokenIssue, PhishingWarning, PlatformService,
    RecipientKeyProblem, RequiredCapability, SignatureCoverage, SignatureReport, SignatureStatus, UnverifiableReason, UtcTimestamp,
};
use vietmail_engine::CalendarSync;

/// Vietnam has one time zone without daylight saving (UTC+7). The demo shows every date in it.
pub const ICT_OFFSET_MINUTES: i64 = 7 * 60;

/// Why the blocked-images banner of a message in Thư rác offers no way to show them.
pub const JUNK_IMAGES_BLOCKED: &str = "Thư trong Thư rác luôn bị chặn ảnh để đảm bảo an toàn; chuyển thư ra khỏi Thư rác nếu bạn tin người gửi.";

/// The toast after "In ngay": Windows opened the print page; the user picks the printer there.
pub const PRINT_HANDED_OVER: &str = "Đã mở bản in bằng Windows: chọn máy in và bấm In trong cửa sổ vừa mở.";

/// The toast after answering a meeting invitation. The iMIP reply waits in Hộp thư đi until
/// the outbox sends it, so it is "queued", never "sent", at this point.
#[must_use]
pub fn rsvp_queued(calendar: &CalendarSync) -> (String, bool) {
    const QUEUED: &str = "Đã xếp hàng phản hồi trong Hộp thư đi (sẽ gửi khi có kết nối)";
    match calendar {
        CalendarSync::Synced => (format!("{QUEUED}; đã cập nhật VietCalendar."), false),
        CalendarSync::Missing => (format!("{QUEUED}. Máy chưa có VietCalendar nên lịch chưa được cập nhật."), false),
        CalendarSync::Failed { error } => (format!("{QUEUED}, nhưng VietCalendar báo lỗi: {}", self::error(error)), true),
    }
}

/// A service or server feature by the name users know it by.
#[must_use]
pub fn capability(c: &RequiredCapability) -> String {
    match c {
        RequiredCapability::Sieve => "bộ lọc thư trên máy chủ (Sieve)".into(),
        RequiredCapability::AutoReply => "trả lời tự động trên máy chủ".into(),
        RequiredCapability::DelayedSend => "hẹn giờ gửi trên máy chủ".into(),
        RequiredCapability::CancelSubmission => "hủy thư đã hẹn gửi trên máy chủ".into(),
        RequiredCapability::Sharing => "chia sẻ hộp thư".into(),
        RequiredCapability::Identities => "danh tính gửi thư trên máy chủ".into(),
        RequiredCapability::ConditionalStore => "đồng bộ có điều kiện (CONDSTORE)".into(),
        RequiredCapability::Push => "nhận thư tức thời (push)".into(),
        RequiredCapability::Starttls => "kết nối bảo mật STARTTLS".into(),
        RequiredCapability::AuthMechanism => "cách đăng nhập mà máy chủ yêu cầu".into(),
        RequiredCapability::OneClickUnsubscribe => "dịch vụ hủy đăng ký một chạm".into(),
        RequiredCapability::SpellChecker => "dịch vụ kiểm tra chính tả".into(),
        RequiredCapability::CloudUpload => "dịch vụ tải tệp lên lưu trữ đám mây".into(),
        RequiredCapability::PrintService => "dịch vụ in hệ thống".into(),
        RequiredCapability::CalendarBridge => "VietCalendar".into(),
        RequiredCapability::SuiteAppLauncher => "trình mở ứng dụng VietSoft Suite".into(),
        RequiredCapability::SuiteApp { app } => app.name().into(),
        RequiredCapability::AttachmentWriter => "dịch vụ lưu tệp đính kèm".into(),
        RequiredCapability::AiAssistant => "Trợ lý AI".into(),
        RequiredCapability::SpeechRecognition => "nhận dạng giọng nói của Windows".into(),
        RequiredCapability::TextToSpeech => "giọng đọc của Windows".into(),
    }
}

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

/// An invoice amount as written (`11000000`, `1250000.5`) in Vietnamese notation
/// (`11.000.000`, `1.250.000,5`). Text that is not a plain decimal number is kept as it is.
#[must_use]
pub fn amount(text: &str) -> String {
    let text = text.trim();
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let (sign, digits) = whole.strip_prefix('-').map_or(("", whole), |d| ("-", d));
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit()) {
        return text.to_owned();
    }
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(c);
    }
    let fraction = fraction.trim_end_matches('0');
    if fraction.is_empty() { format!("{sign}{grouped}") } else { format!("{sign}{grouped},{fraction}") }
}

/// `YYYY-MM-DD` as written in an invoice → `dd/mm/yyyy`; anything else is kept as it is.
#[must_use]
pub fn invoice_date(text: &str) -> String {
    let mut parts = text.trim().splitn(3, '-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(y), Some(m), Some(d)) if y.len() == 4 && m.len() == 2 && d.len() == 2 => format!("{d}/{m}/{y}"),
        _ => text.trim().to_owned(),
    }
}

/// `dd/mm/yyyy hh:mm` in Vietnam time → the instant.
#[must_use]
pub fn parse_local_time(text: &str) -> Option<UtcTimestamp> {
    let (date, time) = text.trim().split_once(' ')?;
    let mut d = date.split('/').map(|p| p.trim().parse::<u32>().ok());
    let (day, month, year) = (d.next()??, d.next()??, d.next()??);
    let (hour, minute) = time.trim().split_once(':')?;
    let civil = vietmail_core_types::CivilDateTime {
        year: i64::from(year),
        month,
        day,
        hour: hour.trim().parse().ok()?,
        minute: minute.trim().parse().ok()?,
        second: 0,
    };
    UtcTimestamp::from_civil(civil, i32::try_from(ICT_OFFSET_MINUTES).ok()?)
}

/// A signature in words, with how reassuring it is.
#[must_use]
pub fn signature(protocol: vietmail_engine::SecureProtocol, report: &SignatureReport, signer: Option<&str>) -> (crate::reading::BandLevel, String) {
    use crate::reading::BandLevel;
    let kind = match protocol {
        vietmail_engine::SecureProtocol::Smime => "S/MIME",
        vietmail_engine::SecureProtocol::OpenPgp => "OpenPGP",
    };
    let who = signer.map(|s| format!(" của {s}")).unwrap_or_default();
    let partial = if report.coverage == SignatureCoverage::Partial { " (chỉ một phần thư được ký)" } else { "" };
    let revocation = if report.revocation_checked { "" } else { "; chưa kiểm tra thu hồi chứng thư (ngoại tuyến)" };
    match report.status {
        SignatureStatus::Verified => (BandLevel::Trusted, format!("Chữ ký số {kind}{who} hợp lệ{revocation}.")),
        SignatureStatus::ValidUntrustedSigner => {
            (BandLevel::Caution, format!("Chữ ký số {kind}{who} còn nguyên vẹn nhưng người ký chưa được tin cậy{partial}."))
        }
        SignatureStatus::Tampered => (BandLevel::Danger, format!("Chữ ký số {kind}{who} không khớp: nội dung đã bị sửa sau khi ký.")),
        SignatureStatus::Unverifiable { reason } => {
            let why = match reason {
                UnverifiableReason::WeakAlgorithm => "thuật toán yếu",
                UnverifiableReason::CertificateExpired => "chứng thư đã hết hạn",
                UnverifiableReason::SignerMismatchesFrom => "người ký khác địa chỉ người gửi",
                UnverifiableReason::UntrustedChain => "chứng thư không thuộc tổ chức cấp tin cậy",
                UnverifiableReason::MissingSignerKey => "chưa có khóa của người ký",
                UnverifiableReason::Malformed => "chữ ký hỏng",
            };
            (BandLevel::Caution, format!("Không xác minh được chữ ký số {kind}{who}: {why}."))
        }
    }
}

/// When a meeting starts and ends, in Vietnam time when the instant is known: `10/12/2026
/// 14:00 – 15:00`. All-day dates say so; a time whose zone is unknown keeps the sender's wall
/// clock and names the zone.
#[must_use]
pub fn event_span(start: &CalendarTime, end: Option<&CalendarTime>) -> String {
    let day = |t: &CalendarTime| match t.utc {
        Some(at) => {
            let c = at.saturating_add_millis(ICT_OFFSET_MINUTES * 60_000).to_civil();
            (c.year, c.month, c.day, c.hour, c.minute)
        }
        None => (t.year, t.month, t.day, t.hour, t.minute),
    };
    let (y, mo, d, h, mi) = day(start);
    if start.date_only {
        return format!("{d:02}/{mo:02}/{y} (cả ngày)");
    }
    let mut out = format!("{d:02}/{mo:02}/{y} {h:02}:{mi:02}");
    if let Some(end) = end.filter(|e| !e.date_only) {
        let (ey, emo, ed, eh, emi) = day(end);
        if (ey, emo, ed) == (y, mo, d) {
            out.push_str(&format!(" – {eh:02}:{emi:02}"));
        } else {
            out.push_str(&format!(" – {ed:02}/{emo:02}/{ey} {eh:02}:{emi:02}"));
        }
    }
    match (&start.utc, &start.tzid) {
        (Some(_), _) => out.push_str(" (giờ Việt Nam)"),
        (None, Some(zone)) => out.push_str(&format!(" (giờ {zone}, chưa quy đổi)")),
        (None, None) => out.push_str(" (giờ địa phương)"),
    }
    out
}

/// The user-facing sentence for an engine error.
#[must_use]
pub fn error(e: &ErrorCode) -> String {
    match e {
        ErrorCode::StoreLocked => "Dữ liệu đang được một tiến trình VietMail khác sử dụng.".into(),
        ErrorCode::MicrophonePermissionDenied => "Windows chưa cấp quyền dùng micrô. Kiểm tra quyền micrô trong Cài đặt.".into(),
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SpeechRecognition } => {
            "Windows chưa có bộ nhận dạng giọng nói cho ngôn ngữ này hoặc không tìm thấy micrô.".into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::TextToSpeech } => {
            "Windows chưa có giọng đọc cho ngôn ngữ này.".into()
        }
        ErrorCode::AuthRequired { .. } => "Máy chủ từ chối đăng nhập: kiểm tra tên đăng nhập / mật khẩu ứng dụng.".into(),
        ErrorCode::NetworkUnavailable => "Không kết nối được mạng hoặc máy chủ.".into(),
        ErrorCode::TlsHandshakeFailed { .. } => "Kết nối bảo mật TLS thất bại.".into(),
        ErrorCode::StarttlsRefused => "Máy chủ không hỗ trợ STARTTLS: VietMail không gửi mật khẩu qua kết nối thường.".into(),
        ErrorCode::SmtpAuthDisabledByTenant => "Tổ chức đã tắt đăng nhập SMTP cho tài khoản này.".into(),
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SuiteApp { app } } => {
            format!("Máy chưa cài {}: VietMail không mở tệp bằng ứng dụng khác.", app.name())
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::CalendarBridge } => {
            "Máy chưa có VietCalendar.".into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::AiAssistant } => {
            "Chưa bật Trợ lý AI: chọn nhà cung cấp trong Cài đặt › Trợ lý AI.".into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::PrintService } => {
            "Chưa có dịch vụ in hệ thống trong phiên này: dùng \"Xuất bản in (HTML)\" rồi in từ trình duyệt.".into()
        }
        ErrorCode::PlatformFailure { service } => platform_failure(*service),
        ErrorCode::CryptoToken { issue } => token_issue(*issue).into(),
        ErrorCode::CryptoIdentityMissing => {
            "Chưa có chứng thư / khóa của bạn để ký hoặc mã hóa: nhập tệp .pfx / .p12 trong Cài đặt › Bảo mật, \
             hoặc cắm USB Token chứa chứng thư số."
                .into()
        }
        ErrorCode::CryptoNoDecryptionKey => {
            "Thư được mã hóa cho một chứng thư / khóa không có trên máy này: không giải mã được. \
             Nếu chứng thư nằm trên USB Token, hãy cắm token rồi mở lại thư."
                .into()
        }
        ErrorCode::CryptoDecryptionFailed => {
            "Không giải mã được thư: dữ liệu hỏng hoặc không khớp khóa. VietMail không hiện nội dung chưa được kiểm tra toàn vẹn.".into()
        }
        ErrorCode::CryptoRecipientKey { address, problem: RecipientKeyProblem::Missing } => {
            format!("Chưa có chứng thư / khóa công khai của {address} nên chưa mã hóa được: xin người nhận gửi một thư đã ký trước.")
        }
        ErrorCode::CryptoRecipientKey { address, problem: RecipientKeyProblem::Unconfirmed } => {
            format!("Khóa OpenPGP của {address} chưa được xác nhận: đối chiếu dấu vân tay trong Cài đặt › Bảo mật trước khi mã hóa.")
        }
        ErrorCode::CryptoWeakAlgorithm { algorithm } => {
            let what = match algorithm {
                CryptoAlgorithm::Md5 => "MD5",
                CryptoAlgorithm::Sha1 => "SHA-1",
                CryptoAlgorithm::RsaKeyTooShort => "khóa RSA dưới 2048 bit",
                CryptoAlgorithm::LegacyCipher => "thuật toán mã hóa cũ (3DES, RC2, DES…)",
            };
            format!("Thư dùng {what}, không còn đủ an toàn: VietMail không coi kết quả này là tin cậy.")
        }
        ErrorCode::CryptoMissingMdc => {
            "Thư OpenPGP thiếu mã kiểm tra toàn vẹn (MDC): VietMail từ chối giải mã để tránh nội dung bị sửa.".into()
        }
        ErrorCode::CryptoUnsupported { .. } => "Thư dùng thuật toán hoặc định dạng mã hóa mà VietMail chưa hỗ trợ.".into(),
        ErrorCode::CryptoMalformed => "Chứng thư, chữ ký hoặc khối mã hóa bị hỏng, không đọc được.".into(),
        ErrorCode::StorageIo { kind: IoKind::StorageFull } => "Ổ đĩa đã đầy: giải phóng dung lượng rồi thử lại.".into(),
        ErrorCode::StorageIo { kind: IoKind::PermissionDenied } => {
            "Windows không cho VietMail ghi vào thư mục dữ liệu: kiểm tra quyền thư mục.".into()
        }
        ErrorCode::StorageIo { .. } => "Đọc / ghi dữ liệu trên máy này thất bại: thử lại.".into(),
        ErrorCode::StorageCorrupted => "Dữ liệu trên máy bị hỏng ở một mục: VietMail bỏ qua mục đó để bảo vệ phần còn lại.".into(),
        ErrorCode::CapabilityMissing { capability } => format!("Máy này chưa có {}.", self::capability(capability)),
        ErrorCode::EncryptedContentBlockedForCloudAi => {
            "Thư (hoặc hội thoại) đã mã hóa S/MIME / OpenPGP: VietMail không gửi nội dung này tới AI đám mây. Dùng mô hình chạy trên máy (Ollama, LM Studio) nếu cần.".into()
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiEndpoint } => {
            "Địa chỉ AI không hợp lệ: nhà cung cấp đám mây phải dùng https://, mô hình cục bộ chỉ chạy trên 127.0.0.1 / ::1 / localhost.".into()
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiApiKey } => {
            "API key bị thiếu hoặc bị nhà cung cấp AI từ chối.".into()
        }
        ErrorCode::ServerTemporarilyUnavailable { protocol: vietmail_core_types::Protocol::AiProvider } => {
            "Nhà cung cấp AI đang bận hoặc hết hạn mức: thử lại sau.".into()
        }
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

/// An operating-system service that failed, with what still works and what to do next.
#[must_use]
pub fn platform_failure(service: PlatformService) -> String {
    match service {
        PlatformService::GpgAgent => {
            "Không kết nối được Gpg4win (gpg-agent): thư OpenPGP tạm thời chưa ký / giải mã được. \
             S/MIME vẫn hoạt động độc lập. Mở Kleopatra (hoặc chạy gpg-agent) rồi thử lại."
        }
        PlatformService::KeyStore => {
            "Windows không dùng được khóa riêng của chứng thư S/MIME: kiểm tra USB Token đã cắm và trình điều khiển của nhà cung cấp đã cài."
        }
        PlatformService::CertificateStore => {
            "Windows không kiểm tra được chuỗi chứng thư. Với chứng thư số trong nước (NEAC, VNPT, Viettel, BKAV, FPT), \
             chép chứng thư gốc vào thư mục trust-anchors (xem Cài đặt › Bảo mật) rồi mở lại VietMail."
        }
        PlatformService::Printing => {
            "Windows không mở được bản in: thử lại, hoặc dùng \"Xuất bản in (HTML)\" rồi in từ trình duyệt."
        }
        PlatformService::CredentialStore => {
            "Không đọc / ghi được Windows Credential Manager: mật khẩu chưa được lưu. Thử lại hoặc khởi động lại máy."
        }
        PlatformService::Browser => "Windows không mở được trình duyệt mặc định.",
        PlatformService::Notifications => "Windows không hiện được thông báo: kiểm tra Cài đặt › Thông báo của Windows.",
        PlatformService::MarkOfTheWeb => {
            "Không gắn được nhãn \"tải từ Internet\" (Mark-of-the-Web) cho tệp: VietMail chưa lưu tệp để đảm bảo an toàn."
        }
        PlatformService::RandomNumbers => "Windows không cung cấp được số ngẫu nhiên an toàn: thao tác đã dừng.",
        PlatformService::SuiteApp => "Không khởi động được ứng dụng VietSoft Suite: thử mở ứng dụng trước rồi thử lại.",
        PlatformService::SpeechRecognition => "Nhận dạng giọng nói của Windows gặp lỗi: thử lại sau.",
        PlatformService::TextToSpeech => "Giọng đọc của Windows gặp lỗi: thử lại sau.",
    }
    .into()
}

/// A smart-card / USB-token problem the user can fix.
#[must_use]
pub fn token_issue(issue: KeyTokenIssue) -> &'static str {
    match issue {
        KeyTokenIssue::DeviceUnavailable => "Không thấy USB Token / thẻ ký số: cắm lại token rồi thử lại.",
        KeyTokenIssue::PinRequired => "Cần nhập mã PIN của USB Token để tiếp tục.",
        KeyTokenIssue::PinRejected => "Mã PIN của USB Token không đúng. Lưu ý: nhập sai nhiều lần có thể khóa token.",
        KeyTokenIssue::Cancelled => "Đã hủy nhập mã PIN: thư chưa được ký hoặc giải mã.",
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
        AttachmentBlockReason::MacroContent => "tài liệu chứa macro VBA".into(),
        AttachmentBlockReason::ContentMismatch { extension } => format!("nội dung không đúng định dạng .{extension}"),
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

    fn time(h: u32, utc: Option<i64>, tzid: Option<&str>) -> CalendarTime {
        CalendarTime {
            year: 2026,
            month: 12,
            day: 10,
            hour: h,
            minute: 0,
            second: 0,
            date_only: false,
            tzid: tzid.map(str::to_owned),
            utc: utc.map(UtcTimestamp::from_millis),
        }
    }

    #[test]
    fn missing_services_are_named_in_plain_vietnamese() {
        for (capability, name) in [
            (RequiredCapability::SpellChecker, "dịch vụ kiểm tra chính tả"),
            (RequiredCapability::PrintService, "dịch vụ in hệ thống"),
            (RequiredCapability::CloudUpload, "lưu trữ đám mây"),
        ] {
            let text = error(&ErrorCode::CapabilityMissing { capability });
            assert!(text.contains(name), "{text}");
            assert!(!text.contains('_') && !text.contains('{'), "no wire code shown: {text}");
        }
    }

    #[test]
    fn secure_mail_failures_say_what_still_works_and_what_to_do() {
        let gpg = error(&ErrorCode::PlatformFailure { service: PlatformService::GpgAgent });
        assert!(gpg.contains("Gpg4win") && gpg.contains("S/MIME vẫn hoạt động"), "{gpg}");
        let chain = error(&ErrorCode::PlatformFailure { service: PlatformService::CertificateStore });
        assert!(chain.contains("trust-anchors") && chain.contains("NEAC"), "{chain}");
        let print = error(&ErrorCode::PlatformFailure { service: PlatformService::Printing });
        assert!(print.contains("Xuất bản in (HTML)"), "{print}");
        for issue in [KeyTokenIssue::DeviceUnavailable, KeyTokenIssue::PinRequired, KeyTokenIssue::PinRejected, KeyTokenIssue::Cancelled] {
            let text = error(&ErrorCode::CryptoToken { issue });
            assert!(text.contains("token") || text.contains("PIN"), "{text}");
        }
        let missing = ErrorCode::CryptoRecipientKey { address: "binh@vietsoft.vn".into(), problem: RecipientKeyProblem::Missing };
        assert!(error(&missing).contains("binh@vietsoft.vn"));
        // Every platform service and every new crypto code is worded: no wire code leaks out.
        let services = [
            PlatformService::CredentialStore,
            PlatformService::Browser,
            PlatformService::Notifications,
            PlatformService::MarkOfTheWeb,
            PlatformService::RandomNumbers,
            PlatformService::KeyStore,
            PlatformService::CertificateStore,
            PlatformService::GpgAgent,
            PlatformService::Printing,
            PlatformService::SuiteApp,
            PlatformService::SpeechRecognition,
            PlatformService::TextToSpeech,
        ];
        let crypto = [
            ErrorCode::CryptoIdentityMissing,
            ErrorCode::CryptoNoDecryptionKey,
            ErrorCode::CryptoDecryptionFailed,
            ErrorCode::CryptoMissingMdc,
            ErrorCode::CryptoMalformed,
            ErrorCode::CryptoWeakAlgorithm { algorithm: CryptoAlgorithm::Sha1 },
            ErrorCode::CryptoUnsupported { feature: vietmail_core_types::CryptoFeature::Algorithm },
            ErrorCode::StorageIo { kind: IoKind::StorageFull },
        ];
        for e in services.map(|service| ErrorCode::PlatformFailure { service }).into_iter().chain(crypto) {
            let text = error(&e);
            assert!(!text.contains('_') && !text.contains('{') && !text.starts_with("Lỗi:"), "worded: {text}");
        }
    }

    #[test]
    fn an_answered_invitation_is_queued_not_sent() {
        for calendar in [CalendarSync::Synced, CalendarSync::Missing, CalendarSync::Failed { error: ErrorCode::NetworkUnavailable }] {
            let (text, _) = rsvp_queued(&calendar);
            assert!(text.starts_with("Đã xếp hàng phản hồi"), "{text}");
            assert!(!text.contains("Đã gửi"), "{text}");
        }
        assert!(rsvp_queued(&CalendarSync::Missing).0.contains("chưa có VietCalendar"));
        assert!(rsvp_queued(&CalendarSync::Failed { error: ErrorCode::NetworkUnavailable }).1, "a calendar failure is an error toast");
    }

    #[test]
    fn invoice_amounts_and_dates_use_vietnamese_notation() {
        assert_eq!(amount("11000000"), "11.000.000");
        assert_eq!(amount("1250000.50"), "1.250.000,5");
        assert_eq!(amount("999"), "999");
        assert_eq!(amount("-1000"), "-1.000");
        assert_eq!(amount("1000.00"), "1.000");
        assert_eq!(amount("12,5 triệu"), "12,5 triệu");
        assert_eq!(amount(""), "");
        assert_eq!(invoice_date("2026-12-08"), "08/12/2026");
        assert_eq!(invoice_date("08/12/2026"), "08/12/2026");
    }

    #[test]
    fn schedule_times_are_read_in_vietnam_time() {
        let at = parse_local_time("10/12/2026 14:00").unwrap();
        assert_eq!(at.to_rfc3339(), "2026-12-10T07:00:00Z");
        assert_eq!(parse_local_time("31/02/2026 10:00"), None);
        assert_eq!(parse_local_time("hôm nay"), None);
    }

    #[test]
    fn meeting_times_are_shown_in_vietnam_time_when_known() {
        // 07:00Z and 08:00Z on 2026-12-10.
        let (s, e) = (time(14, Some(1_796_886_000_000), None), time(15, Some(1_796_889_600_000), None));
        assert_eq!(event_span(&s, Some(&e)), "10/12/2026 14:00 – 15:00 (giờ Việt Nam)");
        let unknown = time(9, None, Some("Mars/Olympus"));
        assert_eq!(event_span(&unknown, None), "10/12/2026 09:00 (giờ Mars/Olympus, chưa quy đổi)");
        let day = CalendarTime { date_only: true, ..time(0, None, None) };
        assert_eq!(event_span(&day, None), "10/12/2026 (cả ngày)");
    }
}
