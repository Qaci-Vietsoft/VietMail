# Tasks: Email Module Core

## 1. Foundation, Storage & Transport

- [ ] 1.1 Khởi tạo workspace Rust phân lớp (`core-types`, `model`, `html-blocks`, `mime-codec`, `proto-jmap`, `proto-imap-smtp`, `engine`, `storage`, `platform-win`, `ui-egui`) với lint kiểm soát phụ thuộc lớp.
- [ ] 1.2 Triển khai tầng lưu trữ offline `storage` dạng append-only log kèm commit marker và thư mục blob content-addressed theo SHA-256 (tự phục hồi khi crash, hỗ trợ compact).
- [ ] 1.3 Tích hợp `rustls` + `rustls-platform-verifier` cho mọi kết nối HTTPS/JMAP và TLS/STARTTLS (từ chối downgrade xuống bản rõ).
- [ ] 1.4 Tích hợp `mail-parser` và `mail-builder` trong `mime-codec` để đọc/ghi RFC 5322, `multipart/alternative`, đính kèm và inline `cid:`.

## 2. Email Messaging & Safe HTML UI

- [ ] 2.1 Xây dựng parser `html-blocks` chuyển đổi email HTML sang display blocks an toàn (bỏ `<script>`, bỏ CSS external `url()`/`@import`, chặn ảnh từ xa mặc định, giới hạn bộ nhớ và độ sâu lồng nhau).
- [ ] 2.2 Triển khai giao diện cơ bản trên `egui`/`eframe` + `wgpu`: thanh tài khoản/thư mục, danh sách thư ảo hóa, khung đọc thư và nút cho phép tải ảnh thủ công.
- [ ] 2.3 Triển khai khung soạn thảo (New, Reply, Reply All, Forward, Drafts), tự động thiết lập `In-Reply-To`, `References` và đồng bộ cờ `\Answered` / `$Forwarded`.

## 3. Multi-Account & Authentication

- [ ] 3.1 Triển khai client JMAP (RFC 8620/8621) cho Stalwart (session, sync delta theo state, upload/download blob, `EmailSubmission`).
- [ ] 3.2 Triển khai luồng OAuth 2.0 + PKCE qua trình duyệt hệ thống + loopback redirect cho Gmail (`XOAUTH2`) và Outlook/M365 (`Microsoft Graph` hoặc `XOAUTH2`), hỗ trợ tự động làm mới access token.
- [ ] 3.3 Triển khai tự động dò máy chủ IMAP/SMTP bằng DNS SRV (RFC 6186) kèm biểu mẫu nhập tay dự phòng.
- [ ] 3.4 Tích hợp Windows Credential Manager trong `platform-win` (lưu refresh token gọn hoặc master key tránh giới hạn ~2.5 KB, đảm bảo không ghi secret vào log/file mailbox).

## 4. Threading, Folders, Labels & Filtering

- [ ] 4.1 Triển khai `ThreadIndex` sử dụng Union-Find tuyến tính: ưu tiên `JMAP threadId`, `X-GM-THRID`, `Graph conversationId`; fallback theo cùng chủ đề đã chuẩn hóa + `Message-ID`/`In-Reply-To`/`References` (giới hạn 32 mục, 998 byte/ID).
- [ ] 4.2 Triển khai quản lý thư mục hai chiều (JMAP patch `mailboxIds`, IMAP MOVE/UIDPLUS) và quản lý nhãn (`keywords` JMAP/IMAP, `X-GM-LABELS` Gmail).
- [ ] 4.3 Triển khai quản lý bộ lọc Sieve trên Stalwart qua JMAP Sieve (RFC 9661) / ManageSieve (RFC 5804).
- [ ] 4.4 Triển khai client-side rules engine chạy trên thư mới đồng bộ cho các tài khoản ngoài không hỗ trợ Sieve.

## 5. Offline & Server Search

- [ ] 5.1 Xây dựng tokenizer tiếng Việt (chuyển thường, bỏ dấu Unicode, ánh xạ `đ`/`Đ` → `d`) và inverted word index theo trường (`subject`, `from`, `to`, `cc`, `body`, `attachment`).
- [ ] 5.2 Triển khai parser cú pháp truy vấn (`from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `after:`, `before:`) và giao diện tìm kiếm cục bộ.
- [ ] 5.3 Tích hợp tìm kiếm mở rộng trên server qua `JMAP Email/query` và `IMAP SEARCH`, khử trùng lặp với kết quả cục bộ và tải đầy đủ thư khi người dùng mở.

## 6. Signatures, Templates, Send Later & Undo Send

- [ ] 6.1 Triển khai quản lý chữ ký (HTML/rich text/file) cho từng tài khoản (phân biệt thư mới và trả lời/chuyển tiếp) và đồng bộ qua `JMAP Identity`.
- [ ] 6.2 Triển khai quản lý mẫu thư (Templates) đồng bộ qua thư mục `Templates` trên JMAP/IMAP.
- [ ] 6.3 Triển khai hàng đợi Outbox kèm `send_at` ở client cho cả Hoàn tác gửi (5–30s) và Hẹn giờ gửi fallback (đánh dấu đang gửi xuống đĩa trước khi truyền để đảm bảo *at-most-once*).
- [ ] 6.4 Triển khai hẹn giờ gửi trên server Stalwart qua `SMTP FUTURERELEASE` (RFC 4865) / JMAP delayed submission.

## 7. Spam & Phishing Defense

- [ ] 7.1 Cấu hình và kiểm thử nhận kết quả lọc SPF, DKIM, DMARC, spam thống kê từ Stalwart; tự động ẩn ảnh đính kèm trong thư mục `Junk`.
- [ ] 7.2 Triển khai trình đọc `Authentication-Results` chỉ tin header trên cùng khớp `authserv-id` của máy chủ tài khoản và hiển thị banner cảnh báo đỏ khi `dmarc=fail` / `spf=fail`.
- [ ] 7.3 Triển khai phát hiện giả mạo tên hiển thị, Punycode (RFC 3492), Unicode TR39 confusables và sai lệch giữa text hiển thị với `href` của liên kết.
- [ ] 7.4 Triển khai kiểm tra tệp đính kèm theo double extension và magic bytes để chặn mở trực tiếp các định dạng thực thi/nguy hiểm.

## 8. S/MIME & OpenPGP Cryptography

- [ ] 8.1 Triển khai module `smime` pure Rust bằng RustCrypto (`cms`, `x509-cert`, `der`, `pkcs12`, `rsa`, `p256`, `p384`, `aes-gcm`) kết hợp `schannel` đọc Windows Certificate Store (từ chối MD5, SHA-1, RSA < 2048 bit).
- [ ] 8.2 Triển khai module `openpgp` bằng `pgp` (rPGP) hỗ trợ ký, xác minh (4 trạng thái rõ ràng), mã hóa và giải mã PGP/MIME (RFC 3156 / 9580).
- [ ] 8.3 Triển khai giao tiếp `gpg-agent` qua giao thức Assuan (`PKSIGN`/`PKDECRYPT`) và kiểm soát xóa bộ nhớ nhạy cảm bằng `zeroize`.

## 9. Shared Mailbox (Stalwart)

- [ ] 9.1 Triển khai phát hiện và gắn Shared Mailbox qua JMAP Sharing / IMAP ACL (RFC 4314) thành nhánh hộp thư con riêng dưới tài khoản chính, tôn trọng quyền chỉ đọc/ghi.
- [ ] 9.2 Triển khai tự động chọn JMAP `Identity` nhóm khi soạn/trả lời trong hộp thư chung và lưu Drafts/Sent vào đúng hộp thư chung.
- [ ] 9.3 Triển khai gắn và đồng bộ trạng thái xử lý nhóm bằng `keyword` kết hợp kiểm soát xung đột `ifInState` trên JMAP.

## 10. Verification & Quality Gates

- [ ] 10.1 Viết unit test và property/fuzz test cho parser HTML, MIME, `ThreadIndex`, `Authentication-Results`, S/MIME, OpenPGP và tokenizer tiếng Việt.
- [ ] 10.2 Viết integration test với in-process stand-in server (JMAP, IMAP/SMTP, OAuth) và kiểm thử thực tế với Stalwart Mail Server.
- [ ] 10.3 Kiểm tra tuân thủ giấy phép (không có crate LGPL/GPL hoặc phụ thuộc C OpenSSL khi build trên Windows).
