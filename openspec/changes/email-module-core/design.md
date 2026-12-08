# Technical Design: Email Module Core

## Context

Phân hệ Email được thiết kế theo mô hình **local-first desktop client** viết bằng **Rust** (tham khảo kiến trúc phân lớp và chuẩn an toàn đầu vào của **MailCraft**), kết hợp **Stalwart** làm mail server chính cho tổ chức và hỗ trợ thêm tài khoản ngoài (Gmail, Outlook/M365, IMAP/SMTP).

Toàn bộ dữ liệu từ bên ngoài (MIME, HTML, header, phản hồi server, đính kèm) được xem là **hostile input**: parser phải đặt giới hạn bộ nhớ/độ sâu, không panic trong mã production, và tuyệt đối không thực thi mã hay tự động gửi request ra Internet khi mở thư.

## Goals / Non-Goals

### Goals
- **Tech stack đơn giản, pure Rust, dễ build trên Windows:** Không dùng Electron/WebView2, không link C OpenSSL, không dùng crate LGPL.
- **An toàn mặc định khi đọc thư:** Chuyển HTML sang display blocks tĩnh; chặn toàn bộ script, CSS external URL, ảnh từ xa mặc định; chống giả mạo `Authentication-Results` và lookalike domain.
- **Trải nghiệm mượt khi offline:** Lưu metadata dạng append-only log + nội dung/đính kèm dạng content-addressed blob SHA-256; tìm kiếm offline tức thì hỗ trợ tiếng Việt không dấu (`đ/Đ → d`).
- **Tận dụng tối đa JMAP của Stalwart:** Đồng bộ nhanh theo state delta, Sieve server-side, JMAP Identity, JMAP Sharing cho hộp thư nhóm.
- **Kiến trúc tách lớp dễ test:** Tầng model/protocol/crypto không làm I/O trực tiếp, có thể kiểm thử bằng stand-in server và fixture.

### Non-Goals
- Không tích hợp WebView2/Chromium để render full CSS/JS email marketing.
- Không triển khai Exchange on-prem (EWS), Zimbra SOAP, POP3 hay import `.pst` trong phạm vi này.
- Không xây dựng các phân hệ Calendar, Contacts, Tasks trong change này.

## Architecture & Layered Crates

Tham khảo cấu trúc phân lớp của MailCraft (lớp trên chỉ gọi lớp dưới, không phụ thuộc ngược):

| Layer | Module / Crate | Trách nhiệm chính |
|---|---|---|
| L0 | `core-types`, `link`, `confusables` | Chuẩn hóa URL/Punycode (RFC 3492), bảng Unicode TR39 confusables, kiểm tra magic bytes, xử lý thời gian. |
| L1 | `model`, `html-blocks`, `search-index` | Mô hình mailbox, tài khoản, `ThreadIndex` (Union-Find), client rules, parser HTML → display blocks, inverted word index + tokenizer tiếng Việt. |
| L2 | `mime-codec`, `smime`, `openpgp` | Đọc/ghi MIME qua `mail-parser` & `mail-builder`; S/MIME qua RustCrypto (`cms`, `x509-cert`, `pkcs12`); OpenPGP qua `pgp` (rPGP). |
| L3 | `proto-jmap`, `proto-imap-smtp`, `proto-graph`, `net` | Client JMAP (RFC 8620/8621/9661), IMAP/SMTP, OAuth 2.0 + PKCE, Microsoft Graph (tùy chọn Outlook/M365), DNS SRV (RFC 6186), Assuan (`gpg-agent`), transport `rustls`. |
| L4 | `engine`, `storage` | Quản lý phiên làm việc, hàng đợi Outbox (`send_at`), điều phối đồng bộ 2 chiều, lưu trữ append-only log + SHA-256 blobs. |
| L5 | `platform-win` | Windows Credential Manager, Windows Certificate Store (`schannel`), mở trình duyệt OAuth, thông báo hệ thống. |
| L6 | `ui-egui` | Giao diện desktop trên `egui`/`eframe` + `wgpu`: cây thư mục/tài khoản, danh sách hội thoại, reading pane, composer, cảnh báo bảo mật. |

## Key Technical Decisions

### 1. Native UI (`egui`/`eframe` + `wgpu`) & Safe HTML Rendering
- **Decision:** Render toàn bộ UI bằng GPU qua `egui`/`eframe` + `wgpu`; email HTML được parse thành cây display blocks (đoạn văn, bảng cơ bản, danh sách, link, ảnh inline `cid:`) thay vì nhúng WebView2.
- **Rationale:** Loại bỏ hoàn toàn bề mặt tấn công XSS, tracking pixel qua CSS `url()`/`@font-face`/`@import`, tiết kiệm RAM và thời gian khởi động.
- **Trade-off:** Các email marketing dùng CSS layout quá phức tạp sẽ hiển thị tối giản hơn so với Chromium.

### 2. Offline Storage: Append-Only Log + SHA-256 Blobs
- **Decision:** Lưu metadata thư mục/thư dưới dạng bản ghi append-only log (có commit marker chống hỏng file khi crash, tự compact khi phình lớn); phần thân thư và đính kèm (> 1 KB) lưu thành file write-once đặt tên theo SHA-256.
- **Rationale:** Ghi cập nhật (đánh dấu đã đọc, gắn cờ) chỉ tốn vài trăm byte; tự động khử trùng lặp nội dung/đính kèm; an toàn khi mất điện đột ngột.
- **Alternative:** SQLite + FTS5 (đơn giản hơn nếu sau này cần phân trang trên mailbox > 100.000 thư mà không nạp hết metadata vào RAM). Thiết kế đóng gói sau trait `MailStore` để có thể thay đổi nếu cần.

### 3. Multi-Account Auth & Credential Storage
- **Decision:**
  - **Stalwart:** JMAP over HTTPS (Basic/Bearer hoặc OAuth 2.0) — giao thức ưu tiên; hỗ trợ IMAP/SMTP fallback.
  - **Gmail:** OAuth 2.0 + PKCE với XOAUTH2 cho IMAP/SMTP (`X-GM-THRID`, `X-GM-LABELS`).
  - **Outlook / M365:** OAuth 2.0 + PKCE qua Microsoft Graph hoặc XOAUTH2 IMAP/SMTP (tùy chính sách tenant).
  - **Server khác:** IMAP/SMTP over TLS/STARTTLS (không downgrade) + tự động dò bằng DNS SRV (RFC 6186).
  - **Lưu secret:** Windows Credential Manager. Do giới hạn kích thước blob ~2.5 KB trên Windows, chỉ lưu **refresh token** hoặc **master key** (dùng để mã hóa bộ token nếu vượt ngưỡng); access token chỉ giữ trong RAM.

### 4. Conversation Threading (Union-Find)
- **Decision:** Sử dụng cấu trúc Union-Find tuyến tính `O(N α(N))` tương tự `ThreadIndex` của MailCraft:
  1. Nếu có server thread ID (`JMAP threadId`, `Gmail X-GM-THRID`, `Graph conversationId`) → gom theo ID đó trong phạm vi tài khoản.
  2. Fallback theo RFC header: hai thư cùng tài khoản được gom khi có **cùng topic đã chuẩn hóa** (bỏ tiền tố `Re:`/`Fwd:`) **VÀ** có liên kết qua `Message-ID`, `In-Reply-To`, hoặc `References` (chỉ duyệt tối đa 32 `References` gần nhất, độ dài mỗi ID ≤ 998 byte).
- **Rationale:** Tránh lỗi gom nhầm của JWZ gốc khi hai email tự động không liên quan có cùng tiêu đề (vd: *"Hóa đơn"*).

### 5. Filtering: Stalwart Sieve + Client-Side Rules
- **Decision:** Với tài khoản Stalwart, đồng bộ và thực thi bộ lọc ngay trên server bằng **Sieve** qua **JMAP Sieve (RFC 9661)** hoặc **ManageSieve (RFC 5804)**. Với tài khoản ngoài không hỗ trợ Sieve (Gmail/Outlook/IMAP thường), chạy **client-side rules engine** trên thư mới tải về.

### 6. Offline & Server Search
- **Decision:** Xây dựng **inverted word index** lưu cạnh mailbox, dùng chung một tokenizer pure Rust cho cả lúc index và lúc truy vấn: chuyển chữ thường, bỏ dấu Unicode (NFD combining marks) và ánh xạ riêng **`đ`/`Đ` → `d`**; tách từ theo các trường `subject`, `from`, `to`, `cc`, `body`, `attachment`. Hỗ trợ cú pháp lọc (`from:`, `to:`, `has:attachment`, `is:unread`, `after:`). Khi người dùng yêu cầu tìm thư cũ chưa tải về, gọi `JMAP Email/query` hoặc `IMAP SEARCH`.

### 7. Signatures, Templates, Send Later & Undo Send
- **Decision:**
  - **Chữ ký:** Lưu cục bộ (HTML/rich text hoặc file), đồng bộ 2 chiều với Stalwart qua `JMAP Identity` (`htmlSignature`/`textSignature`).
  - **Mẫu thư:** Lưu dạng email mẫu trong thư mục `Templates` (đồng bộ qua JMAP/IMAP).
  - **Hẹn giờ gửi & Hoàn tác gửi (5–30s):** Dùng chung một cơ chế **Outbox + `send_at`** ở client (đánh dấu đang gửi xuống đĩa trước khi truyền để đảm bảo *at-most-once*, sống sót qua crash/restart). Với hẹn giờ gửi dài hạn trên tài khoản Stalwart, ưu tiên đẩy lên server qua **`SMTP FUTURERELEASE` (RFC 4865)** / JMAP delayed send để thư vẫn gửi đúng giờ ngay cả khi tắt máy; tài khoản ngoài tự động fallback sang Outbox client.

### 8. Anti-Spam & Client Phishing Verification
- **Decision:**
  - Server Stalwart đảm nhiệm kiểm tra SPF, DKIM, DMARC và phân loại spam thống kê, ghi kết quả vào header `Authentication-Results` và đưa thư rác vào Junk.
  - Client **chỉ tin header `Authentication-Results` trên cùng** có `authserv-id` khớp với chính server của tài khoản (chặn tấn công chèn header `dmarc=pass` giả).
  - Client hiển thị banner cảnh báo khi: `dmarc=fail` (hoặc `spf=fail` khi thiếu DMARC), tên hiển thị giả mạo địa chỉ khác, domain chứa Punycode/ký tự nhìn giống (Unicode TR39 confusables) so với liên hệ quen thuộc, text hiển thị của link lệch với domain đích `href`, hoặc đính kèm có đuôi thực thi/double extension/magic bytes nguy hiểm (`.exe`, `.bat`, `.ps1`, `.lnk`, `.iso`, `.html`, `.svg`).

### 9. Pure-Rust Cryptography (S/MIME & OpenPGP)
- **Decision:**
  - **S/MIME (RFC 8551):** Pure Rust bằng RustCrypto (`cms`, `x509-cert`, `der`, `pkcs12`, `rsa`, `p256`, `p384`, `aes-gcm`); xác thực chuỗi chứng thư qua **Windows Certificate Store (`schannel`)** dành riêng cho mục đích Email Protection (không tin CA web tùy tiện). Từ chối thuật toán yếu (MD5, SHA-1, RSA < 2048 bit).
  - **OpenPGP (RFC 3156 / 9580):** Pure Rust bằng **`pgp` (rPGP, MIT/Apache-2.0)** cho kiểm tra chữ ký, ký và mã hóa PGP/MIME; hỗ trợ giao tiếp **`gpg-agent` qua giao thức Assuan** để người dùng giữ khóa riêng/smartcard ngoài ứng dụng.

### 10. Shared Mailbox (Stalwart)
- **Decision:** Mô hình hóa mỗi hộp thư dùng chung như một tài khoản con gắn dưới tài khoản chính (tách biệt hoàn toàn cây thư mục, bộ đếm chưa đọc, Drafts, Sent Items và chữ ký).
  - Đồng bộ quyền truy cập qua **JMAP Sharing** (hoặc **IMAP ACL**, RFC 4314).
  - Trả lời/soạn thư trong hộp thư chung tự động chọn **JMAP `Identity` nhóm** và lưu bản sao đã gửi vào **Sent của hộp thư chung**.
  - Trạng thái xử lý nhóm (ví dụ: `$status_open`, `$status_pending`, `$status_done`, `$assigned_<user>`) lưu bằng JMAP/IMAP `keyword`; khi cập nhật qua JMAP dùng kiểm tra state (`ifInState`) để giảm xung đột ghi đồng thời.

## Risks / Trade-offs

| Rủi ro / Đánh đổi | Hướng giảm thiểu |
|---|---|
| Tự viết HTML → display blocks cho `egui` mất công và khó khớp 100% email marketing phức tạp | Tập trung hỗ trợ tốt tập con HTML email phổ biến (text, heading, link, list, table cơ bản, inline image `cid:`); đặt giới hạn fuzz-test chống DoS. |
| Append-only log nạp metadata vào RAM có thể chạm trần với mailbox cực lớn | Đặt cửa sổ đồng bộ (vd: giữ full body các thư gần đây, thư cũ tải theo yêu cầu) và trừu tượng hóa `MailStore` để sẵn sàng chuyển SQLite nếu cần. |
| Giới hạn 2.5 KB của Windows Credential Manager với OAuth token dài | Chỉ lưu refresh token hoặc lưu 32-byte master key trong Credential Manager để mã hóa token cục bộ. |
| Hẹn giờ gửi fallback ở client không chạy khi người dùng tắt máy | Ưu tiên `SMTP FUTURERELEASE` / JMAP trên Stalwart; hiển thị rõ trạng thái trên UI khi dùng fallback client cho tài khoản ngoài. |
| Xung đột gắn `keyword` trạng thái trên Shared Mailbox khi nhiều người thao tác cùng lúc | Áp dụng optimistic concurrency (`ifInState` của JMAP) và hiển thị cảnh báo tải lại nếu trạng thái đã thay đổi trên server. |

## Open Questions

- Có bắt buộc hỗ trợ **Microsoft Graph API** ngay từ MVP cho tài khoản Outlook/M365, hay giai đoạn 1 chỉ cần **XOAUTH2 IMAP/SMTP**?
- Quy ước chính xác danh sách `keyword` trạng thái xử lý của hộp thư nhóm (vd: `$status_new`, `$status_in_progress`, `$status_done`, `$assigned_*`) cần chốt với team vận hành trước khi code UI.
