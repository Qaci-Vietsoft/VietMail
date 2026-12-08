# Technical Design: Email Module Core

## Context

Phân hệ Email Core được thiết kế theo mô hình **local-first, UI-agnostic Rust core** (tham khảo kiến trúc phân lớp, sans-IO và kỷ luật an toàn hostile-input của **MailCraft**), kết hợp **Stalwart** làm mail server chính và hỗ trợ tài khoản ngoài (Gmail, Outlook/M365, IMAP/SMTP tiêu chuẩn).

Toàn bộ dữ liệu từ bên ngoài (MIME, HTML, header, tên tệp, phản hồi server, chứng thư, đính kèm) được xem là **hostile input**: mọi parser có giới hạn bộ nhớ/độ sâu/số lượng rõ ràng, cấm `panic!`/`unwrap()` trên dữ liệu ngoài, không thực thi script hay tự động mở kết nối mạng khi mở thư.

## Goals / Non-Goals

### Goals
- **Core tách tuyệt đối khỏi Frontend (UI-Agnostic):** Toàn bộ L0–L5 biên dịch và kiểm thử độc lập không có bất kỳ dependency đồ họa nào; cung cấp `EngineFacade` ổn định (Command/Query + Event stream + serde DTO + typed `ErrorCode`) để ghép Frontend thống nhất sau này.
- **Phân lớp không đảo phụ thuộc (Ports & Adapters):** Mọi giao tiếp OS/I/O được đảo ngược qua trait trong `ports` (L0); `platform-win` (L5) cài đặt adapter và được nối tại composition root.
- **Pure Rust, sạch giấy phép, dễ build trên Windows:** Không dùng WebView2/Electron, không link C OpenSSL (`openssl-sys`), không dùng crate GPL/LGPL, kiểm soát tự động bằng `cargo-deny`.
- **Đồng bộ hai chiều bền bỉ & rõ luật xung đột:** Hàng đợi `pending-ops` idempotent, xử lý `UIDVALIDITY`/`cannotCalculateChanges`/xóa trên server/xung đột nháp, push qua IDLE/EventSource, và chống xung đột giả trên Shared Mailbox.
- **An toàn mặc định & Phòng thủ EFAIL/Phishing:** HTML → DisplayBlock tĩnh, chặn ảnh từ xa, đọc `Authentication-Results` trên cùng, kiểm tra đính kèm + Mark-of-the-Web, ký/giải mã S/MIME qua Windows CNG và OpenPGP qua rPGP/`gpg-agent`.

### Non-Goals
- Không thiết kế layout/UX hoàn chỉnh của Frontend thống nhất trong change này (chỉ xây `EngineFacade`, CLI headless kiểm thử và tùy chọn vỏ `ui-egui` siêu mỏng).
- Không triển khai Microsoft Graph API đầy đủ (tách thành change riêng sau MVP), Exchange EWS, Zimbra SOAP, POP3 hay import `.pst`.
- Không xây dựng phân hệ Calendar, Contacts, Tasks trong change này.

## Architecture & Layered Crates (Ports & Adapters)

Quy tắc phụ thuộc một chiều nghiêm ngặt: **crate ở layer `N` chỉ được phụ thuộc crate ở layer `< N`** (kiểm tra tự động bằng `cargo xtask layers`). Giao thức ở L2/L3 viết theo kiểu **sans-IO**; mọi I/O thực tế nằm ở `net` (L3/L4) hoặc adapter `platform-win` (L5) và được tiêm qua trait ở `ports` (L0) tại composition root (`apps/*`).

| Layer | Crate | Trách nhiệm chính | Quy tắc `unsafe` |
|---|---|---|---|
| L0 | `core-types` | Kiểu định danh ổn định (`AccountId`, `MailboxId`, `MessageId`, `ThreadId`, `DraftId`, `OutboxItemId`, `RuleId`), `AccountCapabilities`, `ErrorCode`, `SignatureStatus`, `DisplayBlock`, thời gian UTC. | `#![forbid(unsafe_code)]` |
| L0 | `ports` | Các trait biên giới (Ports): `MailStore`, `MailBackend`, `SecretStore`, `CertChainVerifier`, `KeyProvider`, `BrowserLauncher`, `Notifier`, `Clock`, `AttachmentFileWriter`. | `#![forbid(unsafe_code)]` |
| L0 | `link`, `confusables` | Chuẩn hóa URL/Punycode (RFC 3492), bảng Unicode TR39 confusables, kiểm tra magic bytes, danh sách đuôi nguy hiểm thống nhất, chuẩn hóa/làm sạch tên tệp hostile. | `#![forbid(unsafe_code)]` |
| L1 | `model` | Mô hình mailbox, tài khoản, `ThreadIndex` (Union-Find), Rule AST thống nhất + trình biên dịch Sieve + bộ thực thi client rules, bộ phân tích `Authentication-Results` & phishing warnings. | `#![forbid(unsafe_code)]` |
| L1 | `html-blocks` | Parser HTML → cây `DisplayBlock` tĩnh (chặn `<script>`, CSS external URL, giới hạn độ sâu ≤ 32, kích thước HTML ≤ 2 MiB, ảnh inline ≤ 16 MiB / 4096×4096 px). | `#![forbid(unsafe_code)]` |
| L1 | `search-index` | Tokenizer tiếng Việt (chữ thường, NFD bỏ dấu, `đ/Đ → d`), inverted word index theo trường, parser truy vấn có cấu trúc. | `#![forbid(unsafe_code)]` |
| L2 | `mime-codec` | Đọc/ghi RFC 5322, `multipart/alternative`, `message/rfc822`, đính kèm & inline `cid:` qua `mail-parser` và `mail-builder` (thuần bytes, sans-IO). | `#![forbid(unsafe_code)]` |
| L2 | `smime` | Dựng/đọc CMS SignedData & EnvelopedData/AuthEnvelopedData (RustCrypto `cms`, `x509-cert`, `der`, `aes`, `cbc`, `aes-gcm`, `rsa`/`p256`/`p384` cho verify). Gọi `ports::KeyProvider` và `ports::CertChainVerifier` (không phụ thuộc L5). | `#![forbid(unsafe_code)]` |
| L2 | `openpgp` | Ký, xác minh, mã hóa, giải mã PGP/MIME (RFC 3156/9580) qua `pgp` (rPGP, `default-features = false`), kiểm tra MDC, gọi `ports::KeyProvider` khi ủy quyền `gpg-agent`. | `#![forbid(unsafe_code)]` |
| L2 | `proto-jmap`, `proto-imap-smtp` | Máy trạng thái & codec **sans-IO** cho JMAP (RFC 8620/8621/9661/Sharing/EventSource), IMAP4rev1 (CONDSTORE/QRESYNC/ACL/MOVE/UIDPLUS/IDLE/Gmail extensions), SMTP (`FUTURERELEASE` RFC 4865, XOAUTH2), ManageSieve (RFC 5804). | `#![forbid(unsafe_code)]` |
| L3 | `net` | Transport mạng bất đồng bộ trên `tokio` + `rustls` (`ring` provider, `rustls-platform-verifier`) + `hickory-resolver` (DNS SRV RFC 6186) + HTTP/2 client cho JMAP/OAuth; cài đặt `ports::MailBackend` cho JMAP và IMAP/SMTP. | `#![forbid(unsafe_code)]` |
| L3 | `storage` | Cài đặt `ports::MailStore`: append-only log có header phiên bản & commit marker + thư mục SHA-256 blobs + hàng đợi bền vững `pending-ops` & `outbox`. | `#![forbid(unsafe_code)]` |
| L4 | `engine` | `EngineFacade` chạy trên `tokio` runtime riêng: điều phối command/query, event bus, đồng bộ hai chiều & xử lý xung đột, Outbox worker, OAuth orchestrator, Shared Mailbox workflow, gọi các trait từ `ports`. | `#![forbid(unsafe_code)]` |
| L5 | `platform-win` | Adapter Windows cài đặt các trait của `ports`: Windows Credential Manager (`SecretStore`), Windows CNG `NCryptSignHash`/`NCryptDecrypt` (`KeyProvider`), CryptoAPI `CertGetCertificateChain` Email Protection EKU (`CertChainVerifier`) & `PFXImportCertStore`, Gpg4win `S.gpg-agent` TCP+nonce Assuan, ghi ADS `Zone.Identifier` Mark-of-the-Web (`AttachmentFileWriter`), mở trình duyệt OAuth (`BrowserLauncher`). | `unsafe` cô lập tối thiểu + comment `// SAFETY:` |
| L6 | `ui-egui` *(tùy chọn/mỏng)* | Vỏ tham chiếu siêu mỏng trên `egui`/`eframe` + `wgpu` (có fallback `glow` cho VM/RDP), chỉ gọi `EngineFacade` và render `DomainEvent`. Có thể thay thế hoàn toàn bởi Frontend thống nhất. | `#![forbid(unsafe_code)]` |
| Apps | `vietmail-cli`, `vietmail`, `xtask` | Composition root: nối `platform-win` + `storage` + `net` vào `engine`; `vietmail-cli` phục vụ chạy/test headless; `xtask` kiểm tra `layers`, `cargo-deny`, CI gates. | `#![forbid(unsafe_code)]` |

## Key Technical Decisions

### 1. Core–Frontend API Contract (`EngineFacade`)
- **Decision:** Mọi tương tác giữa Frontend (thống nhất hoặc CLI) và Core đi qua một hợp đồng bất đồng bộ duy nhất trên `tokio`:
  - **Commands & Queries:** `engine.execute(Command) -> Result<CommandResult, EngineError>` và `engine.query(Query) -> Result<QueryResult, EngineError>`.
  - **Events:** `engine.subscribe() -> Receiver<DomainEvent>` (vd: `SyncProgress`, `MailboxUpdated`, `MessageArrived`, `OutboxStateChanged`, `ConflictDetected`, `AuthRequired`).
  - **DTO & Error Contract:** Toàn bộ đầu vào/đầu ra `#[derive(Serialize, Deserialize)]`, dùng ID ổn định và `ErrorCode` enum có cấu trúc kèm dữ liệu tham số (không trả thông báo lỗi tiếng Việt dạng chuỗi cứng từ Core — tầng Frontend chịu trách nhiệm bản địa hóa).
  - **Capabilities-Driven UI:** Mỗi tài khoản trả về `AccountCapabilities` (`sieve`, `delayed_send: Option<u64>`, `sharing`, `label_model`, `server_threading`, `push_mode`), giúp Frontend bật/tắt nút tính năng dựa theo năng lực thay vì hardcode theo tên nhà cung cấp.
- **Rationale:** Bảo đảm Frontend thống nhất (kể cả viết bằng framework khác hoặc gắn qua IPC/FFI/Tauri sau này) dùng lại 100% Core mà không đổi kiến trúc.

### 2. Identity Model, Versioned Offline Storage & Decrypted Data Hygiene
- **Decision:**
  - **Định danh nội bộ tách rời ID server:** Mỗi thư có `MessageId` nội bộ ổn định (UUIDv7) gắn với `AccountId`, ánh xạ sang định danh server (`JmapEmailId(String)`, `ImapUid { uidvalidity: u32, uid: u32 }`, hoặc `GmailMsgId(u64)`). Đổi `UIDVALIDITY` hoặc di chuyển thư IMAP không làm vỡ tham chiếu nội bộ khi còn khớp được bằng `X-GM-MSGID` / `Message-ID` + hash.
  - **Versioned Append-Only Log + SHA-256 Blobs:** File log bắt đầu bằng magic bytes + `format_version: u32` (phục vụ migration về sau); mỗi giao dịch kết thúc bằng bản ghi commit kèm CRC32; khi crash giữa chừng, các bản ghi sau commit cuối hợp lệ bị bỏ qua. Thân thư và đính kèm > 1 KiB lưu write-once theo SHA-256 để tự động khử trùng lặp.
  - **Mục tiêu quy mô & Cửa sổ đồng bộ:** Mục tiêu vận hành mượt tới 200.000 thư; thân thư nạp lười (lazy load) từ blob theo nhu cầu; cửa sổ đồng bộ toàn văn mặc định **90 ngày** (cấu hình được theo tài khoản), thư cũ hơn chỉ giữ metadata hoặc tải theo yêu cầu khi mở/tìm kiếm server.
  - **Chính sách dữ liệu giải mã (EFAIL & At-Rest Hygiene):** Bản rõ đã giải mã từ thư S/MIME hoặc OpenPGP **chỉ giữ trong RAM khi đang xem** (không ghi bản rõ xuống blob đĩa và không lập chỉ mục vào `search-index` dạng bản rõ). Đóng gói hoàn toàn sau trait `MailStore` để sẵn sàng bổ sung backend SQLite/SQLCipher nếu team yêu cầu mã hóa toàn bộ kho offline về sau.

### 3. Two-Way Sync & Conflict Resolution Rules
- **Decision:**
  - **Hàng đợi thao tác chờ (`pending-ops`):** Mọi thao tác offline/online của người dùng được ghi bền vững trước dưới dạng operation **idempotent**: `SetKeyword(msg, kw)`, `UnsetKeyword(msg, kw)`, `PatchMailboxes { add, remove }`, `DeleteMessage(msg)`, `UpsertDraft(draft)`. Khi gửi lên server, ưu tiên gửi delta patch thay vì ghi đè toàn bộ tập nhãn/thư mục.
  - **Xóa/Di chuyển trên server (Server Wins Existence):** Nếu một thư đã bị xóa vĩnh viễn trên server trước khi `pending-ops` cục bộ kịp đẩy lên, thao tác đánh dấu/gắn nhãn trên thư đó được hủy gọn (không crash, không hồi sinh thư đã xóa) và đồng bộ trạng thái xóa về local.
  - **IMAP Sync & Gmail Deduplication:**
    - Sử dụng `CONDSTORE`/`QRESYNC` (RFC 7162) khi server hỗ trợ để tải delta cờ/trạng thái; khi `UIDVALIDITY` thay đổi, xóa ánh xạ UID cũ của thư mục đó và đồng bộ lại toàn bộ thư mục.
    - Với Gmail IMAP, một email có thể xuất hiện ở nhiều thư mục (label); khử trùng lặp ở local theo `X-GM-MSGID`, và thao tác "Move" được thực hiện bằng cách thêm label đích + gỡ label nguồn.
  - **JMAP Sync:** Dùng `Email/changes` theo `state`; khi server trả `cannotCalculateChanges`, tự động chuyển sang đồng bộ lại có giới hạn theo cửa sổ đồng bộ hiện tại.
  - **Xung đột bản nháp trên 2 thiết bị:** Khi đồng bộ phát hiện bản nháp trên server đã đổi khác với bản gốc cục bộ đang sửa, giữ lại cả hai (lưu bản cục bộ thành bản nháp xung đột mới và phát sự kiện `ConflictDetected`), tuyệt đối không âm thầm ghi đè mất nội dung người dùng đang soạn.
  - **Push Realtime:** Dùng `IMAP IDLE` (RFC 2177) cho Inbox tài khoản IMAP và JMAP `EventSource`/WebSocket (RFC 8887) cho Stalwart, kèm exponential backoff + jitter khi rớt mạng.

### 4. Multi-Account Auth, TLS & Credential Storage
- **Decision:**
  - **Stalwart:** JMAP over HTTPS (Basic/Bearer hoặc OAuth 2.0) là giao thức ưu tiên; hỗ trợ IMAP/SMTP fallback.
  - **Gmail (MVP):** OAuth 2.0 + PKCE (RFC 7636) qua trình duyệt hệ thống + loopback redirect (`127.0.0.1` cổng động) với `XOAUTH2` cho IMAP/SMTP (`X-GM-THRID`, `X-GM-MSGID`, `X-GM-LABELS`). *(Lưu ý phân phối: scope `https://mail.google.com/` là restricted scope — triển khai nội bộ Workspace dùng app Internal; phân phối công khai yêu cầu Google verification/CASA).*
  - **Outlook / M365 (MVP — chốt OQ1):** OAuth 2.0 + PKCE với `XOAUTH2` cho IMAP/SMTP. Nếu tenant tắt SMTP AUTH (lỗi `5.7.139`), Core trả về `ErrorCode::SmtpAuthDisabledByTenant` rõ ràng để hướng dẫn admin bật lại (hoặc bật module Microsoft Graph ở change sau).
  - **Server khác:** IMAP/SMTP over TLS/STARTTLS (từ chối downgrade xuống bản rõ) + dò tự động bằng `hickory-resolver` qua DNS SRV (RFC 6186).
  - **TLS & License Hygiene:** Dùng `rustls` (crypto provider `ring`) + `rustls-platform-verifier` (kiểm soát bằng `cargo-deny`: cấm `openssl-sys`, cấm crate GPL/LGPL).
  - **Lưu secret (`platform-win`):** Lưu trong Windows Credential Manager; do giới hạn ~2.5 KiB trên Windows, lưu 32-byte master key trong Credential Manager để mã hóa (AES-256-GCM) tập refresh token cục bộ khi cần, hoặc lưu trực tiếp refresh token nếu dưới ngưỡng. Access token chỉ tồn tại trong RAM và được bọc `zeroize`.

### 5. Conversation Threading (Union-Find)
- **Decision:** `ThreadIndex` tuyến tính `O(N α(N))`:
  1. Ưu tiên server thread ID trong phạm vi từng tài khoản (`JMAP threadId`, Gmail `X-GM-THRID`).
  2. Fallback cho IMAP thường: hai thư cùng tài khoản được gom khi có **cùng chủ đề đã chuẩn hóa** (bỏ lặp tiền tố `Re:`, `Fwd:`, `Fw:`, `[...]`) **VÀ** có liên kết qua `Message-ID`, `In-Reply-To` hoặc `References` (đọc tối đa **32** `References` gần nhất, độ dài mỗi ID ≤ **998** byte; bỏ qua tự tham chiếu vòng lặp).

### 6. Labels, Folders & Unified Rule AST (Sieve + Client Fallback)
- **Decision:**
  - **Mô hình nhãn đúng chuẩn giao thức (tránh lỗi Unicode vào keyword):**
    - `JmapMultiMailbox` (Stalwart): Nhãn người dùng (hỗ trợ đầy đủ Unicode như `"Quan trọng"`, `"Tài chính"`) được quản lý bằng **JMAP Mailbox** (một thư thuộc nhiều `mailboxIds` cùng lúc); `keywords` chỉ dùng cho cờ hệ thống (`$seen`, `$flagged`, `$answered`, `$forwarded`) và keyword workflow ASCII (`vm-*`).
    - `GmailLabels` (Gmail): Ánh xạ sang `X-GM-LABELS` (mã hóa UTF-7/UTF-8 theo chuẩn Gmail IMAP).
    - `ImapKeywords` (IMAP thường): Ánh xạ tên hiển thị Unicode sang keyword ASCII hợp lệ dạng `vm-label-<slug>` kèm bảng ánh xạ tên hiển thị.
  - **Rule AST thống nhất:** Định nghĩa một `RuleAst` duy nhất trong `model`.
    - Trên Stalwart (`capabilities.sieve == true`): biên dịch `RuleAst` sang Sieve (RFC 5228) dùng `:mailboxid` (RFC 9042, không gãy khi đổi tên thư mục) và quản lý qua cơ chế `include` (RFC 6609) trong một script con riêng (`vietmail-rules.sieve`) để **không ghi đè** kịch bản vacation/Sieve sẵn có của người dùng; đẩy qua JMAP Sieve (RFC 9661) hoặc ManageSieve (RFC 5804).
    - Trên tài khoản ngoài: thực thi `RuleAst` cục bộ chỉ trên thư mới vượt mốc **high-water mark** (thời điểm tạo rule / trạng thái sync gần nhất), giới hạn ngân sách **200 ms/thư**, chỉ cho phép các hành động **idempotent** (gắn nhãn, chuyển thư mục, đánh dấu đã đọc/gắn cờ — cấm auto-forward ở client để tránh gửi trùng khi chạy nhiều máy).

### 7. Offline & Server Search
- **Decision:** Inverted word index pure Rust lưu cạnh mailbox, dùng chung một tokenizer tiếng Việt (chuyển thường, tách NFD bỏ dấu combining marks, ánh xạ `đ/Đ → d`) cho các trường `subject`, `from`, `to`, `cc`, `body`, `attachment`.
  - Hỗ trợ tìm theo tiền tố từ và đầy đủ toán tử cấu trúc: `from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `after:`, `before:`.
  - Mở rộng tìm kiếm lên server qua `JMAP Email/query` hoặc `IMAP SEARCH`, khử trùng lặp theo `MessageId`/server ID và nạp thân thư theo yêu cầu khi mở. *(Có thể đánh giá `tantivy` ở spike nếu index tự viết vượt ngưỡng RAM trên 200k thư, vẫn đóng gói sau trait `SearchIndex`).*

### 8. Signatures, Templates & Outbox State Machine
- **Decision:**
  - **Chữ ký:** Lưu cục bộ (HTML/plain text hoặc file) tách riêng chữ ký thư mới và chữ ký Reply/Forward. Đồng bộ cặp chữ ký mặc định lên Stalwart qua `JMAP Identity` (`htmlSignature`/`textSignature`); vì `JMAP Identity` chỉ có 1 cặp chữ ký chuẩn, cấu hình chữ ký riêng cho Reply/Forward được lưu cục bộ ở client.
  - **Mẫu thư:** Lưu dạng RFC 5322 trong thư mục `Templates` đồng bộ qua JMAP/IMAP.
  - **Máy trạng thái Outbox (chống gửi trùng và chống mất thư):**
    - Trạng thái mỗi mục Outbox: `Pending { send_at }` → `Dispatching { started_at }` (fsync trước khi truyền) → `Sent` | `FailedRetryable { reason, attempts }` (chỉ khi lỗi xảy ra trước điểm cam kết gửi của server) | `UncertainNeedsReview { started_at, reason }` (crash hoặc đứt kết nối sau khi đã bắt đầu truyền và không rõ server đã nhận hay chưa).
    - `Undo Send` (trễ cấu hình 5–30s) và `Send Later` fallback dùng chung trạng thái `Pending { send_at }`: rút thư về `Draft` chỉ hợp lệ khi còn ở `Pending` (hủy lịch gửi cũng chuyển về `Draft` hoặc hủy trên server nếu đã gửi JMAP delayed submission).
    - Khi khởi động lại sau crash: mục `Pending` tiếp tục gửi khi tới `send_at`; mục `UncertainNeedsReview` **không bao giờ tự gửi lại** và **không bao giờ bị xóa** — phát `DomainEvent::OutboxNeedsReview` để người dùng xác nhận.
  - **Server-side Scheduled Send (Stalwart):** Ưu tiên JMAP delayed submission (`sendAt` / `undoStatus`) hoặc `SMTP FUTURERELEASE` (RFC 4865) trong giới hạn `capabilities.delayed_send.max_seconds`; vượt ngưỡng hoặc tài khoản ngoài thì fallback sang Outbox client và báo rõ cờ `scheduled_locally: true`.

### 9. Anti-Spam, Phishing Verification & Attachment Defense
- **Decision:**
  - Server Stalwart chạy SPF/DKIM/DMARC + spam scoring, gắn `Authentication-Results` (RFC 8601) ở đầu thư và đưa thư rác vào `Junk`. Client chặn hoàn toàn tải ảnh từ xa và ẩn ảnh inline/preview cho mọi thư nằm trong `Junk`.
  - **Tamper-resistant `Authentication-Results`:** Chỉ đọc header trên cùng có `authserv-id` khớp cấu hình máy chủ nhận thư của tài khoản; trả cảnh báo mức nghiêm trọng (`AuthWarning::DmarcFail` / `SpfFail`) khi xác thực thất bại.
  - **Phishing detection:** So khớp domain người gửi với danh sách liên hệ quen thuộc (Contacts + địa chỉ từng gửi trong `Sent`) sau khi chuẩn hóa Unicode TR39 skeleton và Punycode (RFC 3492); cảnh báo tên hiển thị chứa địa chỉ email khác và cảnh báo link có text hiển thị là URL nhưng trỏ sang domain `href` khác.
  - **Attachment defense (Single Source of Truth ở `link`/`core-types`):**
    - Danh sách đuôi nguy hiểm thống nhất: `.exe`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.jse`, `.lnk`, `.iso`, `.scr`, `.html`, `.htm`, `.svg`, `.hta`, `.msi`, `.jar`, `.wsf`, `.cpl`, `.chm`, `.vhd`, `.vhdx`, `.img`, `.one`, `.xll`, `.reg`, `.docm`, `.xlsm`, `.pptm`; kiểm tra double extension, kiểm tra magic bytes (vd: `MZ` PE, ELF, Mach-O, script shebang/HTML/SVG) và cảnh báo tệp nén `.zip` chứa đuôi thực thi bên trong.
    - Làm sạch tên tệp hostile trước khi lưu: loại bỏ ký tự đảo chiều RTLO (`U+202E`), chặn `../`/`/`/`\`, tên thiết bị dành riêng Windows (`CON`, `NUL`, `PRN`, `AUX`, `COM1`–`9`, `LPT1`–`9`), dấu `:` (NTFS ADS), dấu chấm/khoảng trắng cuối tên.
    - Khi lưu đính kèm ra đĩa trên Windows, `platform-win` **bắt buộc ghi Mark-of-the-Web** (`Zone.Identifier` ADS với `ZoneId=3`).

### 10. Pure-Rust Cryptography + Windows CNG / Gpg4win & EFAIL Defense
- **Decision:**
  - **Thống nhất `SignatureStatus` (4 trạng thái cho cả S/MIME và OpenPGP):** `Verified`, `ValidUntrustedSigner`, `Tampered`, `Unverifiable { reason }`, kèm trường `revocation_checked: bool` và `coverage: Whole | Partial` (chỉ được trả `Verified` khi `coverage == Whole` và chuỗi tin cậy khớp địa chỉ `From`, còn hạn sử dụng).
  - **S/MIME (RFC 8551 / CMS RFC 5652 / X.509 RFC 5280):**
    - Dựng và xác minh cấu trúc CMS bằng RustCrypto (`cms`, `x509-cert`, `der`, `aes`, `cbc`, `aes-gcm`, `rsa`/`p256`/`p384`), hỗ trợ cả **AES-CBC (`EnvelopedData`)** lẫn **AES-GCM (`AuthEnvelopedData`)** theo `SMIMECapabilities`; từ chối MD5, SHA-1, RSA < 2048-bit.
    - Toàn bộ thao tác dùng khóa riêng (ký/giải mã) được ủy quyền qua `ports::KeyProvider` → **Windows CNG** (`NCryptSignHash`/`NCryptDecrypt` trong `platform-win`), giúp hỗ trợ khóa non-exportable / USB Token và tránh rủi ro timing của crate `rsa` khi giải mã.
    - Kiểm tra chuỗi chứng thư theo EKU Email Protection (`1.3.6.1.5.5.7.3.4`) dùng Windows CryptoAPI (`CertGetCertificateChain` + `CertVerifyCertificateChainPolicy`) qua `ports::CertChainVerifier`; nhập `.p12`/`.pfx` qua `PFXImportCertStore` (không cần crate `pkcs12` đang ở bản RC). Chính sách thu hồi (CRL/OCSP): hỗ trợ chế độ online/offline rõ ràng, khi offline báo `revocation_checked = false` thay vì giả vờ đã kiểm tra.
  - **OpenPGP (RFC 3156 / 9580):**
    - Dùng `pgp` (rPGP, `default-features = false`, tránh kéo `bzip2` C), từ chối gói mã hóa thiếu MDC.
    - Trên Windows (Gpg4win), adapter `platform-win` đọc file `S.gpg-agent` (chứa cổng TCP loopback + 16-byte nonce — không dùng Unix domain socket) để thực hiện Assuan (`INQUIRE`, `SIGKEY`, `SETHASH`, `PKSIGN`, `PKDECRYPT`). Khóa công khai người nhận thu thập từ file import, đính kèm khóa trong email, hoặc gọi tiến trình con `gpg --export` (tách process, không link GPL); mọi khóa thu thập tự động mang trạng thái `Unverified` cho tới khi người dùng xác nhận fingerprint.
  - **Phòng thủ EFAIL:** Với mọi email có phần đã giải mã: cấm tuyệt đối tải tài nguyên/ảnh từ xa (kể cả khi người dùng bật tự tải ảnh), render cô lập từng MIME part (không ghép HTML chưa mã hóa với HTML đã giải mã chung một ngữ cảnh), và khi bấm Reply một thư mã hóa thì mặc định bật chế độ mã hóa.

### 11. Shared Mailbox (Stalwart) & Anti-False-Conflict Workflow
- **Decision:**
  - Mô hình hóa Shared Mailbox như một `MailboxTree` con gắn dưới tài khoản chính (tách riêng bộ đếm chưa đọc, `Drafts`, `Sent`, chữ ký và quyền `SharedPermissions`).
  - Phát hiện & phân quyền qua **JMAP Sharing** (hoặc **IMAP ACL** RFC 4314); gửi thay mặt nhóm dùng `JMAP Identity` của hộp thư chung và lưu bản nháp/thư đã gửi vào `Drafts`/`Sent` của hộp thư chung.
  - **Quy ước Keyword Workflow (chốt OQ2 — ASCII chữ thường, không dùng tiền tố `$`):**
    - Trạng thái (loại trừ nhau; không có keyword nào = mới): `vm-status-open`, `vm-status-pending`, `vm-status-done`.
    - Người phụ trách (tối đa 1): `vm-assignee-<principalId>` (dùng Stalwart principal ID ASCII, không dùng email/tên hiển thị).
    - Danh sách prefix/trạng thái có thể cấu hình qua `StatusWorkflowConfig`.
  - **Chống xung đột thật và loại bỏ xung đột giả (`ifInState`):**
    - Mỗi lệnh đổi trạng thái/assignee gửi một patch nguyên tử: gán keyword mới = `true` và đặt tất cả keyword trạng thái/assignee cũ = `null`.
    - Trên JMAP, gửi `Email/set` kèm `ifInState`: nếu server trả `stateMismatch`, client gọi `Email/changes(sinceState)`:
      - Nếu thư đích **không** nằm trong `updated`/`destroyed` → cập nhật state mới và **tự động retry** (tối đa 3 lần) — không báo xung đột giả.
      - Nếu thư đích **có** nằm trong `updated`/`destroyed` → tải lại metadata mới nhất của thư đó và phát `ConflictDetected` nêu rõ thay đổi mới nhất trên server.
    - Trên IMAP fallback, dùng `STORE ... (UNCHANGEDSINCE <modseq>)` theo RFC 7162 (kiểm tra ở mức từng thư).

## Pre-Implementation Spikes (Tuần 1 — Bắt buộc xác nhận trước khi chốt implementation)

1. **Stalwart Capabilities Spike (pin phiên bản Stalwart cụ thể):** Xác nhận trực tiếp trên Stalwart: (a) Shared account xuất hiện trong `session.accounts` và cho phép `EmailSubmission` + ghi vào `Sent` chung; (b) JMAP `Identity` nhóm Send-As; (c) giới hạn `maxDelayedSend` và hỗ trợ `SMTP FUTURERELEASE`; (d) Stalwart tự strip/đặt lên đầu `Authentication-Results` chống giả `authserv-id`; (e) JMAP Sieve hỗ trợ `include` (RFC 6609) và `:mailboxid` (RFC 9042).
2. **Windows CNG & CryptoAPI Spike:** Xác nhận luồng `PFXImportCertStore` → `NCryptSignHash`/`NCryptDecrypt` → dựng CMS `SignedData`/`EnvelopedData` tương thích Outlook (AES-CBC) + `CertGetCertificateChain` theo EKU Email Protection.
3. **Gpg4win Assuan Spike:** Xác nhận bắt tay TCP+nonce với `S.gpg-agent` trên Windows và gọi `PKSIGN`/`PKDECRYPT`.
4. **Vietnamese IME Spike (nếu chọn `egui` cho Frontend):** Kiểm tra Unikey/EVKey/Windows Telex trên `winit`/`egui` + fallback `glow` trên VM/RDP. *(Không chặn tiến độ Core L0–L5).*

## Risks / Trade-offs

| Rủi ro / Đánh đổi | Hướng giảm thiểu |
|---|---|
| Tự viết verify/decrypt CMS hoàn chỉnh quanh RustCrypto `cms` tốn công (xử lý `signedAttrs`, CRLF canonicalization, AES-CBC/GCM) | Làm spike tuần 1 với vector test thực từ Outlook/Thunderbird; ủy quyền khóa riêng cho Windows CNG. |
| Tenant Microsoft 365 mới thường tắt SMTP AUTH mặc định (`5.7.139`) | Phát hiện rõ mã lỗi `SmtpAuthDisabledByTenant`; kiến trúc trait `MailBackend` sẵn sàng cắm Microsoft Graph ở change kế tiếp (hoặc chỉ thêm Graph `sendMail` nếu khách hàng mục tiêu yêu cầu). |
| Append-only log có thể phình RAM trên mailbox > 200k thư | Đặt cửa sổ đồng bộ 90 ngày, lazy load body từ SHA-256 blobs, và trừu tượng hóa sau `ports::MailStore` để chuyển SQLite nếu cần. |
| Nhiều máy cùng chạy client-side rules trên tài khoản ngoài | Chặn bằng high-water mark và chỉ cho phép action idempotent (cấm auto-forward ở client). |
| Phân phối công khai OAuth Gmail yêu cầu Google verification/CASA | Rõ phạm vi ngay từ đầu: Workspace nội bộ dùng app `Internal`; phân phối public cần kế hoạch verification riêng. |
