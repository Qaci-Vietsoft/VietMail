//! Vietnamese wording of the engine's structured values (errors, warnings, dates). The engine
//! speaks codes; only the frontend chooses words.

use vietmail_core_types::{
    AttachmentBlockReason, AuthWarning, CalendarTime, CryptoAlgorithm, ErrorCode, IoKind, KeyTokenIssue,
    PhishingWarning, PlatformService, RecipientKeyProblem, RequiredCapability, SignatureCoverage, SignatureReport,
    SignatureStatus, UnverifiableReason, UtcTimestamp,
};
use vietmail_engine::CalendarSync;

/// Vietnam has one time zone without daylight saving (UTC+7). The demo shows every date in it.
pub const ICT_OFFSET_MINUTES: i64 = 7 * 60;

/// The toast after "In ngay": Windows opened the print page; the user picks the printer there.
pub const PRINT_HANDED_OVER: &str = "Đang mở hộp thoại In trong trình duyệt.";

/// The toast after answering a meeting invitation. The iMIP reply waits in Hộp thư đi until
/// the outbox sends it, so it is "queued", never "sent", at this point.
#[must_use]
pub fn rsvp_queued(calendar: &CalendarSync) -> (String, bool) {
    const QUEUED: &str = "Đã xếp hàng phản hồi, sẽ gửi khi có mạng";
    match calendar {
        CalendarSync::Synced => (format!("{QUEUED}; đã cập nhật VietCalendar."), false),
        CalendarSync::Missing => (format!("{QUEUED}. Bấm \"Mở trong VietCalendar\" để thêm vào lịch."), false),
        CalendarSync::Failed { error } => {
            (format!("{QUEUED}, nhưng VietCalendar báo lỗi: {}", self::error(error)), true)
        }
    }
}

/// A sentence about a Windows service, naming the system VietMail runs on; for OpenPGP also the
/// programs that Gpg4win and its Kleopatra are there.
pub(crate) fn on_this_system(text: &str) -> String {
    if cfg!(target_os = "macos") {
        text.replace("Windows", "macOS").replace("Gpg4win", "GPG Suite").replace("Kleopatra", "GPG Keychain")
    } else if cfg!(target_os = "linux") {
        text.replace("Windows", "Linux").replace("Gpg4win", "GnuPG")
    } else {
        text.to_owned()
    }
}

/// Spell checking refused: macOS has no Vietnamese dictionary (and no `vs-proof-vi`).
#[cfg(target_os = "macos")]
pub const SPELL_NO_DICTIONARY: &str = "Máy Mac này chưa có từ điển tiếng Việt để soát chính tả. Xem Cài đặt hệ thống › \
     Bàn phím › Đầu vào văn bản, rồi thử lại.";
/// Spell checking refused: only `vs-proof-vi` checks spelling on Linux.
#[cfg(target_os = "linux")]
pub const SPELL_NO_DICTIONARY: &str = "Bản Linux chưa kiểm tra được chính tả tiếng Việt.";
/// Spell checking refused: Windows has no Vietnamese dictionary yet (and no `vs-proof-vi`).
#[cfg(windows)]
pub const SPELL_NO_DICTIONARY: &str = "Máy chưa có từ điển tiếng Việt để soát chính tả. Vào Cài đặt Windows › Thời gian \
     và ngôn ngữ › Ngôn ngữ và vùng › Thêm ngôn ngữ › Tiếng Việt, rồi thử lại.";

/// Where the filters of Cài đặt › Bộ lọc run (`on_server`: the account's server has Sieve;
/// `None`: not known). Without Sieve they run in VietMail, so only while it is open and only on
/// mail that arrives then.
#[must_use]
pub fn rules_where(on_server: Option<bool>, address: &str) -> String {
    match on_server {
        Some(true) => "Bộ lọc được lưu lên máy chủ (Sieve) và chạy cả khi VietMail đang đóng.".into(),
        Some(false) => {
            let who = crate::settings::web_auto_reply(address)
                .map_or_else(|| "Với tài khoản này".to_owned(), |(provider, ..)| format!("Với {provider}"));
            format!(
                "{who}, bộ lọc chỉ chạy khi VietMail đang mở và chỉ với thư mới đến Hộp thư đến; \
                 thư đã có không được lọc lại."
            )
        }
        None => "Bộ lọc chạy trên máy chủ khi máy chủ hỗ trợ Sieve; nếu không, chạy trên máy này khi VietMail đang \
                 mở, chỉ với thư mới đến Hộp thư đến."
            .into(),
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
        RequiredCapability::SpeechRecognition => on_this_system("nhận dạng giọng nói của Windows"),
        RequiredCapability::TextToSpeech => on_this_system("giọng đọc của Windows"),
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
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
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
pub fn signature(
    protocol: vietmail_engine::SecureProtocol,
    report: &SignatureReport,
    signer: Option<&str>,
) -> (crate::reading::BandLevel, String) {
    use crate::reading::BandLevel;
    let kind = match protocol {
        vietmail_engine::SecureProtocol::Smime => "S/MIME",
        vietmail_engine::SecureProtocol::OpenPgp => "OpenPGP",
    };
    let who = signer.map(|s| format!(" của {s}")).unwrap_or_default();
    let partial =
        if report.coverage == SignatureCoverage::Partial { " (chỉ một phần thư được ký)" } else { "" };
    let revocation =
        if report.revocation_checked { "" } else { "; chưa kiểm tra thu hồi chứng thư (ngoại tuyến)" };
    match report.status {
        SignatureStatus::Verified => (BandLevel::Trusted, format!("Chữ ký số {kind}{who} hợp lệ{revocation}.")),
        SignatureStatus::ValidUntrustedSigner => (
            BandLevel::Caution,
            format!("Chữ ký số {kind}{who} còn nguyên vẹn nhưng người ký chưa được tin cậy{partial}."),
        ),
        SignatureStatus::Tampered => {
            (BandLevel::Danger, format!("Chữ ký số {kind}{who} không khớp: nội dung đã bị sửa sau khi ký."))
        }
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

/// Đọc chính tả found no recognizer. VietMail dictates in Vietnamese (`vi-VN`) through the
/// Windows desktop speech recognizer (SAPI), which Windows does not offer in Vietnamese; Windows 11
/// voice typing (Windows + H) lists Vietnamese among its languages.
#[cfg(windows)]
pub const DICTATION_NO_VIETNAMESE: &str = "Windows không cung cấp tiếng Việt cho Đọc chính tả. \
     Hãy bấm vào ô nội dung thư rồi nhấn Windows + H.";

/// Đọc chính tả has no recognizer on Linux.
#[cfg(target_os = "linux")]
pub const DICTATION_NO_VIETNAMESE: &str = "Bản Linux chưa có Đọc chính tả bằng giọng nói.";

/// Đọc chính tả found no recognizer: this version of macOS does not know Vietnamese.
#[cfg(target_os = "macos")]
pub const DICTATION_NO_VIETNAMESE: &str = "Bản macOS này không nhận dạng được giọng nói tiếng Việt.";

/// The tooltip of the disabled "Đọc chính tả" on macOS and Linux.
#[cfg(not(windows))]
pub const DICTATION_UNAVAILABLE: &str = DICTATION_NO_VIETNAMESE;
/// The tooltip of the disabled "Đọc chính tả" once Windows said it has no Vietnamese recognizer.
#[cfg(windows)]
pub const DICTATION_UNAVAILABLE: &str =
    "Windows không có nhận dạng giọng nói tiếng Việt cho tính năng này. Thử phím Windows + H trong ô nội dung thư.";

/// The user-facing sentence for an engine error.
#[must_use]
pub fn error(e: &ErrorCode) -> String {
    match e {
        ErrorCode::StoreLocked => "Dữ liệu đang được một tiến trình VietMail khác sử dụng.".into(),
        // macOS asks for the microphone and for speech recognition one after the other.
        ErrorCode::MicrophonePermissionDenied if cfg!(target_os = "macos") => {
            "macOS chưa cho VietMail dùng micrô hoặc nhận dạng giọng nói. Bật cả hai trong Cài đặt hệ thống › \
             Quyền riêng tư & Bảo mật."
                .into()
        }
        ErrorCode::MicrophonePermissionDenied => "Windows chưa cấp quyền dùng micrô. Kiểm tra quyền micrô trong Cài đặt.".into(),
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SpeechRecognition } => {
            DICTATION_NO_VIETNAMESE.into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::TextToSpeech } => {
            if cfg!(target_os = "macos") {
                "macOS chưa có giọng đọc cho ngôn ngữ này. Tải giọng trong Cài đặt hệ thống › Trợ năng.".into()
            } else if cfg!(target_os = "linux") {
                "Bản Linux chưa đọc được thư thành tiếng.".into()
            } else {
                "Windows chưa có giọng đọc cho ngôn ngữ này.".into()
            }
        }
        ErrorCode::AuthRequired { .. } => "Máy chủ từ chối đăng nhập: kiểm tra tên đăng nhập / mật khẩu ứng dụng.".into(),
        ErrorCode::OAuthFailed { reason } => oauth_failure(*reason).into(),
        ErrorCode::NetworkUnavailable =>"Không kết nối được mạng hoặc máy chủ.".into(),
        ErrorCode::TlsHandshakeFailed { .. } => "Kết nối bảo mật TLS thất bại.".into(),
        ErrorCode::StarttlsRefused => "Máy chủ không hỗ trợ kết nối bảo mật.".into(),
        ErrorCode::SmtpAuthDisabledByTenant => "Tổ chức đã tắt đăng nhập SMTP cho tài khoản này.".into(),
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SpellChecker } => {
            SPELL_NO_DICTIONARY.into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::SuiteApp { app } } => {
            format!("Cần cài {} để mở tệp này.", app.name())
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::CalendarBridge } => {
            "Máy chưa có VietCalendar.".into()
        }
        ErrorCode::CapabilityMissing { capability: vietmail_core_types::RequiredCapability::AiAssistant } => {
            ai::NOT_SET_UP.into()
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
            "Không giải mã được thư (dữ liệu hỏng hoặc sai khóa).".into()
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
            format!("Thư dùng {what}, không còn an toàn.")
        }
        ErrorCode::CryptoMissingMdc => {
            "Thư OpenPGP không kiểm tra được toàn vẹn nên không mở.".into()
        }
        ErrorCode::CryptoUnsupported { .. } => "Thư dùng thuật toán hoặc định dạng mã hóa mà VietMail chưa hỗ trợ.".into(),
        ErrorCode::CryptoMalformed => "Chứng thư, chữ ký hoặc khối mã hóa bị hỏng, không đọc được.".into(),
        ErrorCode::StorageIo { kind: IoKind::StorageFull } => "Ổ đĩa đã đầy: giải phóng dung lượng rồi thử lại.".into(),
        ErrorCode::StorageIo { kind: IoKind::PermissionDenied } => {
            on_this_system("Windows không cho VietMail ghi vào thư mục dữ liệu: kiểm tra quyền thư mục.")
        }
        ErrorCode::StorageIo { .. } => "Đọc / ghi dữ liệu trên máy này thất bại: thử lại.".into(),
        ErrorCode::StorageCorrupted => "Một mục dữ liệu trên máy bị hỏng và đã được bỏ qua.".into(),
        ErrorCode::CapabilityMissing { capability } => format!("Máy này chưa có {}.", self::capability(capability)),
        ErrorCode::EncryptedContentBlockedForCloudAi => {
            "Thư đã mã hóa nên không dùng được AI.".into()
        }
        ErrorCode::AiToolFailed { tool, error } => ai_cli::error(*tool, error),
        // Only the official endpoints: an old profile's local model or other address is refused.
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiEndpoint } => ai::OFFICIAL_ONLY.into(),
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiApiKey } => ai::KEY_REJECTED.into(),
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiModel } => ai::MODEL_INVALID.into(),
        ErrorCode::ServerTemporarilyUnavailable { protocol: vietmail_core_types::Protocol::AiProvider } => {
            "Nhà cung cấp AI đang bận hoặc hết hạn mức: thử lại sau.".into()
        }
        ErrorCode::ServerTemporarilyUnavailable { .. } => {
            "Máy chủ tạm thời không phản hồi. VietMail sẽ tự thử lại.".into()
        }
        ErrorCode::ServerRejected { protocol: vietmail_core_types::Protocol::Smtp } => {
            "Máy chủ từ chối gửi thư: kiểm tra lại địa chỉ người nhận rồi thử lại.".into()
        }
        ErrorCode::ServerRejected { protocol: vietmail_core_types::Protocol::AiProvider } => {
            "Nhà cung cấp AI từ chối yêu cầu: kiểm tra lại khóa hoặc mô hình trong Cài đặt › Trợ lý AI.".into()
        }
        ErrorCode::ServerRejected { .. } => "Máy chủ từ chối yêu cầu. Kiểm tra lại thông tin rồi thử lại.".into(),
        ErrorCode::ProtocolViolation { .. } => "Máy chủ phản hồi không đúng định dạng. Thử lại sau.".into(),
        ErrorCode::PermissionDenied { .. } => "Bạn không có quyền thao tác trong thư mục này.".into(),
        ErrorCode::SystemFolderProtected { .. } => "Không thể xóa thư mục hệ thống.".into(),
        ErrorCode::DangerousAttachmentBlocked { reason } => format!("Đã chặn tệp nguy hiểm: {}.", block_reason(reason)),
        ErrorCode::UnsubscribeUnavailable { .. } => "Không thể hủy đăng ký cho thư này.".into(),
        ErrorCode::PossibleMissingAttachment { matched_phrase } => {
            format!("Thư nhắc tới tệp đính kèm (\"{matched_phrase}\") nhưng chưa có tệp nào.")
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::AiRequest } => {
            "Yêu cầu cho AI trống hoặc quá dài, hoặc phần đã chọn không còn trong thư.".into()
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Draft } => {
            "Thư cần ít nhất một người nhận hợp lệ.".into()
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Address } => {
            "Địa chỉ email chưa đúng định dạng.".into()
        }
        ErrorCode::InvalidInput { field: vietmail_core_types::InputField::Schedule } => {
            "Thời điểm hẹn gửi phải ở trong tương lai.".into()
        }
        ErrorCode::InvalidInput { .. } => "Dữ liệu nhập chưa hợp lệ. Kiểm tra lại rồi thử lại.".into(),
        ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::MessageSize } => {
            "Thư vượt quá dung lượng cho phép của máy chủ.".into()
        }
        ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::AttachmentSize } => {
            "Tệp đính kèm vượt quá dung lượng cho phép.".into()
        }
        ErrorCode::LimitExceeded { .. } => "Dữ liệu vượt quá giới hạn cho phép.".into(),
        ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::OutboxItem } => {
            "Không tìm thấy thư trong Hộp thư đi (có thể đã được gửi).".into()
        }
        ErrorCode::NotFound { entity: vietmail_core_types::EntityKind::Draft } => "Không tìm thấy bản nháp.".into(),
        ErrorCode::NotFound { .. } => "Không tìm thấy mục được yêu cầu.".into(),
        ErrorCode::InvalidTransition { .. } => "Không thể thực hiện thao tác này ở trạng thái hiện tại.".into(),
        ErrorCode::EngineShutDown => "Ứng dụng đang đóng.".into(),
        _ => "Đã xảy ra lỗi không mong muốn. Vui lòng thử lại.".into(),
    }
}

/// Plain Vietnamese wording for a send failure that needs user action (never raw wire codes).
#[must_use]
pub fn send_error(e: &ErrorCode) -> String {
    match e {
        ErrorCode::ServerRejected { .. } => {
            "Không gửi được thư: máy chủ từ chối (kiểm tra lại địa chỉ người nhận).".into()
        }
        ErrorCode::AuthRequired { .. } => {
            "Không gửi được thư: phiên đăng nhập đã hết hạn. Vui lòng đăng nhập lại.".into()
        }
        ErrorCode::SmtpAuthDisabledByTenant => {
            "Không gửi được thư: tổ chức đã tắt đăng nhập SMTP cho tài khoản này.".into()
        }
        ErrorCode::LimitExceeded { limit: vietmail_core_types::LimitKind::MessageSize } => {
            "Không gửi được thư: thư vượt quá dung lượng cho phép của máy chủ.".into()
        }
        ErrorCode::TlsHandshakeFailed { .. } => {
            "Không gửi được thư: kết nối bảo mật tới máy chủ bị lỗi.".into()
        }
        ErrorCode::StarttlsRefused => {
            "Không gửi được thư: máy chủ không hỗ trợ kết nối bảo mật.".into()
        }
        other => format!("Không gửi được thư: {}", error(other)),
    }
}

/// Short technical identifier for an error, shown only when the user opens "Chi tiết".
#[must_use]
pub fn error_detail(e: &ErrorCode) -> String {
    e.to_string()
}

/// An operating-system service that failed, with what still works and what to do next.
#[must_use]
pub fn platform_failure(service: PlatformService) -> String {
    on_this_system(match service {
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
        PlatformService::CredentialStore if cfg!(target_os = "linux") => {
            "Không lưu được mật khẩu: VietMail cần GNOME Keyring hoặc KWallet đang chạy và đã mở khóa."
        }
        PlatformService::CredentialStore => {
            "Không lưu được mật khẩu vào Windows. Hãy thử lại."
        }
        PlatformService::Browser => "Windows không mở được trình duyệt mặc định.",
        PlatformService::Notifications => "Windows không hiện được thông báo: kiểm tra Cài đặt › Thông báo của Windows.",
        PlatformService::MarkOfTheWeb => {
            "Không lưu được tệp an toàn. Hãy thử lại."
        }
        PlatformService::RandomNumbers => "Windows không cung cấp được số ngẫu nhiên an toàn: thao tác đã dừng.",
        PlatformService::SuiteApp => "Không khởi động được ứng dụng VietSoft Suite: thử mở ứng dụng trước rồi thử lại.",
        PlatformService::SpeechRecognition if cfg!(target_os = "macos") => {
            "Nhận dạng giọng nói của macOS gặp lỗi: kiểm tra micrô, mạng và mục Đọc chính tả trong Cài đặt hệ thống › Bàn phím."
        }
        PlatformService::SpeechRecognition => "Nhận dạng giọng nói của Windows gặp lỗi: thử lại sau.",
        PlatformService::TextToSpeech => "Giọng đọc của Windows gặp lỗi: thử lại sau.",
        PlatformService::SpellChecker => {
            "Kiểm tra chính tả gặp lỗi. Hãy thử lại sau."
        }
    })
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

/// "Mở trong VietCalendar" started the application without the event, which waits in `file`.
/// An invitation to a `gmail` address also reaches VietCalendar through Google Calendar once it is
/// connected there; importing the file as well would show the meeting twice.
#[must_use]
pub fn vietcalendar_import(file: &std::path::Path, gmail: bool) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let folder = file.parent().and_then(std::path::Path::file_name).unwrap_or_default().to_string_lossy();
    if gmail {
        return format!(
            "Đã mở VietCalendar. Nếu ở đó đã nối Google, cuộc họp tự hiện sau khi đồng bộ. Nếu chưa, vào Cài đặt › Nhập / xuất .ics và chọn \"{name}\" trong thư mục {folder}."
        );
    }
    format!("Đã lưu \"{name}\" vào thư mục {folder}. Trong VietCalendar, chọn Cài đặt › Nhập / xuất .ics rồi chọn tệp này.")
}

/// Why "Mở trong VietCalendar" did not work.
#[must_use]
pub fn vietcalendar_failed(e: &ErrorCode) -> String {
    match e {
        ErrorCode::CapabilityMissing { .. } => "Máy chưa có VietCalendar. Cài từ V-Launcher rồi thử lại.".into(),
        _ => "Không mở được VietCalendar.".into(),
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
        PhishingWarning::KnownNameOtherAddress { name, known, actual } => {
            format!("Có thể giả mạo \"{name}\": bạn biết tên này từ \"{known}\", còn thư này gửi từ \"{actual}\".")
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
        AuthWarning::DmarcFail => "Không xác minh được người gửi (DMARC).".into(),
        AuthWarning::SpfFail => "Không xác minh được người gửi (SPF).".into(),
        other => code(other),
    }
}

/// Why a browser (OAuth 2.0 PKCE) sign-in failed.
#[must_use]
pub const fn oauth_failure(reason: vietmail_core_types::OAuthFailure) -> &'static str {
    use vietmail_core_types::OAuthFailure;
    match reason {
        OAuthFailure::StateMismatch => {
            "Phản hồi đăng nhập không khớp phiên đang chờ (có thể bị giả mạo): hãy đăng nhập lại."
        }
        OAuthFailure::AccessDenied => "Bạn hoặc nhà cung cấp đã từ chối cấp quyền truy cập hộp thư.",
        OAuthFailure::InvalidResponse => {
            "Nhà cung cấp trả lời đăng nhập không hợp lệ. Hãy thử lại."
        }
        OAuthFailure::TimedOut => "Hết thời gian chờ đăng nhập trên trình duyệt (5 phút): hãy thử lại.",
    }
}

/// The AI assistant: one provider per mail account (Gemini linked first, an official API key as
/// the fallback), and nothing sent until the user confirms.
pub mod ai {
    pub const NOT_SET_UP: &str = "Chưa bật Trợ lý AI. Bật trong Cài đặt › Trợ lý AI.";
    pub const OFF: &str = "Chưa bật Trợ lý AI cho tài khoản này. Chọn một cách kết nối bên dưới.";
    pub const ONE_PER_ACCOUNT: &str = "Mỗi tài khoản thư dùng một nhà cung cấp AI: AI CLI trên máy, hoặc API key \
         (hay liên kết Google). Khi dùng một cách, cách kia được giữ nguyên nhưng không khả dụng; chuyển lại bất cứ \
         lúc nào mà không phải nhập lại khóa.";
    pub const LEGACY: &str = "Cấu hình AI từ phiên bản cũ (mô hình chạy trên máy hoặc địa chỉ khác địa chỉ chính thức) \
         không được dùng. Xóa nó rồi liên kết Gemini hoặc nhập API key.";
    pub const CLEAR_LEGACY: &str = "Xóa cấu hình cũ";
    pub const INCOMPLETE: &str = "đã được chọn nhưng chưa dùng được (đang tắt hoặc thiếu thông tin đăng nhập): liên kết lại hoặc nhập khóa bên dưới.";
    pub const READ_FAILED: &str = "Không đọc được cài đặt AI: các thao tác AI đang ẩn.";
    pub const LINK: &str = "Google sẽ hỏi quyền Google Cloud (cloud-platform) và generative-language.retriever. \
         Quyền Google Cloud rộng hơn quyền gọi Gemini. VietMail chỉ dùng các quyền này cho Gemini và không xin quyền Gmail. \
         Lượt kiểm tra mô hình không chứa thư và có thể tính phí vào dự án Google Cloud. \
         Hạn mức gói Gemini cá nhân không áp dụng. Gỡ liên kết sẽ xóa thông tin đăng nhập AI trên máy.";
    pub const LINK_BUTTON: &str = "Liên kết với Google";
    pub const LINK_SHORT: &str = "Mở trình duyệt để đăng nhập Google. Không cần khóa API.";
    pub const LINK_ROUTE: &str = "Liên kết Google";
    pub const KEY_LABEL: &str = "Khóa API";
    #[cfg(windows)]
    pub const KEY_WHERE: &str = "Lưu trong Windows Credential Manager.";
    #[cfg(target_os = "macos")]
    pub const KEY_WHERE: &str = "Lưu trong Keychain của macOS.";
    #[cfg(target_os = "linux")]
    pub const KEY_WHERE: &str = "Lưu trong kho khóa của máy (GNOME Keyring, KWallet).";
    pub const SERVICE: &str = "Dịch vụ AI";
    pub const LINK_NOT_PACKAGED: &str = "Bản VietMail này chưa kèm cấu hình liên kết Gemini (OAuth): dùng API key bên \
         dưới, hoặc cài bản phát hành có liên kết Gemini.";
    pub const LINK_WAITING: &str = "Đang chờ bạn đăng nhập Google trong trình duyệt…";
    pub const LINK_FINISHING: &str = "Google đã trả lời: đang lưu liên kết…";
    pub const LINKED: &str = "Đã liên kết Google Gemini cho tài khoản này.";
    pub const KEY_NOTE: &str = "Chỉ dùng địa chỉ chính thức của nhà cung cấp, không dùng máy chủ khác hay mô hình chạy \
         trên máy. Khóa được lưu trong kho mật khẩu của hệ điều hành và không bao giờ hiện lại.";
    pub const GEMINI_KEY: &str = "API key lấy từ Google AI Studio; phí và hạn mức tính theo dự án Google của bạn.";
    pub const OPENAI_LIMIT: &str = "Đăng nhập bằng tài khoản ChatGPT cần quyền đối tác của OpenAI mà VietMail chưa có, \
         nên chỉ dùng được API key của OpenAI Platform (tính phí theo tài khoản API, không dùng gói ChatGPT).";
    pub const CLAUDE_LIMIT: &str = "Liên kết tài khoản Claude cần máy chủ thanh toán liên kết (Linked billing) mà \
         VietMail chưa có, nên chỉ dùng được API key từ Claude Console (tính phí API, không dùng gói Claude Pro/Max).";
    pub const KEY_HINT: &str = "Dán API key";
    pub const KEY_KEEP_HINT: &str = "Để trống để giữ khóa đã lưu";
    pub const KEY_MISSING: &str = "Nhập API key của nhà cung cấp đã chọn.";
    pub const MODEL_MISSING: &str = "Nhập tên mô hình.";
    pub const SAVE_KEY: &str = "Lưu khóa";
    pub const SAVED: &str = "Đã lưu nhà cung cấp AI cho tài khoản này.";
    pub const DISCONNECT: &str = "Ngắt kết nối";
    pub const DISCONNECT_CONFIRM: &str = "Bấm lần nữa để ngắt: VietMail xóa cấu hình AI của tài khoản này, cả khóa \
         (hoặc liên kết) và lựa chọn AI CLI đang được giữ.";
    pub const CLEARED: &str = "Đã ngắt Trợ lý AI của tài khoản này.";
    pub const OFFICIAL_ONLY: &str = "Trợ lý AI chỉ dùng địa chỉ chính thức của Gemini, OpenAI, Claude hoặc DeepSeek: cấu hình cũ \
         (máy chủ khác, mô hình trên máy) không được dùng.";
    pub const KEY_REJECTED: &str = "API key bị thiếu hoặc không hợp lệ: nhập lại khóa trong Cài đặt › Trợ lý AI.";
    pub const MODEL_INVALID: &str = "Tên mô hình không hợp lệ (chỉ chữ, số và . _ - : /).";
    pub const STALE: &str = "Cài đặt AI vừa thay đổi. Hãy thử lại.";
    pub const ANSWER_INVALID: &str = "Nhà cung cấp AI trả lời không hợp lệ.";
    pub const NO_SUGGESTION: &str = "AI không đưa ra gợi ý nào cho thư này.";
    pub const CHECK: &str = "Nội dung do AI tạo, hãy kiểm tra lại.";
}

/// Cài đặt › Trợ lý AI › an AI command-line tool the user already signed in to on this machine
/// (Codex CLI, Claude Code, Gemini CLI). VietMail runs it; it never installs one nor signs in.
pub mod ai_cli {
    use vietmail_core_types::AiCliTool;
    use vietmail_host::ai_cli::{AiCliAnswer, AiCliError, SignIn, ToolStatus};

    pub const NOTE: &str = "VietMail chạy Codex CLI, Claude Code hoặc Gemini CLI mà bạn đã đăng nhập trên máy này, \
         bằng chính tài khoản đó: phí và hạn mức tính vào gói ChatGPT, Claude hoặc Google của bạn. VietMail không đọc, \
         không lưu mật khẩu hay token của các công cụ này, không tự cài và không tự đăng nhập. Công cụ chạy ở chế độ chỉ \
         đọc, trong một thư mục tạm trống.";
    pub const ACTIONS_LATER: &str = "Codex CLI và Gemini CLI chỉ dùng được để \"Kiểm tra\": chúng vẫn nạp tệp hướng \
         dẫn và máy chủ MCP riêng của bạn, nên các thao tác AI trên thư (tóm tắt, dịch, gợi ý trả lời, viết lại) chỉ \
         chạy bằng Claude Code.";
    pub const ACTIONS_CLAUDE: &str = "Các thao tác AI trên thư (tóm tắt, dịch, gợi ý trả lời, viết lại) chạy bằng \
         Claude Code trên máy, sau khi bạn xác nhận từng lần. Claude Code chạy không có công cụ nào, bỏ qua \
         CLAUDE.md, hook và máy chủ MCP của bạn.";
    pub const ROUTE_TITLE: &str = "Cách kết nối";
    pub const ROUTE_CLI: &str = "AI trên máy (CLI)";
    pub const ROUTE_CLI_NOTE: &str = "Claude Code, Codex hoặc Gemini CLI bạn đã đăng nhập. Không cần khóa.";
    pub const ROUTE_KEY: &str = "Khóa API";
    pub const ROUTE_KEY_NOTE: &str = "Gemini, OpenAI, Claude hoặc DeepSeek.";
    pub const TOOLS_TITLE: &str = "Công cụ trên máy này";
    pub const DETAILS: &str = "Chi tiết về quyền riêng tư và chi phí";
    pub const USE_AGAIN: &str = "Dùng lại";
    pub const WARM: &str = "tiến trình chờ sẵn";
    pub const CHECK_AGAIN: &str = "Kiểm tra lại";
    pub const CHECKING: &str = "Đang kiểm tra các công cụ trên máy…";
    pub const CHECK_FAILED: &str = "Không kiểm tra được các công cụ trên máy. Bấm \"Kiểm tra lại\".";
    pub const AUTO: &str = "Thiết lập tự động";
    pub const USE_SELECTED: &str = "Dùng công cụ đã chọn";
    pub const AUTO_NONE: &str = "Chưa có công cụ nào đã cài và đã đăng nhập. Cài một công cụ, đăng nhập trong \
         terminal theo lệnh bên dưới, rồi bấm \"Kiểm tra lại\".";
    pub const NOTHING_SELECTED: &str = "Chọn một công cụ đã cài.";
    pub const MODEL_DEFAULT: &str = "mặc định của công cụ";
    pub const MODEL_FAST: &str = "mô hình nhanh do VietMail chọn";
    pub const SAVED: &str = "Đã chọn AI CLI trên máy cho tài khoản này.";
    pub const COPY: &str = "Sao chép";
    pub const COPIED: &str = "Đã sao chép lệnh.";
    pub const TEST_DEFAULT: &str = "Trả lời đúng một từ: ok";
    pub const TEST_SEND: &str = "Kiểm tra";
    pub const TEST_STOP: &str = "Dừng";
    pub const TEST_STOPPED: &str = "Đã dừng kiểm tra.";

    /// The choice kept on the side not in use.
    #[must_use]
    pub fn standby(name: &str, model: &str) -> String {
        let model = if model.is_empty() { MODEL_FAST } else { model };
        format!("Đã lưu sẵn: {name} · mô hình {model}.")
    }

    /// "Kiểm tra" got an answer.
    #[must_use]
    pub fn test_ok(tool: AiCliTool, seconds: f32) -> String {
        format!("{} hoạt động tốt ({seconds:.1} giây).", tool.label())
    }

    /// What "Kiểm tra" sends, and to whom.
    #[must_use]
    pub fn test_scope(tool: AiCliTool) -> String {
        format!("Gửi một câu hỏi thử ngắn tới {} bằng tài khoản {} của bạn.", tool.label(), vendor(tool))
    }

    /// Whose account the tool uses.
    #[must_use]
    pub const fn vendor(tool: AiCliTool) -> &'static str {
        match tool {
            AiCliTool::Codex => "ChatGPT (OpenAI)",
            AiCliTool::Claude => "Claude (Anthropic)",
            AiCliTool::Gemini => "Google",
        }
    }

    /// One line under a tool's name: how fast it is and what it can do in VietMail.
    #[must_use]
    pub const fn tool_hint(tool: AiCliTool) -> &'static str {
        match tool {
            AiCliTool::Claude => "Nhanh nhất, ít token. Dùng được cho mọi thao tác AI trên thư.",
            AiCliTool::Gemini => "Nhanh, ít token. Hiện chỉ dùng để kiểm tra.",
            AiCliTool::Codex => "Chậm và tốn token hơn. Hiện chỉ dùng để kiểm tra.",
        }
    }

    /// A tool's state as a short pill, and a longer line under the row when the pill is not enough.
    #[must_use]
    pub fn short_status(s: &ToolStatus) -> (&'static str, Option<String>) {
        if s.program.is_none() {
            return ("Chưa cài", None);
        }
        if s.outdated {
            return ("Cần cập nhật", Some(status(s)));
        }
        match s.sign_in {
            SignIn::SignedIn => ("Đã đăng nhập", None),
            SignIn::SignedOut => ("Chưa đăng nhập", None),
            SignIn::ApiKey => ("Dùng API key", Some(status(s))),
            SignIn::Unknown => ("Chưa rõ", Some(status(s))),
        }
    }

    pub const CLI_TEST_ONLY: &str = "Công cụ này hiện chỉ dùng để kiểm tra; thao tác AI trên thư cần Claude Code.";

    /// The provider's name as shown elsewhere in the app.
    #[must_use]
    pub const fn provider_name(tool: AiCliTool) -> &'static str {
        match tool {
            AiCliTool::Codex => "Codex CLI, tài khoản ChatGPT của bạn",
            AiCliTool::Claude => "Claude Code, tài khoản Claude của bạn",
            AiCliTool::Gemini => "Gemini CLI, tài khoản Google của bạn",
        }
    }

    /// How to sign in, for the user to do in a terminal.
    #[must_use]
    pub fn login_hint(tool: AiCliTool) -> String {
        match tool {
            AiCliTool::Gemini => "mở terminal, chạy gemini rồi chọn Login with Google".to_owned(),
            other => format!("mở terminal và chạy {}", other.login_command()),
        }
    }

    /// How fast and how costly a question is with each tool (measured with VietMail's fast models).
    #[must_use]
    pub const fn speed_note(tool: AiCliTool) -> &'static str {
        match tool {
            AiCliTool::Claude => "Nhanh nhất: khoảng 2–3 giây, chưa tới 1 nghìn token mỗi câu hỏi (mô hình haiku).",
            AiCliTool::Gemini => "Nhanh, ít token (mô hình flash). Cần Gemini CLI bản mới có chế độ chỉ đọc.",
            AiCliTool::Codex => {
                "Chậm và tốn hơn: khoảng 10–20 giây, mỗi câu hỏi khoảng 30 nghìn token vì Codex luôn \
                 gửi kèm lời nhắc dài của nó. Chỉ nên dùng khi không có công cụ khác."
            }
        }
    }

    /// One tool's state, shown beside its name.
    #[must_use]
    pub fn status(s: &ToolStatus) -> String {
        if s.program.is_none() {
            return "Chưa cài".to_owned();
        }
        if s.outdated {
            let version = s.version.as_deref().map(|v| format!(" (bản {v})")).unwrap_or_default();
            return format!(
                "{} quá cũ{version}: chưa có chế độ chỉ đọc mà VietMail cần, nên VietMail không chạy nó. Cập nhật:",
                s.tool.label()
            );
        }
        match s.sign_in {
            SignIn::SignedIn => "Đã đăng nhập",
            SignIn::SignedOut => "Chưa đăng nhập",
            SignIn::ApiKey => "Dùng GEMINI_API_KEY: tính phí theo API key đó, không theo tài khoản Google",
            SignIn::Unknown => "Chưa rõ đã đăng nhập chưa: bấm \"Kiểm tra\" để biết",
        }
        .to_owned()
    }

    /// The line above an answer: tool, model, time, tokens (and Claude's API-price estimate).
    #[must_use]
    pub fn answer_line(tool: AiCliTool, a: &AiCliAnswer) -> String {
        let mut model = if a.model.is_empty() { MODEL_DEFAULT.to_owned() } else { a.model.clone() };
        if let Some(served) = a.usage.served_by.as_deref().filter(|s| *s != a.model) {
            model = format!("{model} ({served})");
        }
        let mut parts = vec![tool.label().to_owned(), format!("mô hình {model}")];
        if let Some(first) = a.first_token {
            parts.push(format!("chữ đầu tiên sau {:.1} giây", first.as_secs_f32()));
        }
        parts.push(format!("tổng {:.1} giây", a.elapsed.as_secs_f32()));
        if a.warm {
            parts.push(WARM.to_owned());
        }
        match (a.usage.input_tokens, a.usage.output_tokens) {
            (Some(i), Some(o)) => parts.push(format!("{i} token vào, {o} token ra")),
            (Some(i), None) => parts.push(format!("{i} token vào")),
            (None, Some(o)) => parts.push(format!("{o} token ra")),
            (None, None) => parts.push("công cụ không báo số token".to_owned()),
        }
        if let Some(cost) = a.usage.cost_usd {
            parts.push(format!("≈ {cost:.5} USD theo giá API (tính vào gói của bạn)"));
        }
        parts.join(" · ")
    }

    /// Why the tool gave no answer, and what to do.
    #[must_use]
    pub fn error(tool: AiCliTool, e: &AiCliError) -> String {
        let name = tool.label();
        let detail = |d: &str| if d.trim().is_empty() { String::new() } else { format!(" Chi tiết: {d}") };
        match e {
            AiCliError::NotInstalled => format!(
                "{name} chưa được cài trên máy này. Cài bằng lệnh {} (cần Node.js), đăng nhập, rồi bấm \"{CHECK_AGAIN}\".",
                tool.install_command()
            ),
            AiCliError::InvalidRequest => "Câu hỏi trống hoặc quá dài, hoặc tên mô hình không hợp lệ (chỉ chữ, số và \
                 . _ - : /, không bắt đầu bằng dấu -)."
                .to_owned(),
            AiCliError::NotSignedIn { detail: d } => {
                format!(
                    "{name} chưa đăng nhập: {}, đăng nhập trong trình duyệt rồi thử lại.{}",
                    login_hint(tool),
                    detail(d)
                )
            }
            AiCliError::ModelRefused { detail: d } => format!(
                "Tài khoản của bạn không dùng được mô hình đã chọn trong {name} (kể cả các mô hình thay thế đã thử). \
                 Để trống ô Mô hình để dùng mô hình mặc định.{}",
                detail(d)
            ),
            AiCliError::Outdated { detail: d } => format!(
                "Phiên bản {name} trên máy quá cũ, chưa có chế độ chỉ đọc mà VietMail cần. Cập nhật bằng lệnh {}.{}",
                tool.install_command(),
                detail(d)
            ),
            AiCliError::TimedOut => {
                format!("{name} không trả lời trong 180 giây: VietMail đã dừng công cụ. Hãy thử lại sau.")
            }
            AiCliError::TooLarge => format!("{name} trả về quá nhiều dữ liệu (hơn 1 MB): VietMail đã dừng công cụ."),
            AiCliError::Failed { detail: d } if d.trim().is_empty() => {
                format!("{name} không đưa ra câu trả lời. Kiểm tra đã đăng nhập chưa ({}).", login_hint(tool))
            }
            AiCliError::Failed { detail: d } => format!("{name} báo lỗi: {d}"),
        }
    }
}

/// The compose window: keeping the user's edits while a draft is saved, sent or replaced.
pub mod compose {
    pub const AUTOSAVING: &str = "Đang lưu…";
    pub const AUTOSAVED: &str = "Đã lưu nháp";
    pub const AUTOSAVE_FAILED: &str = "Chưa lưu được nháp";
    pub const DISCARD: &str = "Hủy thư nháp";
    pub const DISCARDED: &str = "Đã hủy thư nháp";
    pub const SAVING_BEFORE_CLOSE: &str = "Đang lưu bản nháp trước khi đóng…";
    pub const WAIT: &str = "Đang lưu thư, vui lòng chờ.";
    pub const NOT_FOUND: &str = "Không tìm thấy bản nháp này.";
    pub const IN_OUTBOX: &str = "Thư này đang trong Hộp thư đi: bấm Hoàn tác ở đó để sửa tiếp.";
    pub const EDIT: &str = "Sửa bản nháp";
    pub const DRAFT_NOTE: &str = "Đây là bản nháp chưa gửi.";

    // The window.
    pub const NEW_MESSAGE: &str = "Thư mới";
    pub const MINIMIZE: &str = "Thu nhỏ";
    pub const MAXIMIZE: &str = "Phóng to";
    pub const RESTORE: &str = "Khôi phục";
    pub const CLOSE: &str = "Lưu và đóng";
    pub const INLINE_REPLY: &str = "Trả lời";
    pub const INLINE_REPLY_ALL: &str = "Trả lời tất cả";
    pub const EXPAND: &str = "Mở rộng";
    pub const EXPAND_TIP: &str = "Mở trong cửa sổ lớn";
    pub const OPENING_INLINE: &str = "Đang mở khung trả lời…";
    pub const DROP_FILES: &str = "Thả tệp vào đây để đính kèm";
    pub const BY_AGENT: &str = "Bản nháp do trợ lý AI tạo: hãy đọc kỹ trước khi gửi.";

    // Fields.
    pub const FROM: &str = "Từ";
    pub const TO: &str = "Đến";
    pub const SUBJECT: &str = "Tiêu đề";
    pub const RECIPIENTS_HINT: &str = "Người nhận";
    pub const CC_BCC: &str = "Cc Bcc";
    pub const CC_BCC_HINT: &str = "Thêm Cc/Bcc";
    pub const REMOVE_RECIPIENT: &str = "Bỏ người nhận này";
    pub const BODY_HINT: &str = "Nội dung thư";
    #[cfg(not(target_os = "macos"))]
    pub const BODY_HINT_AI: &str = "Nội dung thư · Ctrl+J để viết cùng AI";
    #[cfg(target_os = "macos")]
    pub const BODY_HINT_AI: &str = "Nội dung thư · ⌘J để viết cùng AI";
    pub const SIGNATURE_HINT: &str = "Chữ ký";
    pub const SIGNATURE_TIP: &str = "Chỉ áp dụng cho thư này.";
    pub const SHOW_HISTORY: &str = "Hiện nội dung đã trích dẫn";
    pub const HIDE_HISTORY: &str = "Ẩn nội dung đã trích dẫn";
    pub const REMOVE_FILE: &str = "Bỏ tệp này";

    // Toolbar.
    pub const BOLD: &str = "Đậm";
    pub const ITALIC: &str = "Nghiêng";
    pub const UNDERLINE: &str = "Gạch chân";
    pub const LIST: &str = "Danh sách";
    pub const LINK_PROMPT: &str = "Địa chỉ liên kết";
    pub const LINK_INSERT: &str = "Chèn liên kết";

    // Footer and "…".
    pub const SEND: &str = "Gửi";
    pub const SCHEDULE: &str = "Hẹn giờ gửi";
    pub const PICK_TIME: &str = "Chọn ngày giờ…";
    pub const SCHEDULE_SEND: &str = "Hẹn gửi";
    pub const ATTACH: &str = "Đính kèm tệp";
    pub const ATTACH_IMAGE: &str = "Đính kèm ảnh";
    pub const SPELLING: &str = "Kiểm tra chính tả";
    pub const SPELLING_IGNORE: &str = "Bỏ qua";
    pub const SPELLING_NO_SUGGESTION: &str = "Không có gợi ý";
    pub const SPELLING_NONE: &str = "Không thấy lỗi chính tả.";

    /// The tooltip of a word underlined in red.
    #[must_use]
    pub fn spelling_tip(best: Option<&String>) -> String {
        match best {
            Some(best) => format!("Có thể là «{best}». Bấm chuột phải để sửa hoặc bỏ qua."),
            None => "Từ này có thể sai chính tả. Bấm chuột phải để bỏ qua.".into(),
        }
    }

    /// What "Kiểm tra chính tả" found: `body` words underlined in the message, the subject's
    /// findings (`«word» → best`) listed.
    #[must_use]
    pub fn spelling_found(body: usize, subject: &[String]) -> String {
        let mut parts = Vec::new();
        if body > 0 {
            parts.push(format!("{body} từ gạch đỏ (chuột phải để sửa)"));
        }
        if !subject.is_empty() {
            parts.push(format!("tiêu đề: {}", subject.join("; ")));
        }
        if parts.is_empty() { SPELLING_NONE.into() } else { format!("Chính tả: {}.", parts.join("; ")) }
    }
    pub const SALUTATION: &str = "Kiểm tra lời chào";
    pub const DICTATE: &str = "Đọc chính tả";
    pub const TABLE: &str = "Chèn bảng";
    pub const EMOJI: &str = "Biểu tượng cảm xúc";
    pub const EMOJI_SEARCH: &str = "Tìm: cười, tim, ok…";
    pub const EMOJI_NONE: &str = "Không có biểu tượng nào khớp.";
    pub const TEMPLATES: &str = "Mẫu thư";
    pub const SAVE_TEMPLATE: &str = "Lưu thư này làm mẫu";
    pub const USE_TEMPLATE: &str = "Dùng mẫu (thay tiêu đề, nội dung, tệp)";
    pub const SECURITY: &str = "Bảo mật";
    pub const OPTIONS: &str = "Tuỳ chọn";
    pub const PLAIN_TEXT: &str = "Văn bản thuần (không định dạng)";
    pub const PLAIN_TEXT_TIP: &str = "Gửi không định dạng (bỏ đậm, nghiêng, liên kết…).";

    // Before sending.
    pub const NO_RECIPIENT: &str = "Thêm ít nhất một người nhận.";
    pub const SEND_ANYWAY: &str = "Vẫn gửi không có tệp";
    pub const BACK_TO_ATTACH: &str = "Quay lại đính kèm";
    pub const AS_LINKS: &str = "Gửi tệp lớn dạng liên kết";
    pub const DRIVE_LINK: &str = "Gửi bằng liên kết Google Drive…";
    pub const OPEN_DRIVE: &str = "Mở Google Drive";
    pub const PASTE_LINK: &str = "2. Dán liên kết chia sẻ:";
    pub const USE_LINK: &str = "Thay tệp bằng liên kết";
    pub const BAD_FILE_LINK: &str = "Liên kết phải bắt đầu bằng https://";
    pub const REMOVE_LINK: &str = "Bỏ liên kết này";

    /// The first step of sending a file too large as a link.
    #[must_use]
    pub fn upload_step(filename: &str) -> String {
        format!("1. Tải \"{filename}\" lên Drive, chia sẻ cho \"Bất kỳ ai có đường liên kết\".")
    }
    pub const DISMISS: &str = "Ẩn";
    pub const TEMPLATE_USED: &str = "Đã dùng mẫu thư.";

    /// A red chip's tooltip.
    #[must_use]
    pub fn bad_chip(addr: &str) -> String {
        format!("Địa chỉ \"{addr}\" chưa đúng")
    }

    /// Gửi refused: a recipient address cannot be right.
    #[must_use]
    pub fn bad_address(addr: &str) -> String {
        format!("Địa chỉ \"{addr}\" chưa đúng: sửa hoặc xóa thẻ màu đỏ.")
    }

    /// Gửi refused: the message is over the server's limit once encoded. Says how large, what to leave out
    /// and, when the account can upload (`links`), that large files may go as links.
    #[must_use]
    pub fn too_large(over: &crate::compose::Oversize, links: bool) -> String {
        use crate::compose::size_label;
        let mut text = format!(
            "{TOO_LARGE} khoảng {} khi gửi, tối đa {} MB.",
            size_label(over.encoded),
            over.limit / (1024 * 1024)
        );
        if over.leave_out.is_empty() {
            text.push_str(" Rút ngắn nội dung thư rồi gửi lại.");
        } else {
            let files: Vec<String> =
                over.leave_out.iter().map(|(name, size)| format!("{name} ({})", size_label(*size))).collect();
            text.push_str(&format!(" Bỏ bớt {} rồi gửi lại", files.join(", ")));
            text.push_str(if links { ", hoặc gửi tệp lớn dạng liên kết." } else { "." });
        }
        text
    }

    /// The start of every [`too_large`] text.
    const TOO_LARGE: &str = "Thư quá lớn để gửi:";

    /// Whether `text` is a [`too_large`] refusal.
    #[must_use]
    pub fn is_too_large(text: &str) -> bool {
        text.starts_with(TOO_LARGE)
    }

    /// A file whose upload finished after its draft was closed or replaced.
    #[must_use]
    pub fn attachment_dropped(filename: &str) -> String {
        format!("Chưa đính kèm {filename}: thư nháp đã đóng trước khi tải tệp xong.")
    }
}

/// The 1-click "Đăng nhập bằng Google" block of the add-account dialog.
pub mod google {
    use vietmail_core_types::{ErrorCode, InputField};

    pub const SIGN_IN: &str = "Đăng nhập với Google";
    pub const READY: &str = "Đăng nhập trên trang của Google.";
    pub const RETRY: &str = "Thử lại";
    pub const WELCOME: &str = "Đăng nhập Gmail để bắt đầu.";
    pub const WAITING: &str = "Đang chờ bạn đăng nhập trên trình duyệt…";
    /// Google answered; the host is storing the grant and attaching the account.
    pub const FINISHING: &str = "Đang hoàn tất đăng nhập…";
    /// "Hủy" or a new try while the sign-in is being committed.
    pub const FINISHING_WAIT: &str = "Sắp xong, vui lòng chờ.";
    pub const DEMO: &str = "Xem thử hộp thư mẫu";
    pub const DEMO_HINT: &str = "Thư mẫu, không cần mạng.";
    pub const OTHER_ACCOUNT: &str = "Tài khoản khác…";
    pub const RECONNECT: &str = "Đăng nhập lại với Google";
    pub const RECONNECT_HINT: &str = "Đăng nhập lại để tiếp tục đồng bộ.";
    pub const NOT_PACKAGED: &str = "Đăng nhập qua Google chưa khả dụng trên máy này. Khi thêm Gmail, hãy chọn mật khẩu ứng dụng.";
    /// A Gmail account on an app password that Google no longer accepts.
    pub const NEW_APP_PASSWORD_HINT: &str =
        "Google không còn nhận mật khẩu ứng dụng cũ. Tạo mật khẩu ứng dụng mới rồi nhập vào VietMail để đồng bộ tiếp.";
    pub const NEW_APP_PASSWORD: &str = "Nhập mật khẩu ứng dụng mới";

    /// "Hết hạn sau m:ss" for the browser wait.
    #[must_use]
    pub fn countdown(seconds_left: u64) -> String {
        format!("Cửa sổ này vẫn dùng được. Hết hạn sau {}:{:02}.", seconds_left / 60, seconds_left % 60)
    }
    pub const MISSING: &str = "Chưa có ứng dụng Google OAuth. Trong Google Cloud Console › APIs & Services › \
         Credentials, tạo OAuth client ID loại \"Desktop app\", tải tệp client_secret_….json rồi nhập vào đây.";
    pub const IMPORT: &str = "Nhập tệp Google OAuth JSON…";
    pub const PICK_TITLE: &str = "Chọn tệp client_secret_….json của Google";
    pub const IMPORTED: &str = "Đã nhập ứng dụng Google OAuth: bấm \"Đăng nhập bằng Google\" để tiếp tục.";
    pub const MANUAL: &str = "Hoặc nhập thủ công:";

    /// Why a Google client file could not be imported.
    #[must_use]
    pub fn import_error(e: &ErrorCode) -> String {
        match e {
            ErrorCode::InvalidInput { field: InputField::Server } => "Tệp không dùng được: cần tệp \
                 client_secret_….json của OAuth client loại \"Desktop app\" (có client_id, địa chỉ https://)."
                .to_owned(),
            other => format!("Không nhập được tệp Google OAuth: {}", super::error(other)),
        }
    }
}

/// Compact Vietnamese wording for per-account sync status in the header and sidebar.
pub mod sync {
    use vietmail_core_types::{ErrorCode, UtcTimestamp};

    use crate::theme::Tone;

    /// High-level sync state of one account, derived from reliable engine signals only.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub enum SyncDisplay<'a> {
        /// A first sync or manual refresh (`Command::SyncNow`) is currently running.
        Syncing { last_success: Option<UtcTimestamp> },
        /// At least one sync pass succeeded in this session and no error is active.
        Synced { last_success: UtcTimestamp, ops_pending: u32 },
        /// Account is connected (`Active`) but no sync pass has completed yet in this session.
        Pending,
        /// Account has no server connection attached (local-only, sample, or disconnected).
        Offline { can_reconnect_google: bool },
        /// Attached account could not reach the network or server on its latest sync pass.
        NetworkOffline { last_success: Option<UtcTimestamp> },
        /// Attached account failed to sync with a non-auth, non-network error.
        Error { error: &'a ErrorCode, last_success: Option<UtcTimestamp> },
        /// Account credentials expired or were refused (`AuthRequired`).
        AuthRequired { can_reconnect_google: bool, last_success: Option<UtcTimestamp> },
    }

    fn last_success_note(last_success: Option<UtcTimestamp>) -> String {
        match last_success {
            Some(at) => format!("\nLần đồng bộ thành công gần nhất: {}.", super::date_time(at)),
            None => String::new(),
        }
    }

    /// Header status pill: semantic tone, compact Vietnamese label (`compact` = narrow layout)
    /// and detailed hover tooltip. Timestamps appear only when `last_success` is reliably known.
    #[must_use]
    pub fn header_pill(display: &SyncDisplay<'_>, now: UtcTimestamp, compact: bool) -> (Tone, String, String) {
        match display {
            SyncDisplay::Syncing { last_success } => (
                Tone::Info,
                "Đang đồng bộ…".to_owned(),
                format!("Đang đồng bộ thư với máy chủ…{}", last_success_note(*last_success)),
            ),
            SyncDisplay::Synced { last_success, ops_pending } => {
                let short = super::short_date(*last_success, now);
                let label = if compact { format!("Đồng bộ {short}") } else { format!("Đã đồng bộ {short}") };
                let pending = if *ops_pending > 0 {
                    format!("\nCòn {ops_pending} thao tác chờ đồng bộ.")
                } else {
                    String::new()
                };
                let tooltip = format!(
                    "Đồng bộ lúc {}. Nhấn F5 để làm mới.{pending}",
                    super::date_time(*last_success)
                );
                (Tone::Ok, label, tooltip)
            }
            SyncDisplay::Pending => (
                Tone::Info,
                "Chưa đồng bộ".to_owned(),
                "Chưa đồng bộ. Nhấn F5 để đồng bộ.".to_owned(),
            ),
            SyncDisplay::Offline { can_reconnect_google } => {
                let tooltip = if *can_reconnect_google {
                    "Đăng nhập lại với Google ở thanh bên để đồng bộ."
                } else {
                    "Chỉ dùng dữ liệu trên máy."
                };
                (Tone::Wait, "Ngoại tuyến".to_owned(), tooltip.to_owned())
            }
            SyncDisplay::NetworkOffline { last_success } => (
                Tone::Wait,
                "Mất kết nối".to_owned(),
                format!(
                    "Mất kết nối. Đang tự thử lại (F5 để thử ngay).{}",
                    last_success_note(*last_success)
                ),
            ),
            SyncDisplay::Error { error, last_success } => (
                Tone::Bad,
                "Lỗi đồng bộ".to_owned(),
                format!(
                    "Đồng bộ thất bại: {} Bấm Làm mới (F5) để thử lại.{}",
                    super::error(error),
                    last_success_note(*last_success)
                ),
            ),
            SyncDisplay::AuthRequired { can_reconnect_google, last_success } => {
                let label = if compact { "Cần đăng nhập" } else { "Cần đăng nhập lại" };
                let action = if *can_reconnect_google {
                    "Chọn Đăng nhập lại với Google ở thanh bên."
                } else {
                    "Nhập mật khẩu mới trong Cài đặt › Tài khoản."
                };
                (
                    Tone::Bad,
                    label.to_owned(),
                    format!("Cần đăng nhập lại. {action}{}", last_success_note(*last_success)),
                )
            }
        }
    }

    /// Sidebar account-row badge: shown only when an account is syncing or needs attention.
    #[must_use]
    pub const fn sidebar_badge(display: &SyncDisplay<'_>) -> Option<(&'static str, Tone)> {
        match display {
            SyncDisplay::Syncing { .. } => Some(("Đang đồng bộ…", Tone::Info)),
            SyncDisplay::Offline { .. } => Some(("Ngoại tuyến", Tone::Wait)),
            SyncDisplay::NetworkOffline { .. } => Some(("Mất kết nối", Tone::Wait)),
            SyncDisplay::Error { .. } => Some(("Lỗi đồng bộ", Tone::Bad)),
            SyncDisplay::AuthRequired { .. } => Some(("Cần đăng nhập", Tone::Bad)),
            SyncDisplay::Synced { .. } | SyncDisplay::Pending => None,
        }
    }

    /// Tooltip for the existing header "Làm mới" (F5) button, matching what retry currently does.
    #[must_use]
    pub const fn refresh_tooltip(display: &SyncDisplay<'_>) -> &'static str {
        match display {
            SyncDisplay::Syncing { .. } => "Đang đồng bộ… (F5 để làm mới danh sách)",
            SyncDisplay::NetworkOffline { .. } | SyncDisplay::Error { .. } => "Thử đồng bộ lại (F5)",
            SyncDisplay::Offline { .. } | SyncDisplay::AuthRequired { .. } => "Làm mới danh sách trên máy (F5)",
            SyncDisplay::Synced { .. } | SyncDisplay::Pending => "Làm mới (F5)",
        }
    }
}

/// The two `<DSCKS>` signature roles of a Vietnamese e-invoice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvoiceSigner {
    /// `<NBan>`: the seller.
    Seller,
    /// `<CQT>`: the tax authority (Cơ quan thuế).
    TaxAuthority,
}

impl InvoiceSigner {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Seller => "Chữ ký người bán",
            Self::TaxAuthority => "Chữ ký CQT",
        }
    }
}

/// An e-invoice signing certificate's trust result in words: the pill's tone, the pill text and
/// the sentence under it. `None` for a tax authority block that is not there (the CQT signs
/// only invoices issued with a tax authority code); a missing seller signature is always shown.
#[must_use]
pub fn invoice_certificate(
    role: InvoiceSigner,
    check: &vietmail_engine::EInvoiceCertificateCheck,
) -> Option<(crate::theme::Tone, String, String)> {
    use crate::theme::Tone;
    use vietmail_engine::EInvoiceCertificateStatus as Status;
    let who = check.signer.as_ref().map(|c| format!("{} ", common_name(&c.subject))).unwrap_or_default();
    let until = check.signer.as_ref().map(|c| date_time(c.not_after)).map(|d| format!(" (hiệu lực đến {d})"));
    let (tone, state, detail) = match check.status {
        Status::Valid => {
            let revocation = if check.revocation_checked {
                ""
            } else {
                " Chưa kiểm tra thu hồi chứng thư (ngoại tuyến)."
            };
            (
                Tone::Ok,
                "hợp lệ",
                format!(
                    "Chứng thư {who}được xác minh tới tổ chức cấp tin cậy ({}){}.{revocation}",
                    on_this_system("kho Windows / NEAC"),
                    until.unwrap_or_default()
                ),
            )
        }
        Status::Untrusted => (
            Tone::Wait,
            "chưa tin cậy",
            format!(
                "Chứng thư {who}không thuộc tổ chức cấp tin cậy: thêm chứng thư gốc NEAC / CA vào thư mục \
                 trust-anchors (Cài đặt › Bảo mật) nếu bạn tin nguồn này."
            ),
        ),
        Status::Expired => (Tone::Bad, "hết hạn", format!("Chứng thư {who}đã hết hạn{}.", until.unwrap_or_default())),
        Status::Revoked => (Tone::Bad, "đã thu hồi", format!("Chứng thư {who}đã bị tổ chức cấp thu hồi.")),
        Status::Malformed => {
            (Tone::Bad, "không hợp lệ", "Chứng thư nhúng trong khối chữ ký bị hỏng hoặc sai định dạng.".to_owned())
        }
        Status::Unavailable => (
            Tone::Wait,
            "chưa kiểm tra",
            format!(
                "Chưa kiểm tra được chứng thư {who}trên máy này ({}).",
                on_this_system("thiếu dịch vụ chứng thư của Windows")
            ),
        ),
        Status::Missing => match role {
            InvoiceSigner::Seller => {
                (Tone::Wait, "không có", "Hoá đơn không kèm chữ ký số / chứng thư của người bán.".to_owned())
            }
            InvoiceSigner::TaxAuthority => return None,
        },
    };
    Some((tone, format!("{}: {state}", role.label()), detail))
}

/// The `CN` of an RFC 4514 subject (`CN=Công ty A,O=…,C=VN` → `Công ty A`); the whole subject
/// when it has none. Escaped commas (`\,`) stay inside the value.
#[must_use]
pub fn common_name(subject: &str) -> String {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in subject.chars() {
        match c {
            _ if escaped => {
                current.push(c);
                escaped = false;
            }
            '\\' => escaped = true,
            ',' | '+' => parts.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
    }
    parts.push(current);
    parts
        .iter()
        .find_map(|part| {
            let (key, value) = part.split_once('=')?;
            (key.trim().eq_ignore_ascii_case("CN") && !value.trim().is_empty()).then(|| value.trim().to_owned())
        })
        .unwrap_or_else(|| subject.trim().to_owned())
}

/// Why the V-Launcher sign-in did not complete, for the status in Cài đặt › Chung. Never the
/// server's own words (they can hold private data).
#[must_use]
pub fn feco_error(e: &vietmail_host::feco::FecoError) -> String {
    use vietmail_host::feco::FecoError;
    match e {
        FecoError::Config { var } => format!("V-Launcher truyền thiếu hoặc sai cấu hình ({var})."),
        FecoError::ConsentRequired => "Cần đồng ý cấp quyền cho VietMail trong V-Launcher.".into(),
        FecoError::InvalidCode => {
            "Mã khởi chạy của V-Launcher đã hết hạn hoặc đã được dùng: mở lại VietMail từ V-Launcher.".into()
        }
        FecoError::Network(e) => error(e),
        FecoError::Rejected { status } => format!("Máy chủ V-Eco từ chối đăng nhập (HTTP {status})."),
        FecoError::InvalidResponse => "Máy chủ V-Eco trả lời không hợp lệ.".into(),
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
    fn filters_without_sieve_say_they_need_vietmail_open_and_only_touch_new_mail() {
        let gmail = rules_where(Some(false), "An@Gmail.com");
        assert!(gmail.starts_with("Với Gmail, bộ lọc chỉ chạy khi VietMail đang mở"), "{gmail}");
        assert!(gmail.contains("chỉ với thư mới"), "{gmail}");
        let outlook = rules_where(Some(false), "an@hotmail.com");
        assert!(outlook.starts_with("Với Outlook,") && outlook.contains("đang mở"), "{outlook}");
        let other = rules_where(Some(false), "an@company.edu.vn");
        assert!(other.starts_with("Với tài khoản này,") && other.contains("đang mở"), "{other}");
        // A Sieve (e.g. JMAP) account: the server runs them, so no "keep VietMail open".
        let sieve = rules_where(Some(true), "an@vietsoft.vn");
        assert!(sieve.contains("máy chủ") && !sieve.contains("đang mở") && !sieve.contains("chỉ"), "{sieve}");
        assert!(rules_where(None, "an@gmail.com").contains("Sieve"));
    }

    #[cfg(windows)]
    #[test]
    fn missing_dictation_says_windows_has_no_vietnamese_recognizer_and_points_to_voice_typing() {
        use vietmail_core_types::RequiredCapability;
        let text = error(&ErrorCode::CapabilityMissing { capability: RequiredCapability::SpeechRecognition });
        assert_eq!(text, DICTATION_NO_VIETNAMESE);
        assert!(text.contains("không cung cấp tiếng Việt"), "{text}");
        assert!(text.contains("Windows + H"), "{text}");
        for misleading in ["chưa có", "cài", "Cài", "micrô"] {
            assert!(!text.contains(misleading), "{misleading:?} suggests it can be installed: {text}");
        }
        assert!(DICTATION_UNAVAILABLE.contains("tiếng Việt") && DICTATION_UNAVAILABLE.contains("Windows + H"));
    }

    /// On macOS no sentence names Windows, its programs or its keys.
    #[cfg(target_os = "macos")]
    #[test]
    fn sentences_on_macos_name_macos() {
        use vietmail_core_types::RequiredCapability as C;
        let mut all = vec![
            DICTATION_UNAVAILABLE.to_owned(),
            compose::BODY_HINT_AI.to_owned(),
            crate::ai_compose::MENU.to_owned(),
            error(&ErrorCode::MicrophonePermissionDenied),
        ];
        all.extend([C::SpellChecker, C::SpeechRecognition, C::TextToSpeech].map(|capability| {
            error(&ErrorCode::CapabilityMissing { capability })
        }));
        all.extend(
            [
                PlatformService::GpgAgent,
                PlatformService::KeyStore,
                PlatformService::CertificateStore,
                PlatformService::Printing,
                PlatformService::CredentialStore,
                PlatformService::Browser,
                PlatformService::Notifications,
                PlatformService::RandomNumbers,
                PlatformService::SpeechRecognition,
                PlatformService::TextToSpeech,
            ]
            .map(platform_failure),
        );
        for text in all {
            for other in ["Windows", "Gpg4win", "Kleopatra", "Ctrl", "VietMail trên macOS chưa"] {
                assert!(!text.contains(other), "{other:?} in {text}");
            }
        }
    }

    #[test]
    fn ai_errors_point_to_the_ai_settings_and_never_to_a_local_model() {
        use vietmail_core_types::{InputField, RequiredCapability};
        let missing = error(&ErrorCode::CapabilityMissing { capability: RequiredCapability::AiAssistant });
        assert_eq!(missing, ai::NOT_SET_UP);
        assert!(missing.contains("Cài đặt › Trợ lý AI"));
        assert_eq!(error(&ErrorCode::InvalidInput { field: InputField::AiEndpoint }), ai::OFFICIAL_ONLY);
        assert!(ai::OFFICIAL_ONLY.contains("DeepSeek"), "OFFICIAL_ONLY names DeepSeek");
        assert_eq!(error(&ErrorCode::InvalidInput { field: InputField::AiApiKey }), ai::KEY_REJECTED);
        assert_eq!(error(&ErrorCode::InvalidInput { field: InputField::AiModel }), ai::MODEL_INVALID);
        let encrypted = error(&ErrorCode::EncryptedContentBlockedForCloudAi);
        for text in [missing, encrypted, ai::OFFICIAL_ONLY.to_owned(), ai::LEGACY.to_owned()] {
            for offered in ["Ollama", "LM Studio", "localhost", "127.0.0.1"] {
                assert!(!text.contains(offered), "{offered:?} in {text}");
            }
        }
    }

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
            (RequiredCapability::SpellChecker, if cfg!(windows) { "Thêm ngôn ngữ › Tiếng Việt" } else { "tiếng Việt" }),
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
        assert!(gpg.contains(&on_this_system("Gpg4win")) && gpg.contains("S/MIME vẫn hoạt động"), "{gpg}");
        let chain = error(&ErrorCode::PlatformFailure { service: PlatformService::CertificateStore });
        assert!(chain.contains("trust-anchors") && chain.contains("NEAC"), "{chain}");
        let print = error(&ErrorCode::PlatformFailure { service: PlatformService::Printing });
        assert!(print.contains("Xuất bản in (HTML)"), "{print}");
        for issue in [
            KeyTokenIssue::DeviceUnavailable,
            KeyTokenIssue::PinRequired,
            KeyTokenIssue::PinRejected,
            KeyTokenIssue::Cancelled,
        ] {
            let text = error(&ErrorCode::CryptoToken { issue });
            assert!(text.contains("token") || text.contains("PIN"), "{text}");
        }
        let missing =
            ErrorCode::CryptoRecipientKey { address: "binh@vietsoft.vn".into(), problem: RecipientKeyProblem::Missing };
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
            PlatformService::SpellChecker,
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
        for calendar in
            [CalendarSync::Synced, CalendarSync::Missing, CalendarSync::Failed { error: ErrorCode::NetworkUnavailable }]
        {
            let (text, _) = rsvp_queued(&calendar);
            assert!(text.starts_with("Đã xếp hàng phản hồi"), "{text}");
            assert!(!text.contains("Đã gửi"), "{text}");
        }
        assert!(rsvp_queued(&CalendarSync::Missing).0.contains("Mở trong VietCalendar"));
        assert!(
            rsvp_queued(&CalendarSync::Failed { error: ErrorCode::NetworkUnavailable }).1,
            "a calendar failure is an error toast"
        );
    }

    #[test]
    fn a_gmail_invitation_need_not_be_imported_when_google_is_connected() {
        let file = std::path::Path::new("Downloads").join("Lời mời - Họp.ics");
        let gmail = vietcalendar_import(&file, true);
        assert!(gmail.contains("Nếu ở đó đã nối Google, cuộc họp tự hiện"), "{gmail}");
        let other = vietcalendar_import(&file, false);
        assert!(!other.contains("Google"), "{other}");
        for text in [gmail, other] {
            assert!(text.contains("\"Lời mời - Họp.ics\"") && text.contains("thư mục Downloads"), "{text}");
        }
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

    fn cert_check(
        status: vietmail_engine::EInvoiceCertificateStatus,
        revocation_checked: bool,
    ) -> vietmail_engine::EInvoiceCertificateCheck {
        vietmail_engine::EInvoiceCertificateCheck {
            status,
            signer: Some(vietmail_ports::CertMetadata {
                subject: "CN=Công ty TNHH Hoa Sen\\, Chi nhánh 1,O=Hoa Sen,C=VN".into(),
                fingerprint_sha256: "ab".into(),
                not_before: UtcTimestamp::from_millis(1_700_000_000_000),
                // 2026-12-31 17:00 UTC = 2027-01-01 00:00 ICT.
                not_after: UtcTimestamp::from_millis(1_798_736_400_000),
            }),
            revocation_checked,
        }
    }

    #[test]
    fn invoice_certificates_name_the_signer_and_every_trust_state() {
        use crate::theme::Tone;
        use vietmail_engine::EInvoiceCertificateStatus as S;
        let seller =
            |status, checked| invoice_certificate(InvoiceSigner::Seller, &cert_check(status, checked)).unwrap();

        let (tone, pill, detail) = seller(S::Valid, true);
        assert_eq!((tone, pill.as_str()), (Tone::Ok, "Chữ ký người bán: hợp lệ"));
        assert_eq!(
            detail,
            on_this_system(
                "Chứng thư Công ty TNHH Hoa Sen, Chi nhánh 1 được xác minh tới tổ chức cấp tin cậy (kho Windows / NEAC) \
                 (hiệu lực đến 01/01/2027 00:00)."
            )
        );
        assert!(seller(S::Valid, false).2.ends_with("Chưa kiểm tra thu hồi chứng thư (ngoại tuyến)."));

        let expect = [
            (S::Untrusted, Tone::Wait, "Chữ ký người bán: chưa tin cậy"),
            (S::Expired, Tone::Bad, "Chữ ký người bán: hết hạn"),
            (S::Revoked, Tone::Bad, "Chữ ký người bán: đã thu hồi"),
            (S::Malformed, Tone::Bad, "Chữ ký người bán: không hợp lệ"),
            (S::Unavailable, Tone::Wait, "Chữ ký người bán: chưa kiểm tra"),
            (S::Missing, Tone::Wait, "Chữ ký người bán: không có"),
        ];
        for (status, tone, pill) in expect {
            let (t, p, detail) = seller(status, true);
            assert_eq!((t, p.as_str()), (tone, pill), "{status:?}");
            assert!(!detail.is_empty() && detail.ends_with('.'), "{status:?}: {detail}");
        }
        assert!(seller(S::Untrusted, true).2.contains("trust-anchors"));
        assert!(seller(S::Expired, true).2.contains("01/01/2027"));

        let cqt = |status| invoice_certificate(InvoiceSigner::TaxAuthority, &cert_check(status, true));
        assert_eq!(cqt(S::Missing), None, "no CQT block: nothing to show");
        assert_eq!(cqt(S::Valid).map(|(t, p, _)| (t, p)), Some((Tone::Ok, "Chữ ký CQT: hợp lệ".to_owned())));
        assert_eq!(cqt(S::Untrusted).map(|(t, _, _)| t), Some(Tone::Wait));

        let anonymous =
            vietmail_engine::EInvoiceCertificateCheck { status: S::Malformed, signer: None, revocation_checked: false };
        let (_, _, detail) = invoice_certificate(InvoiceSigner::Seller, &anonymous).unwrap();
        assert!(!detail.contains("  "), "no double space without a signer: {detail}");
    }

    #[test]
    fn common_names_come_from_rfc4514_subjects() {
        assert_eq!(common_name("CN=Tổng cục Thuế,O=Bộ Tài chính,C=VN"), "Tổng cục Thuế");
        assert_eq!(common_name("C=VN, O=A, cn = Công ty B "), "Công ty B");
        assert_eq!(common_name("CN=A\\, B,C=VN"), "A, B");
        assert_eq!(common_name("O=Không có CN"), "O=Không có CN");
    }

    #[test]
    fn launcher_and_oauth_failures_are_explained_in_vietnamese() {
        use vietmail_core_types::OAuthFailure;
        use vietmail_host::feco::FecoError;
        assert!(feco_error(&FecoError::InvalidCode).contains("V-Launcher"));
        assert!(feco_error(&FecoError::Rejected { status: 403 }).contains("HTTP 403"));
        assert!(feco_error(&FecoError::Config { var: "FECO_CLIENT_ID" }).contains("FECO_CLIENT_ID"));
        assert_eq!(
            feco_error(&FecoError::Network(ErrorCode::NetworkUnavailable)),
            error(&ErrorCode::NetworkUnavailable)
        );
        for reason in [
            OAuthFailure::StateMismatch,
            OAuthFailure::AccessDenied,
            OAuthFailure::InvalidResponse,
            OAuthFailure::TimedOut,
        ] {
            assert_eq!(error(&ErrorCode::OAuthFailed { reason }), oauth_failure(reason));
        }
        assert!(oauth_failure(OAuthFailure::TimedOut).contains("5 phút"));
    }

    #[test]
    fn send_and_general_errors_never_leak_raw_wire_codes() {
        use vietmail_core_types::{AccountId, EntityKind, InputField, LimitKind, Protocol};
        let cases = [
            ErrorCode::ServerRejected { protocol: Protocol::Smtp },
            ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Smtp },
            ErrorCode::AuthRequired { account: AccountId::new() },
            ErrorCode::SmtpAuthDisabledByTenant,
            ErrorCode::ProtocolViolation { protocol: Protocol::Imap },
            ErrorCode::InvalidInput { field: InputField::Draft },
            ErrorCode::InvalidInput { field: InputField::Address },
            ErrorCode::InvalidInput { field: InputField::Schedule },
            ErrorCode::LimitExceeded { limit: LimitKind::MessageSize },
            ErrorCode::NotFound { entity: EntityKind::OutboxItem },
            ErrorCode::InvalidTransition { from: "dispatching".into(), to: "removed".into() },
        ];
        for e in cases {
            for text in [error(&e), send_error(&e)] {
                assert!(!text.contains('{') && !text.contains('_'), "wire code leaked in {text:?} for {e:?}");
            }
        }
    }

    #[test]
    fn sync_status_wording_covers_normal_compact_sidebar_and_never_fakes_timestamps() {
        use crate::theme::Tone;
        use vietmail_core_types::Protocol;

        // 2026-12-15 03:25 UTC = 2026-12-15 10:25 ICT.
        let synced_at = UtcTimestamp::from_millis(1_797_305_100_000);
        let same_day = synced_at.saturating_add_millis(60_000);
        let next_day = synced_at.saturating_add_millis(86_400_000);

        // Pending (Active without any reliable sync completion yet): no timestamp at all.
        let (tone, normal, tip) = sync::header_pill(&sync::SyncDisplay::Pending, same_day, false);
        let (_, compact, _) = sync::header_pill(&sync::SyncDisplay::Pending, same_day, true);
        assert_eq!((tone, normal.as_str(), compact.as_str()), (Tone::Info, "Chưa đồng bộ", "Chưa đồng bộ"));
        assert!(!tip.contains(':'), "pending must not invent a clock time: {tip}");
        assert!(tip.contains("F5"));
        assert_eq!(sync::sidebar_badge(&sync::SyncDisplay::Pending), None);
        assert_eq!(sync::refresh_tooltip(&sync::SyncDisplay::Pending), "Làm mới (F5)");

        // Synced: uses Vietnam time from reliable signal only; shorter label in compact layout.
        let synced = sync::SyncDisplay::Synced { last_success: synced_at, ops_pending: 0 };
        let (tone, normal, tip) = sync::header_pill(&synced, same_day, false);
        let (_, compact, _) = sync::header_pill(&synced, same_day, true);
        assert_eq!((tone, normal.as_str(), compact.as_str()), (Tone::Ok, "Đã đồng bộ 10:25", "Đồng bộ 10:25"));
        assert!(tip.contains("15/12/2026 10:25") && tip.contains("F5") && !tip.contains("thao tác"));
        assert_eq!(sync::header_pill(&synced, next_day, false).1, "Đã đồng bộ 15/12");
        assert_eq!(sync::sidebar_badge(&synced), None);

        let synced_pending = sync::SyncDisplay::Synced { last_success: synced_at, ops_pending: 2 };
        assert!(sync::header_pill(&synced_pending, same_day, false).2.contains("Còn 2 thao tác"));

        // Syncing: with and without prior reliable timestamp.
        let syncing_fresh = sync::SyncDisplay::Syncing { last_success: None };
        let (tone, label, tip) = sync::header_pill(&syncing_fresh, same_day, true);
        assert_eq!((tone, label.as_str()), (Tone::Info, "Đang đồng bộ…"));
        assert!(!tip.contains("gần nhất"));
        assert_eq!(sync::sidebar_badge(&syncing_fresh), Some(("Đang đồng bộ…", Tone::Info)));
        assert!(sync::header_pill(&sync::SyncDisplay::Syncing { last_success: Some(synced_at) }, same_day, false)
            .2
            .contains("15/12/2026 10:25"));

        // Offline (detached) vs NetworkOffline (attached, retry via F5 supported).
        let local_offline = sync::SyncDisplay::Offline { can_reconnect_google: false };
        let (tone, label, tip) = sync::header_pill(&local_offline, same_day, false);
        assert_eq!((tone, label.as_str()), (Tone::Wait, "Ngoại tuyến"));
        assert!(!tip.contains("Google") && !tip.contains("gần nhất"));
        assert_eq!(sync::sidebar_badge(&local_offline), Some(("Ngoại tuyến", Tone::Wait)));
        assert!(sync::header_pill(&sync::SyncDisplay::Offline { can_reconnect_google: true }, same_day, false)
            .2
            .contains("Đăng nhập lại với Google"));

        let net_offline = sync::SyncDisplay::NetworkOffline { last_success: Some(synced_at) };
        let (tone, label, tip) = sync::header_pill(&net_offline, same_day, true);
        assert_eq!((tone, label.as_str()), (Tone::Wait, "Mất kết nối"));
        assert!(tip.contains("F5") && tip.contains("15/12/2026 10:25"));
        assert_eq!(sync::sidebar_badge(&net_offline), Some(("Mất kết nối", Tone::Wait)));
        assert_eq!(sync::refresh_tooltip(&net_offline), "Thử đồng bộ lại (F5)");

        // Sync error: plain Vietnamese, no raw wire codes, retry via F5.
        let err_code = ErrorCode::ServerTemporarilyUnavailable { protocol: Protocol::Imap };
        let sync_err = sync::SyncDisplay::Error { error: &err_code, last_success: None };
        let (tone, label, tip) = sync::header_pill(&sync_err, same_day, false);
        assert_eq!((tone, label.as_str()), (Tone::Bad, "Lỗi đồng bộ"));
        assert!(tip.contains("F5") && !tip.contains('{') && !tip.contains('_') && !tip.contains("gần nhất"));
        assert_eq!(sync::sidebar_badge(&sync_err), Some(("Lỗi đồng bộ", Tone::Bad)));
        assert_eq!(sync::refresh_tooltip(&sync_err), "Thử đồng bộ lại (F5)");

        // AuthRequired: normal vs compact label, Google vs non-Google guidance.
        let auth_gmail = sync::SyncDisplay::AuthRequired { can_reconnect_google: true, last_success: None };
        let (tone, normal, tip) = sync::header_pill(&auth_gmail, same_day, false);
        let (_, compact, _) = sync::header_pill(&auth_gmail, same_day, true);
        assert_eq!((tone, normal.as_str(), compact.as_str()), (Tone::Bad, "Cần đăng nhập lại", "Cần đăng nhập"));
        assert!(tip.contains("Đăng nhập lại với Google"));
        assert_eq!(sync::sidebar_badge(&auth_gmail), Some(("Cần đăng nhập", Tone::Bad)));
        assert_eq!(sync::refresh_tooltip(&auth_gmail), "Làm mới danh sách trên máy (F5)");

        let auth_other = sync::SyncDisplay::AuthRequired { can_reconnect_google: false, last_success: Some(synced_at) };
        let (_, _, tip_other) = sync::header_pill(&auth_other, same_day, false);
        assert!(tip_other.contains("Cài đặt › Tài khoản") && tip_other.contains("15/12/2026 10:25"));
    }
}
