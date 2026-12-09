//! The sample mailbox the demo opens on: an offline account whose mail shows what the engine
//! does without a server (conversations, search without accents, sender and link warnings,
//! blocked remote images, unsubscribe, attachment checks, Junk isolation).
//!
//! Written only into an empty data directory, so a real account is never mixed with it unless
//! the user adds one next to it.

use std::path::Path;

use base64::Engine as _;
use vietmail_core_types::{ErrorCode, Keyword, MailboxRole, UtcTimestamp};
use vietmail_host::seed::{Seed, SeedMessage};

/// The sample account's address. Its domain is the organisation's own: mail from elsewhere is
/// "external", and a look-alike of it is a homograph.
pub const SAMPLE_ADDRESS: &str = "an.nguyen@vietsoft.vn";

const MINUTE: i64 = 60_000;

/// One sample message.
struct Sample {
    folder: MailboxRole,
    minutes_ago: i64,
    keywords: &'static [&'static str],
    raw: Vec<u8>,
}

/// Seeds the sample mailbox when the store holds no account yet.
///
/// Returns whether it seeded.
///
/// # Errors
/// Storage errors (another VietMail process holds the store).
pub fn seed_if_empty(data_dir: &Path, now: UtcTimestamp) -> Result<bool, ErrorCode> {
    let seed = Seed::open(data_dir)?;
    if seed.has_accounts()? {
        return Ok(false);
    }
    let (account, _) = seed.account(SAMPLE_ADDRESS)?;
    for sample in samples() {
        let mailbox = seed.mailbox(account, sample.folder)?;
        let m = SeedMessage {
            from: "",
            subject: "",
            received_at: now.saturating_add_millis(-sample.minutes_ago * MINUTE),
            raw: &sample.raw,
            keywords: sample.keywords,
        };
        seed.message(account, mailbox, &m)?;
    }
    Ok(true)
}

/// Headers common to every sample, then `content` (its own `Content-Type` and body).
fn message(from: &str, to: &str, subject: &str, id: &str, refs: &[&str], extra: &str, content: &str) -> Vec<u8> {
    let mut head = format!("From: {from}\r\nTo: {to}\r\nSubject: {subject}\r\nMessage-ID: <{id}>\r\nMIME-Version: 1.0\r\n");
    if let Some(last) = refs.last() {
        head.push_str(&format!("In-Reply-To: <{last}>\r\nReferences: {}\r\n", refs.iter().map(|r| format!("<{r}>")).collect::<Vec<_>>().join(" ")));
    }
    head.push_str(extra);
    format!("{head}{content}").into_bytes()
}

fn plain(text: &str) -> String {
    format!("Content-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{}\r\n", text.replace('\n', "\r\n"))
}

fn html(text: &str, html: &str) -> String {
    format!(
        "Content-Type: multipart/alternative; boundary=\"alt\"\r\n\r\n--alt\r\n{}--alt\r\n\
         Content-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: 8bit\r\n\r\n{html}\r\n--alt--\r\n",
        plain(text)
    )
}

/// A text body with files attached (`(name, content type, bytes)`).
fn with_files(text: &str, files: &[(&str, &str, &[u8])]) -> String {
    let mut out = format!("Content-Type: multipart/mixed; boundary=\"mix\"\r\n\r\n--mix\r\n{}", plain(text));
    for (name, content_type, bytes) in files {
        let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
        out.push_str(&format!(
            "--mix\r\nContent-Type: {content_type}; name=\"{name}\"\r\nContent-Disposition: attachment; filename=\"{name}\"\r\n\
             Content-Transfer-Encoding: base64\r\n\r\n{encoded}\r\n"
        ));
    }
    out.push_str("--mix--\r\n");
    out
}

#[allow(clippy::too_many_lines)] // one literal per sample message reads best in one place
fn samples() -> Vec<Sample> {
    const ME: &str = "Nguyễn Văn An <an.nguyen@vietsoft.vn>";
    const BINH: &str = "Trần Thị Bình <binh.tran@vietsoft.vn>";
    const SEEN: &[&str] = &[Keyword::SEEN];
    let sprint = ["sprint12-1@vietsoft.vn", "sprint12-2@vietsoft.vn", "sprint12-3@vietsoft.vn"];
    vec![
        // A conversation across Inbox and Sent.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 300,
            keywords: SEEN,
            raw: message(BINH, ME, "Kế hoạch Sprint 12", sprint[0], &[], "", &plain(
                "Chào anh An,\n\nEm gửi kế hoạch Sprint 12: hoàn thiện đồng bộ IMAP, tìm kiếm tiếng Việt không dấu \
                 và màn hình soạn thư.\nAnh xem giúp em trước buổi họp chiều nay nhé.\n\nTrân trọng,\nBình")),
        },
        Sample {
            folder: MailboxRole::Sent,
            minutes_ago: 240,
            keywords: SEEN,
            raw: message(ME, BINH, "Re: Kế hoạch Sprint 12", sprint[1], &sprint[..1], "", &plain(
                "Chào Bình,\n\nAnh đồng ý với kế hoạch. Bổ sung thêm phần kiểm thử hoàn tác gửi thư.\n\nAn\n\n\
                 > Em gửi kế hoạch Sprint 12: hoàn thiện đồng bộ IMAP, tìm kiếm tiếng Việt không dấu")),
        },
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 35,
            keywords: &[],
            raw: message(BINH, ME, "Re: Kế hoạch Sprint 12", sprint[2], &sprint[..2], "", &plain(
                "Dạ em cập nhật rồi ạ. Họp lúc 14:00 tại phòng họp tầng 3.\n\nBình")),
        },
        // Internal mail with files: a PDF that opens, an executable that is blocked.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 90,
            keywords: &[],
            raw: message(
                "Phòng Kế toán <ketoan@vietsoft.vn>", ME, "Báo cáo tài chính quý 4", "bctc-q4@vietsoft.vn", &[], "",
                &with_files(
                    "Kính gửi anh An,\n\nPhòng Kế toán gửi báo cáo tài chính quý 4 trong tệp đính kèm.\n\nTrân trọng.",
                    &[("bao_cao_quy_4.pdf", "application/pdf", b"%PDF-1.7\n% VietMail sample\n%%EOF\n")],
                ),
            ),
        },
        // Pinned policy mail.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 60 * 24 * 3,
            keywords: &[Keyword::SEEN, Keyword::PINNED, Keyword::FLAGGED],
            raw: message("Phòng CNTT <it@vietsoft.vn>", ME, "Quy định bảo mật thông tin nội bộ", "it-policy@vietsoft.vn", &[], "", &html(
                "Quy định bảo mật: không mở tệp đính kèm lạ, kiểm tra người gửi trước khi bấm liên kết.",
                "<h2>Quy định bảo mật thông tin</h2><ol><li>Không mở tệp <b>.exe</b>, <b>.js</b>, <b>.docm</b> từ email.</li>\
                 <li>Kiểm tra <i>tên miền người gửi</i> trước khi bấm liên kết.</li><li>Báo cáo thư lừa đảo bằng nút \
                 <b>Báo cáo</b>.</li></ol><table border=1><tr><th>Mức</th><th>Ví dụ</th></tr><tr><td>Cao</td>\
                 <td>Yêu cầu mật khẩu</td></tr><tr><td>Trung bình</td><td>Tệp nén có mật khẩu</td></tr></table>",
            )),
        },
        // External sender (a university) writing in Vietnamese.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 150,
            keywords: &[],
            raw: message(
                "Phạm Thị Lan <lan.pham@daihoc-bachkhoa.edu.vn>", ME, "Mời tham dự hội thảo chuyển đổi số", "hoithao@daihoc-bachkhoa.edu.vn", &[], "",
                &plain("Kính gửi anh An,\n\nTrường trân trọng mời anh tham dự hội thảo chuyển đổi số giáo dục ngày 20/12.\n\nPhạm Thị Lan"),
            ),
        },
        // Look-alike domain (Cyrillic "о"), an address hidden in the display name, a link whose
        // text names another site, and an executable disguised as a PDF.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 20,
            keywords: &[],
            raw: message(
                "\"ketoan@vietsoft.vn\" <ketoan@vietsоft.vn>", ME, "[Khẩn] Xác nhận tài khoản nhận lương tháng 12", "phish-1@mail.example", &[], "",
                &format!(
                    "Content-Type: multipart/mixed; boundary=\"mix\"\r\n\r\n--mix\r\n{}--mix\r\n\
                     Content-Type: application/octet-stream; name=\"bang_luong.pdf.exe\"\r\n\
                     Content-Disposition: attachment; filename=\"bang_luong.pdf.exe\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}\r\n--mix--\r\n",
                    html(
                        "Tài khoản nhận lương của anh sẽ bị khóa. Xác nhận ngay.",
                        "<p>Tài khoản nhận lương của anh sẽ bị <b>khóa trong 24 giờ</b>.</p>\
                         <p>Xác nhận ngay tại <a href=\"http://vcb-xac-thuc.example/login\">https://vietcombank.com.vn/xac-thuc</a></p>",
                    ),
                    base64::engine::general_purpose::STANDARD.encode(b"MZ\x90\x00 sample"),
                ),
            ),
        },
        // Newsletter: remote images blocked, one-click unsubscribe offered.
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 60 * 26,
            keywords: SEEN,
            raw: message(
                "Bản tin Công nghệ <news@bantin-congnghe.example>", ME, "Bản tin công nghệ tháng 12", "news-12@bantin-congnghe.example", &[],
                "List-Unsubscribe: <https://bantin-congnghe.example/huy?u=an>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n",
                &html(
                    "Bản tin tháng 12: 5 xu hướng AI cho doanh nghiệp Việt.",
                    "<h1>Bản tin tháng 12</h1><img src=\"https://bantin-congnghe.example/banner.png\" alt=\"Ảnh bìa bản tin\">\
                     <p>5 xu hướng AI cho doanh nghiệp Việt năm 2027.</p><img src=\"https://tracker.example/open.gif\" width=1 height=1>",
                ),
            ),
        },
        // A student's request (for the student template demo on reply).
        Sample {
            folder: MailboxRole::Inbox,
            minutes_ago: 60 * 6,
            keywords: SEEN,
            raw: message(
                "Lê Minh <minh.le@student.daihoc-bachkhoa.edu.vn>", ME, "Xin xác nhận thực tập", "sv-minh@student.daihoc-bachkhoa.edu.vn", &[], "",
                &plain("Kính gửi anh An,\n\nEm là Lê Minh, sinh viên thực tập. Em xin giấy xác nhận thực tập để nộp cho nhà trường ạ.\n\nEm cảm ơn anh."),
            ),
        },
        // Junk: remote content stays blocked there whatever the sender settings.
        Sample {
            folder: MailboxRole::Junk,
            minutes_ago: 60 * 10,
            keywords: &[],
            raw: message(
                "Khuyến mãi <qua-tang@trung-thuong.example>", ME, "Chúc mừng! Bạn trúng thưởng iPhone", "spam-1@trung-thuong.example", &[], "",
                &html("Bấm vào đây để nhận quà.", "<p>Bấm <a href=\"http://trung-thuong.example/nhan\">vào đây</a> để nhận quà.</p><img src=\"https://trung-thuong.example/qua.png\">"),
            ),
        },
    ]
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

    use super::*;

    #[test]
    fn every_sample_parses_and_an_existing_store_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let now = UtcTimestamp::from_millis(1_796_688_000_000);
        assert!(seed_if_empty(dir.path(), now).unwrap());
        assert!(!seed_if_empty(dir.path(), now).unwrap(), "a second run must not add mail");
    }
}
