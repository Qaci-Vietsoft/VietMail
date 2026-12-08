# Proposal: Email Module Core

## Why

Team cần xây dựng phân hệ **Email Core (L0–L5)** theo mô hình **local-first, UI-agnostic** trên Windows kết hợp với mail server tự chủ **Stalwart**, đồng thời kết nối được các tài khoản ngoài (Gmail, Outlook/M365, IMAP/SMTP tiêu chuẩn).

Sau khi phần Core ổn định và vượt qua kiểm thử, team sẽ bổ sung các yêu cầu/tính năng mở rộng và gắn **Frontend thống nhất** lên trên. Vì vậy, thiết kế tham khảo kiến trúc phân lớp, sans-IO và chuẩn an toàn hostile-input của **MailCraft**, áp dụng mô hình **Ports & Adapters** kết hợp **Engine Façade (Command/Query + Event stream)** để tách tuyệt đối Core khỏi UI, đồng thời loại bỏ hoàn toàn phụ thuộc C OpenSSL và crate LGPL/GPL trên Windows.

## What Changes

Hoàn thiện đặc tả hành vi, thiết kế kiến trúc Core-first và kế hoạch triển khai cho 9 nhóm năng lực cốt lõi của phân hệ Email:

1. **Email Messaging & Two-Way Sync:** Đọc thư HTML an toàn qua cây DisplayBlock (không WebView), soạn/trả lời/trả lời tất cả/chuyển tiếp, lưu trữ offline có phiên bản (append-only log + blob SHA-256) kèm hàng đợi thao tác chờ (`pending-ops`), đồng bộ hai chiều có xử lý xung đột và cửa sổ đồng bộ cấu hình được.
2. **Multi-Account:** Quản lý đa tài khoản cách ly (Stalwart JMAP, Gmail XOAUTH2 IMAP/SMTP, Outlook/M365 XOAUTH2 IMAP/SMTP, IMAP/SMTP + DNS SRV RFC 6186), phát hiện năng lực theo `AccountCapabilities`, lưu secret an toàn qua Windows Credential Manager.
3. **Email Threading:** Gom hội thoại ưu tiên server thread ID (`JMAP threadId`, Gmail `X-GM-THRID`) kết hợp fallback Union-Find tuyến tính có giới hạn chống DoS.
4. **Folders, Labels & Rules:** Quản lý cây thư mục hai chiều (tạo/đổi tên/di chuyển/xóa), mô hình nhãn phù hợp từng nhà cung cấp (không nhét Unicode trực tiếp vào JMAP/IMAP keyword), biên dịch Rule AST chung sang Sieve trên Stalwart (dùng `include` RFC 6609 và `:mailboxid` RFC 9042) và fallback client-side rules idempotent.
5. **Email Search:** Tìm kiếm offline không dấu tiếng Việt (`đ/Đ → d`) qua inverted word index pure Rust, ngôn ngữ truy vấn có cấu trúc (`from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `after:`, `before:`), mở rộng tìm trên server và khử trùng lặp.
6. **Compose Automation:** Chữ ký đồng bộ qua `JMAP Identity` (ghi nhận giới hạn 1 cặp chữ ký của JMAP, biến thể Reply lưu cục bộ), mẫu thư (`Templates`), máy trạng thái Outbox tường minh (`Pending` → `Dispatching` → `Sent`/`FailedRetryable`/`UncertainNeedsReview`) cho Hoàn tác gửi & Hẹn giờ gửi fallback, ưu tiên hẹn giờ phía server trên Stalwart (`SMTP FUTURERELEASE` / JMAP delayed submission) kèm khả năng hủy lịch gửi.
7. **Spam & Phishing Defense:** Lọc SPF/DKIM/DMARC/spam trên Stalwart, đọc duy nhất header `Authentication-Results` trên cùng khớp `authserv-id`, phát hiện Unicode TR39/Punycode/lệch link, chặn đính kèm nguy hiểm theo danh sách mở rộng thống nhất + magic bytes + làm sạch tên tệp hostile + ghi Windows Mark-of-the-Web (`Zone.Identifier`).
8. **Email Encryption:** Ký, xác minh (thống nhất 4 trạng thái `SignatureStatus`), mã hóa và giải mã S/MIME (RustCrypto CMS + Windows CNG cho khóa riêng + CryptoAPI Email Protection EKU chain verification) và OpenPGP (`pgp` rPGP + Gpg4win `gpg-agent` Assuan TCP+nonce), kèm phòng thủ EFAIL và xóa sạch bộ nhớ nhạy cảm.
9. **Shared Mailbox:** Hộp thư dùng chung trên Stalwart (JMAP Sharing / IMAP ACL), gửi thay mặt qua `Identity` nhóm + lưu `Drafts`/`Sent` chung, theo dõi trạng thái workflow bằng ASCII keyword không tiền tố `$` (`vm-status-*`, `vm-assignee-<principalId>`) kết hợp phát hiện xung đột chính xác (không xung đột giả khi thư khác thay đổi).

## Capabilities

### New Capabilities

- `email-messaging`: Đọc HTML an toàn, soạn/trả lời/chuyển tiếp, lưu trữ offline có versioning, đồng bộ hai chiều và xử lý xung đột.
- `multi-account`: Đa tài khoản đa nhà cung cấp, OAuth 2.0 + PKCE, DNS SRV, `AccountCapabilities`, lưu trữ secret an toàn.
- `email-threading`: Gom nhóm hội thoại theo server ID và fallback Union-Find tuyến tính chống DoS.
- `folders-labels-rules`: Cây thư mục hai chiều, mô hình nhãn chuẩn giao thức, Rule AST biên dịch Sieve và fallback client rules.
- `email-search`: Inverted word index tiếng Việt không dấu, truy vấn có cấu trúc và mở rộng tìm kiếm server.
- `compose-automation`: Chữ ký, mẫu thư, máy trạng thái Outbox an toàn, hoàn tác gửi và hẹn giờ gửi server/client.
- `spam-phishing-defense`: Lọc spam server, xác minh `Authentication-Results`, chống giả mạo domain/link và chặn đính kèm độc hại kèm Mark-of-the-Web.
- `email-encryption`: Ký/xác minh/mã hóa/giải mã S/MIME & OpenPGP pure Rust + Windows CNG/gpg-agent, phòng thủ EFAIL.
- `shared-mailbox`: Gắn hộp thư nhóm phân quyền, gửi thay mặt nhóm và cập nhật trạng thái cộng tác chống xung đột giả.

### Modified Capabilities

*(None — greenfield specification.)*

## Resolved Decisions (Pre-Implementation)

- **Microsoft Graph (OQ1):** Giai đoạn MVP dùng `XOAUTH2 IMAP/SMTP` cho Outlook/M365 (bắt rõ lỗi SMTP AUTH bị tắt `5.7.139`). Microsoft Graph được tách thành một OpenSpec change riêng sau này và cắm qua trait `MailBackend`.
- **Shared Mailbox Keywords (OQ2):** Dùng ASCII chữ thường không có tiền tố `$` (tránh xung đột không gian IANA): `vm-status-open`, `vm-status-pending`, `vm-status-done` (không có keyword nào = mới), `vm-assignee-<principalId>` (tối đa 1 người phụ trách), cấu hình hóa để team vận hành tùy chỉnh khi cần.
- **Core vs Frontend:** Toàn bộ Core (L0–L5) hoàn toàn độc lập với UI, giao tiếp qua `EngineFacade` (async Commands/Queries + `DomainEvent` stream + `ErrorCode` chuẩn hóa). Frontend thống nhất (hoặc vỏ `ui-egui` tối giản tạm thời) chỉ là adapter ở L6.

## Impact

- **Client architecture:** Workspace Rust thuần phân lớp chặt theo Ports & Adapters (`L0`–`L5` headless core + `L6` swappable frontend), chạy trên `tokio` runtime riêng cho Engine.
- **Server dependency:** Stalwart Mail Server (phiên bản được pin trong Phase 0 spike) hỗ trợ JMAP Core/Mail/Sieve/Sharing, IMAP4rev1 (CONDSTORE/QRESYNC/ACL/UIDPLUS/MOVE), SMTP (`FUTURERELEASE`), SPF/DKIM/DMARC/spam.
- **Licensing & Build (Windows):** 100% dependency đạt chính sách MIT/Apache-2.0/ISC (kiểm soát bằng `cargo-deny`), không phụ thuộc C OpenSSL và không dùng crate LGPL/GPL.
- **Out of Scope (Giai đoạn này):** Microsoft Graph API đầy đủ, Calendar, Contacts, Tasks, import `.pst`/Exchange EWS/Zimbra, thiết kế giao diện cuối cùng của Frontend thống nhất, phiên bản mobile/web.
