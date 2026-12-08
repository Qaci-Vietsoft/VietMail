# Proposal: Email Module Core

## Why

Team cần xây dựng phân hệ **Email** cho ứng dụng desktop trên Windows kết hợp với mail server tự chủ **Stalwart**, đồng thời vẫn kết nối được các tài khoản ngoài (Gmail, Outlook/M365, IMAP/SMTP tiêu chuẩn).

Thay vì phụ thuộc WebView/Electron (nặng RAM, rủi ro XSS/tracking từ email HTML) hay các thư viện C khó build/vướng giấy phép trên Windows (`openssl`, `sequoia-openpgp` LGPL), thiết kế này tham khảo trực tiếp kiến trúc **pure-Rust của MailCraft** (`egui`/`eframe` + `wgpu`, `rustls`, HTML → display blocks, RustCrypto, `pgp` rPGP) kết hợp thế mạnh giao thức hiện đại của **Stalwart** (JMAP, Sieve, bộ lọc spam/phishing tích hợp, JMAP Sharing / IMAP ACL).

## What Changes

Khởi tạo toàn bộ đặc tả hành vi và thiết kế kỹ thuật cho 9 nhóm tính năng cốt lõi của phân hệ Email:

1. **Email Messaging:** Hộp thư đến, đọc thư HTML an toàn không WebView, soạn/trả lời/chuyển tiếp, cache offline bằng log + blob SHA-256.
2. **Multi-Account:** Quản lý nhiều tài khoản (Stalwart JMAP, Gmail, Outlook/M365, IMAP/SMTP + DNS SRV RFC 6186), lưu thông tin xác thực qua Windows Credential Manager.
3. **Email Threading:** Gom cuộc hội thoại ưu tiên server thread ID (`JMAP threadId`, `X-GM-THRID`, `Graph conversationId`) kết hợp fallback Union-Find tuyến tính.
4. **Folders, Labels & Rules:** Quản lý thư mục, nhãn (`keyword`, `X-GM-LABELS`), bộ lọc tự động bằng Sieve trên Stalwart kết hợp client-side rules cho tài khoản ngoài.
5. **Email Search:** Tìm kiếm offline không dấu tiếng Việt (`đ → d`) bằng inverted word index pure Rust, mở rộng tìm trên server qua JMAP/IMAP.
6. **Compose Automation:** Chữ ký (JMAP `Identity`), mẫu thư (`Templates`), hẹn giờ gửi và hoàn tác gửi (Outbox + `send_at` ở client, `SMTP FUTURERELEASE` trên Stalwart).
7. **Spam & Phishing Defense:** Tận dụng bộ lọc SPF/DKIM/DMARC của Stalwart kết hợp cảnh báo phía client (`Authentication-Results` trên cùng, Unicode TR39/Punycode, lệch link, magic bytes đính kèm).
8. **Email Encryption:** Ký và mã hóa S/MIME (RustCrypto + Windows Cert Store) và OpenPGP (`pgp` rPGP + `gpg-agent` Assuan) 100% pure Rust (MIT/Apache-2.0).
9. **Shared Mailbox:** Hộp thư dùng chung của nhóm trên Stalwart (JMAP Sharing / IMAP ACL), gửi thay mặt qua JMAP `Identity` nhóm, trạng thái xử lý bằng `keyword`.

## Capabilities

### New Capabilities

- `email-messaging`: Đọc, soạn, trả lời, chuyển tiếp, hiển thị HTML an toàn và lưu trữ offline.
- `multi-account`: Hỗ trợ nhiều tài khoản đa nhà cung cấp, tự động cấu hình và bảo mật token/mật khẩu.
- `email-threading`: Gom nhóm email thành chuỗi hội thoại nhất quán và chống gom nhầm.
- `folders-labels-rules`: Quản lý thư mục, nhãn và bộ lọc thư tự động trên server/client.
- `email-search`: Tìm kiếm nhanh offline (hỗ trợ tiếng Việt không dấu) và tìm kiếm mở rộng trên server.
- `compose-automation`: Chữ ký, mẫu thư, hẹn giờ gửi và hoàn tác gửi.
- `spam-phishing-defense`: Lọc thư rác trên server và phát hiện/cảnh báo lừa đảo phía client.
- `email-encryption`: Ký số, xác minh, mã hóa và giải mã thư theo chuẩn S/MIME và OpenPGP.
- `shared-mailbox`: Hộp thư dùng chung cho nhóm, phân quyền, gửi thay mặt và theo dõi trạng thái xử lý.

### Modified Capabilities

*(None — greenfield specification.)*

## Impact

- **Client architecture:** Xây dựng ứng dụng desktop Rust thuần (`egui`/`eframe` + `wgpu`), tách lớp theo mô hình MailCraft (không trộn UI với network/protocol).
- **Server dependency:** Yêu cầu triển khai Stalwart Mail Server hỗ trợ JMAP Core/Mail/Sieve/Sharing, IMAP4rev1 (ACL, UIDPLUS, MOVE), SMTP (`FUTURERELEASE`), và bộ lọc SPF/DKIM/DMARC/spam.
- **Licensing & Build (Windows):** Toàn bộ dependency cốt lõi dùng pure Rust (MIT/Apache-2.0), loại bỏ phụ thuộc build C OpenSSL và crate LGPL trên Windows.
- **Out of Scope (Giai đoạn này):** Calendar, Contacts, Tasks, import `.pst`/Exchange EWS/Zimbra, phiên bản mobile/web.
