# Technical Design: VietMail Complete End-to-End Architecture

## Context

**VietMail** là ứng dụng email desktop local-first (Windows-first, mở rộng đa nền tảng sau MVP) nằm trong bộ sản phẩm **VietSoft** (`VietWord`, `VietCell`, `VietSlide`, `VietPDF`, `VietBrowser`, `VietMail`, `VietCalendar`, `VietNotion`), kết hợp với mail server tự chủ **Stalwart** và hỗ trợ đa tài khoản ngoài (Gmail, Outlook/M365, email trường học/doanh nghiệp qua IMAP/SMTP).

Thiết kế kế thừa nguyên vẹn kiến trúc phân lớp chặt chẽ, sans-IO và kỷ luật an toàn hostile-input của **MailCraft** và bộ khung đã triển khai ở Phase 1–4:
- **Zero-trust hostile input:** Mọi dữ liệu bên ngoài (MIME, HTML, header, tên tệp, chứng thư, tệp đính kèm, `.ics`, hóa đơn XML, phản hồi server, phản hồi từ LLM/MCP) đều là dữ liệu không tin cậy — phải có giới hạn cứng về dung lượng/độ sâu/thời gian, không `unwrap()`/`expect()`/`panic!()` ở code production.
- **Core-first & UI-agnostic:** Toàn bộ logic cốt lõi (L0–L5) biên dịch và kiểm thử độc lập không có dependency UI; giao tiếp với Frontend/CLI/MCP duy nhất qua `EngineFacade` (`Command`/`Query` + `DomainEvent` + `ErrorCode`).
- **Pure Rust & License Hygiene:** Không dùng WebView2/Electron cho hiển thị thư, không link C OpenSSL (`openssl-sys`), không dùng crate GPL/LGPL/AGPL/MPL (kiểm soát bởi `cargo-deny`).

## Goals / Non-Goals

### Goals
- Bao phủ trọn vẹn 100% yêu cầu sản phẩm **VS-FEAT-01** của VietMail across **MVP → Beta → GA** (13 capabilities) trên cùng một kiến trúc nhất quán.
- Giữ vững quy tắc phụ thuộc một chiều `L0 < L1 < L2 < L3 < L4 < L5 < L6` được kiểm chứng tự động bởi `cargo xtask layers`.
- Cô lập toàn bộ tích hợp hệ điều hành, bộ ứng dụng VietSoft, AI provider và cổng MCP sau các trait trong `ports` (L0).
- Bảo đảm an toàn tuyệt đối cho AI/MCP (không tự gửi thư, không gửi nội dung thư đã giải mã S/MIME/PGP ra AI cloud).

### Non-Goals
- Không triển khai tính năng `Poll` (bình chọn trong email), gọi video/Teams/Meet, hay đăng nhập OAuth bằng tài khoản AI (ADR-0012).
- Không cho phép chạy mã plugin/add-in bên thứ ba bên trong tiến trình VietMail ở MVP.
- Không triển khai POP3, Exchange EWS, Zimbra SOAP, import `.pst`, hoặc Microsoft Graph đầy đủ trong MVP (Graph được cắm sau qua `MailBackend`).

## Layered Crate Architecture (Ports & Adapters — L0 đến L6 + Apps)

| Layer | Crate | Trách nhiệm chính | Quy tắc `unsafe` |
|---|---|---|---|
| **L0** | `core-types` | ID ổn định UUIDv7 (`AccountId`, `MailboxId`, `MessageId`, `ThreadId`, `DraftId`, `OutboxItemId`, `RuleId`, `SnoozeId`, `QuickStepId`), `AccountCapabilities`, `ErrorCode`, `SignatureStatus`, `DisplayBlock`, `OutboxState`, `StatusWorkflowConfig`, `AuthWarning`, `PhishingWarning`, `ExternalForwardingAlert`, `CalendarInviteSummary`, `EInvoiceSummary`, `PrintDocument`. | `#![forbid(unsafe_code)]` |
| **L0** | `ports` | Các trait biên giới: `MailStore`, `MailBackend`, `SecretStore`, `CertChainVerifier`, `KeyProvider`, `BrowserLauncher`, `Notifier`, `Clock`, `AttachmentFileWriter`, **mở rộng mới:** `SpellChecker` (`vs-proof-vi`), `CloudAttachmentUploader`, `CalendarBridge` (`VietCalendar`), `SuiteAppLauncher` (`VietWord`/`VietCell`/`VietSlide`/`VietPDF`), `AiProvider`, `SpeechEngine` (`Dictate`/`ReadAloud`), `PrintService`, `AttachmentTextExtractor`. | `#![forbid(unsafe_code)]` |
| **L0** | `link`, `confusables` | Chuẩn hóa URL/Punycode (RFC 3492), Unicode TR39 skeleton, magic bytes sniffing, danh sách đuôi nguy hiểm thống nhất, kiểm tra ZIP entry **+ cờ mã hóa tệp nén có mật khẩu (ZIP/7z/RAR)**, làm sạch tên tệp hostile, kiểm tra `List-Unsubscribe` URL an toàn. | `#![forbid(unsafe_code)]` |
| **L1** | `model` | `ThreadIndex` (Union-Find + Conversation summary/sorting + Focused Inbox scorer), `RuleAst` (Sieve + client rules + **External Forwarding Detector** + **Sweep** + **Quick Steps**), `Authentication-Results`, `phishing` (+ **External Sender Detector**), **Forgotten Attachment Detector (VN/EN)**, **Student Template Pack & Vietnamese Salutation Helper**, **iCalendar/iMIP `.ics` Parser & RSVP Builder**, **Vietnamese e-Invoice XML Parser (TT78/NĐ123)**. | `#![forbid(unsafe_code)]` |
| **L1** | `html-blocks` | Parser HTML → cây `DisplayBlock` tĩnh (HTML ≤ 2 MiB, sâu ≤ 32, ảnh inline ≤ 16 MiB / 4096×4096 px), chặn `<script>`/CSS external URL/SVG, cô lập `Junk` & EFAIL, trích xuất plain text sạch từ HTML (cho `search-index`, `Read Aloud`, AI tóm tắt), và bộ xuất tài liệu in tĩnh (`PrintDocument`). | `#![forbid(unsafe_code)]` |
| **L1** | `search-index` | Tokenizer tiếng Việt (chữ thường, NFD, `đ/Đ → d`), inverted word index (`subject`, `from`, `to`, `cc`, `body` gồm cả HTML-extracted text, `attachment` name + GA attachment full-text), parser truy vấn có cấu trúc mở rộng (`is:pinned`, `is:flagged`, `filename:`, ...). | `#![forbid(unsafe_code)]` |
| **L2** | `mime-codec` | Đọc/ghi RFC 5322, `multipart/alternative`, `message/rfc822`, đính kèm & inline `cid:`, `Reply-To` (Direct replies to), `Disposition-Notification-To` (MDN RFC 8098), `List-Unsubscribe` / `List-Unsubscribe-Post` (RFC 2369/8058), `text/calendar` (iMIP RFC 6047), trích xuất đính kèm XML hóa đơn. | `#![forbid(unsafe_code)]` |
| **L2** | `smime` | Dựng/xác minh CMS `SignedData`, `EnvelopedData` (AES-CBC) & `AuthEnvelopedData` (AES-GCM) bằng RustCrypto; ủy quyền khóa riêng qua `ports::KeyProvider` và kiểm tra chuỗi tin cậy EKU Email Protection (bao gồm CA Việt Nam / Root CA NEAC) qua `ports::CertChainVerifier`. | `#![forbid(unsafe_code)]` |
| **L2** | `openpgp` | Ký/xác minh/mã hóa/giải mã PGP/MIME (RFC 3156/9580) qua `pgp` (rPGP, `default-features = false`), bắt buộc MDC, kho khóa công khai với trạng thái `Unverified`/`Verified`, ủy quyền khóa riêng qua `ports::KeyProvider` (`gpg-agent`). | `#![forbid(unsafe_code)]` |
| **L2** | `proto-jmap`, `proto-imap-smtp` | Giao thức sans-IO cho JMAP (RFC 8620/8621/9661/Sharing/EventSource/WebSocket/delayed send), IMAP4rev1 (CONDSTORE/QRESYNC/ACL/MOVE/UIDPLUS/IDLE/Gmail `X-GM-*`), ManageSieve (RFC 5804 + `vacation` RFC 5230), SMTP (`XOAUTH2`, `FUTURERELEASE` RFC 4865, `5.7.139`). | `#![forbid(unsafe_code)]` |
| **L3** | `net` | Transport bất đồng bộ `tokio` + `rustls` (`ring`) + `rustls-platform-verifier`, `hickory-resolver` (DNS SRV RFC 6186), HTTP client (HTTPS-only) cho JMAP/OAuth/One-Click Unsubscribe/Cloud Upload/AI BYOK & localhost Ollama/LM Studio; cài đặt `MailBackend`, `CloudAttachmentUploader`, `AiProvider`. | `#![forbid(unsafe_code)]` |
| **L3** | `storage` | Cài đặt `ports::MailStore`: append-only log có `format_version` + CRC32 commit, kho blob SHA-256 (> 1 KiB), crash recovery, compaction, `pending-ops`, `outbox`, bảng KV settings (templates, signatures, snooze schedule, quick steps, focused inbox overrides, external-forwarding baseline). | `#![forbid(unsafe_code)]` |
| **L4** | `engine` | `EngineFacade` trên `tokio` runtime riêng: điều phối toàn bộ Command/Query & `DomainEvent` bus cho 13 capabilities (sync, compose, outbox, search, rules, snooze timer, shared mailbox, spam/phishing reporting, encryption, `.ics`/VietCalendar bridge, AI assistant với guard cấm tự gửi, print export). | `#![forbid(unsafe_code)]` |
| **L5** | `platform-win` | Adapter Windows: Credential Manager + AES-256-GCM Token Vault (`SecretStore`), CNG `NCryptSignHash`/`NCryptDecrypt` (`KeyProvider`), CryptoAPI `CertGetCertificateChain` + `PFXImportCertStore` (`CertChainVerifier` — tự động kế thừa kho Root CA Windows gồm NEAC/CA Việt Nam), Gpg4win `S.gpg-agent` TCP+nonce Assuan, MotW `Zone.Identifier` (`AttachmentFileWriter`), `ShellExecuteW` (`BrowserLauncher`), WinRT Toast (`Notifier`), **mở rộng:** `SuiteAppLauncher` (IPC/CLI launch VietWord/Cell/Slide/PDF), `CalendarBridge` (IPC/file-handoff tới VietCalendar), Windows Speech/TTS (`SpeechEngine`), Windows Print spooler (`PrintService`). | `unsafe` cô lập tối thiểu + `// SAFETY:` |
| **L6** | `ui-egui` *(hoặc Unified Frontend)* | Lớp giao diện Desktop mỏng gọi 100% qua `EngineFacade` & nhận `DomainEvent`: Reading pane, Density, Sort, Conversation view, Rich Editor Toolbar (Format/Link/Table/Pictures/Emoji/Spellcheck highlight), hộp thoại xác nhận nhắc quên đính kèm / bảo mật / RSVP lịch / hóa đơn XML / AI Draft preview. Hỗ trợ IME tiếng Việt (Unikey/EVKey/Windows Telex) & fallback `glow`. | `#![forbid(unsafe_code)]` |
| **Apps** | `vietmail-cli`, `vietmail-mcp`, `vietmail`, `xtask` | `vietmail-cli`: headless composition root & E2E CLI; `vietmail-mcp`: máy chủ MCP stdio/JSON-RPC bọc `EngineFacade` với chính sách chỉ-đọc + tạo Draft (cấm gọi `Send`); `vietmail`: desktop app; `xtask`: kiểm tra `layers`, `cargo-deny`, gates. | `#![forbid(unsafe_code)]` |

## Key Technical Decisions (End-to-End)

### 1. Core–Frontend & MCP Contract (`EngineFacade`)
- Mọi thao tác đều đi qua `execute(Command) -> Result<CommandResult, ErrorCode>`, `query(Query) -> Result<QueryResult, ErrorCode>`, và `subscribe() -> Receiver<DomainEvent>`.
- Mọi DTO đều `#[derive(Serialize, Deserialize)]`, lỗi là enum `ErrorCode` trung lập ngôn ngữ (tầng L6 tự bản địa hóa sang tiếng Việt/Anh).
- `AccountCapabilities` điều khiển UI/MCP động: `sieve`, `vacation_sieve`, `delayed_send`, `sharing`, `label_model`, `server_threading`, `push_mode`, `cloud_upload_limit`.

### 2. Core Messaging, Pin, Archive, Report Spam/Phishing & Safe Print
- **Pin (`vm-pinned`):** Sử dụng ASCII keyword `vm-pinned` (tương thích JMAP keywords và IMAP custom keywords) để đồng bộ ghim thư đa thiết bị; danh sách thư/hội thoại luôn hỗ trợ sắp xếp ghim lên đầu (`pinned_first: true`).
- **Archive & Delete:** `ArchiveMessage` di chuyển thư từ thư mục hiện tại sang thư mục có vai trò `MailboxRole::Archive` (tự tạo hoặc map `All Mail` trên Gmail bằng cách gỡ label `Inbox`). `DeleteMessage` chuyển vào `Trash` hoặc xóa vĩnh viễn khi đã ở `Trash`/`Junk`.
- **One-Click Report Spam / Report Phishing:** Command `ReportMessage { account, message, kind: Spam | Phishing }` thực hiện nguyên tử: (a) gắn `$junk` / gỡ `$notjunk`, (b) di chuyển thư vào `Junk`, (c) trên Stalwart/server hỗ trợ, kích hoạt học spam server (qua `Junk` mailbox hook/Sieve/JMAP), và (d) nếu `Phishing`, ghi log sự kiện bảo mật và tùy chọn gửi bản báo cáo quản trị nội bộ nếu tổ chức cấu hình.
- **Safe Print (`PrintDocument`):** Chuyển đổi `DisplayBlock` + metadata tiêu đề (`From`, `To`, `Cc`, `Date`, `Subject`, danh sách tên tệp đính kèm) thành tài liệu in HTML/PDF tĩnh sạch 100% (không `<script>`, không tự tải ảnh từ xa trừ khi người dùng đã mở khóa ảnh cho thư không mã hóa; thư trong `Junk` hoặc thư đã giải mã EFAIL luôn giữ chặn ảnh từ xa khi in).

### 3. Storage, Sync, Conflict Resolution & HTML Search Indexing
- Kế thừa `FileMailStore` (VMLOG có `format_version` + CRC32 commit, SHA-256 content-addressed blobs > 1 KiB, crash recovery, `pending-ops` idempotent, cửa sổ đồng bộ 90 ngày mặc định, lazy body load).
- **Khắc phục lỗ hổng HTML-only search:** `html-blocks::extract_plain_text` trích xuất văn bản sạch từ phần HTML khi thư không có `text/plain` để nạp vào `search-index` (trừ thư mã hóa S/MIME/OpenPGP — tuyệt đối không lập chỉ mục bản rõ lên đĩa).
- **IMAP Sent Append & IMAP ACL:** Mở rộng `ImapSmtpBackend` hỗ trợ `APPEND` vào `Sent` cho máy chủ IMAP thông thường (không tự lưu `Sent` như Gmail/Stalwart) và gắn hộp thư dùng chung qua `IMAP NAMESPACE` + `IMAP ACL` (RFC 4314) song song với JMAP Sharing.

### 4. Compose Assistance: Student Templates, Forgotten Attachment, `vs-proof-vi`, Large Files
- **Built-in Student Templates Pack:** Cung cấp sẵn nhóm mẫu tiếng Việt chuẩn mực (`xin-phep-nghi`, `hoi-diem`, `xin-xac-nhan`, `nop-bai-gui-tai-lieu`) đi kèm metadata kiểm tra xưng hô chuẩn (`Kính gửi Thầy/Cô`, `Em tên là...`, `Trân trọng`) lưu ở lớp dữ liệu tĩnh `model`, người dùng có thể nhân bản sang thư mục `Templates` của tài khoản để tùy biến.
- **Forgotten Attachment Detector:** Chạy pure-Rust trong `model` trước lệnh `Send`: quét tiêu đề và phần nội dung mới viết (bỏ phần trích dẫn `>`/reply history) tìm cụm từ chỉ ý định đính kèm tiếng Việt (`đính kèm`, `tệp kèm theo`, `file đính kèm`, `gửi kèm`, `xem file`, `attachment`, `attached`, `enclosed`). Nếu phát hiện mà `draft.content.attachments.is_empty()` và người dùng chưa xác nhận bỏ qua (`acknowledge_no_attachment = false`), trả `ErrorCode::PossibleMissingAttachment { matched_phrase }` để UI hiển thị cảnh báo xác nhận.
- **Vietnamese Spellcheck (`vs-proof-vi` 3 tầng):** Khai báo trait `ports::SpellChecker` nhận văn bản thuần + locale (`vi-VN`), trả về danh sách `SpellDiagnostic { span, tier: Typo | ToneDiacritic | GrammarStyle, suggestions }`. Cho phép cắm engine `vs-proof-vi` của VietSoft mà không kéo dependency chéo vào Core.
- **Large Attachment → Cloud Link:** Khi tổng dung lượng đính kèm vượt ngưỡng cấu hình (mặc định 20 MiB trên tài khoản có `capabilities.cloud_upload_limit`), `EngineFacade` gọi `ports::CloudAttachmentUploader` để tải tệp lên máy chủ lưu trữ tổ chức/VietSoft, nhận link chia sẻ có hạn dùng (tương thích bậc chia sẻ S3) và chèn khối thẻ liên kết chuẩn hóa vào thân thư thay vì nhúng MIME khổng lồ.

### 5. Security Upgrades: External Sender, Password-Protected Archives, Unsubscribe, External Forwarding Alert
- **External Sender Banner:** So sánh domain `From` với danh sách `organization_domains` của tài khoản (mặc định là domain của chính tài khoản đó trên Stalwart/tổ chức). Nếu khác domain tổ chức, gắn `PhishingWarning::ExternalSender { sender_domain }`.
- **Password-Protected Archive Detection:** Mở rộng `link::attachment` kiểm tra:
  - **ZIP:** cờ bit 0 (`general purpose bit flag & 0x0001 != 0`) ở Local File Header (`PK\x03\x04`) và Central Directory (`PK\x01\x02`), hoặc compression method `99` (WinZip AES).
  - **RAR4/RAR5:** header flag mã hóa (`0x0004` / `0x0080` trong block header).
  - **7z:** magic `37 7A BC AF 27 1C` kết hợp kiểm tra header mã hóa (`kEncodedHeader` / AES codec ID `06 F1 07 01`).
  Trả về `AttachmentBlockReason::PasswordProtectedArchive` để cảnh báo mạnh / chặn mở trực tiếp.
- **Safe One-Click Unsubscribe:** `mime-codec` đọc `List-Unsubscribe` (RFC 2369) và `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058). Hệ thống **chỉ** hiển thị hành động Unsubscribe khi thư đã vượt kiểm tra xác thực cơ bản (không có `DmarcFail`) và KHÔNG nằm trong `Junk`. Khi người dùng bấm xác nhận: nếu có RFC 8058 HTTPS POST thì gửi POST với body `List-Unsubscribe=One-Click` (HTTPS-only, không gửi cookie/credential, không tự động theo dõi redirect sang HTTP); nếu chỉ có `mailto:` thì tạo bản nháp/yêu cầu xác nhận gửi thư hủy đăng ký.
- **External Forwarding Security Alert (Beta):** Khi người dùng thêm rule `Action::Forward { to }` trỏ ra ngoài `organization_domains`, HOẶC khi phiên đồng bộ đọc kịch bản Sieve trên server phát hiện một lệnh `redirect` mới xuất hiện trỏ ra domain ngoài so với snapshot đã xác nhận trước đó, Engine phát `DomainEvent::ExternalForwardingDetected { account, target_address, source: LocalRule | ServerSieve }` ở mức cảnh báo bảo mật cao.

### 6. Cryptography (S/MIME + Vietnamese CA & OpenPGP)
- Giữ nguyên thiết kế pure-Rust `smime` (RustCrypto CMS) + `openpgp` (rPGP `default-features = false`) + Windows CNG (`NCryptSignHash`/`NCryptDecrypt`) + CryptoAPI (`CertGetCertificateChain` với EKU `1.3.6.1.5.5.7.3.4` Email Protection) + Gpg4win Assuan TCP+nonce.
- **Tương thích CA Việt Nam (NEAC / VNPT-CA / Viettel-CA / BKAV-CA / FPT-CA):** Tận dụng kho Root CA hệ điều hành Windows (`CERT_CHAIN_ENGINE`) kết hợp tùy chọn nạp gói chứng thư gốc chuẩn quốc gia (Vietnam National Root CA — NEAC) vào cấu hình `CertChainVerifier` để xác minh mượt mà chữ ký số S/MIME của cơ quan/doanh nghiệp Việt Nam kể cả khi máy trạm chưa cập nhật đủ CTL; hỗ trợ đầy đủ khóa nằm trên USB Token chuẩn PKCS#11/CSP/CNG mà không bao giờ trích xuất khóa riêng.

### 7. VietSoft Suite Integrations (`.ics` ↔ VietCalendar, Office Hand-Off, e-Invoice XML)
- **`.ics` / iMIP (RFC 6047) ↔ `VietCalendar` (MVP):**
  - `model::ical` phân tích phần `text/calendar` (hoặc tệp `.ics` đính kèm, giới hạn kích thước ≤ 1 MiB, số sự kiện ≤ 50): trích xuất `METHOD` (`REQUEST`/`CANCEL`/`REPLY`), `UID`, `SUMMARY`, `DTSTART`/`DTEND` (timezone-aware), `RRULE`, `LOCATION`, `ORGANIZER`, `ATTENDEE`.
  - Hỗ trợ thao tác `RespondCalendarInvite { account, message, status: Accepted | Declined | Tentative }`: (1) sinh phản hồi iMIP `METHOD:REPLY` gửi về `ORGANIZER` qua Outbox, và (2) đẩy sự kiện sang `VietCalendar` qua `ports::CalendarBridge`.
  - Lời mời từ người lạ (không thuộc Contacts/`Sent` hoặc có cảnh báo `ExternalSender`) mặc định ở trạng thái **Chờ duyệt** (không tự động chèn vào `VietCalendar` cho tới khi người dùng bấm chấp nhận).
- **Mở tệp Office bằng app VietSoft (MVP):**
  - `ports::SuiteAppLauncher` ánh xạ phần mở rộng an toàn (`.docx`/`.odt` → `VietWord`, `.xlsx`/`.ods` → `VietCell`, `.pptx`/`.odp` → `VietSlide`, `.pdf` → `VietPDF`).
  - Trước khi bàn giao: bắt buộc chạy `ensure_safe_to_open` (chặn `.docm`/`.xlsm`/`.pptm` có macro hoặc sai magic bytes), lưu ra thư mục tạm cách ly kèm **Mark-of-the-Web (`Zone.Identifier`, `ZoneId=3`)**, rồi mới gọi app đích.
- **Hóa đơn điện tử XML Việt Nam (GA — Thông tư 78 / Nghị định 123):**
  - `model::einvoice` phân tích tệp `.xml` đính kèm (giới hạn ≤ 2 MiB, parser XML không cho phép DTD/external entity để chống XXE): nhận diện cấu trúc `<HDon><DLHDon>` / `<TTChung>` (`KHMSHDon`, `KHHDon`, `SHDon`, `NLap`), `<NBan>` (`Ten`, `MST`), `<NMua>` (`Ten`, `MST`), `<TToan>` (`TgTTTBSo`, `TgTTTBChu`), `<MCCQT>` (Mã của Cơ quan Thuế), và kiểm tra sự hiện diện + tính toàn vẹn cấu trúc khối chữ ký số `<DSCKS>` (XMLDSig).
  - Trả về `EInvoiceSummary` có cấu trúc để UI hiển thị thẻ tóm tắt hóa đơn và cho phép xuất bảng kê CSV/JSON.

### 8. Snooze, Automatic Replies (Vacation), Sweep, Quick Steps & Focused Inbox
- **Snooze (Beta):** Lưu lịch `SnoozeItem { message, original_mailbox, wake_at }` trong `storage` settings và di chuyển thư sang thư mục ẩn/đặc biệt (`Snoozed` nếu có hoặc gỡ khỏi `Inbox` kèm keyword `vm-snoozed`). Khi `Clock::now() >= wake_at`, Engine worker tự động trả thư về `Inbox`, gỡ `vm-snoozed`, đánh dấu nổi bật và phát `DomainEvent::SnoozeWokeUp`.
- **Automatic Replies / Out-of-Office (Beta):** Trên tài khoản Stalwart (`capabilities.vacation_sieve == true`), quản lý một script Sieve riêng (`vietmail-vacation.sieve`) dùng `vacation` (RFC 5230) kết hợp `date` (RFC 5260) cho khoảng ngày bắt đầu/kết thúc và tùy chọn chỉ trả lời nội bộ, nạp vào script chính qua `include` (RFC 6609) độc lập với `vietmail-rules.sieve`.
- **Sweep (GA):** Lệnh chạy hàng loạt theo địa chỉ người gửi trên một thư mục với 4 chế độ chuẩn: (1) Di chuyển toàn bộ thư hiện tại từ người gửi này, (2) Di chuyển toàn bộ hiện tại + tạo rule cho thư tương lai, (3) Chỉ giữ lại thư mới nhất, (4) Giữ thư trong N ngày gần nhất (mặc định 10 ngày).
- **Quick Steps (GA):** Định nghĩa chuỗi bước `QuickStep { id, name, shortcut, actions: Vec<QuickStepAction> }` (Move, Archive, Delete, MarkRead/Unread, Flag, Pin, AddLabel, CreateReplyDraft) lưu bền vững trong settings, thực thi tuần tự và đẩy vào `pending-ops`.
- **Focused Inbox (GA):** Bộ phân loại thuần cục bộ `model::focused` dựa trên tín hiệu trong hộp thư (từng trả lời/gửi cho người này, có tên trực tiếp ở `To:`, không có header `List-Unsubscribe`/`Precedence: bulk`, kèm bảng override do người dùng đánh dấu "Luôn chuyển sang Ưu tiên/Khác").

### 9. AI Plug-in (BYOK/Local), MCP Gateway & OS Speech
- **MCP Server (`apps/vietmail-mcp`, MVP):** Triển khai Model Context Protocol (stdio JSON-RPC 2.0) kết nối vào `EngineFacade`. Các tool được phép: `search_emails`, `list_mailboxes`, `read_thread`, `get_message_summary`, `create_draft`, `update_draft`, `list_templates`, `apply_label_suggestion`. **Chính sách cứng:** KHÔNG tồn tại tool gửi thư (`send_email`) hay xóa vĩnh viễn trên MCP surface; mọi bản nháp do agent tạo mang cờ `created_by_agent = true` để UI đánh dấu rõ trước khi người dùng tự bấm Gửi.
- **AI Plug-in (`ports::AiProvider`, Beta/GA):** Hỗ trợ 2 nhóm kết nối theo ADR-0012:
  1. **BYOK Cloud API:** Người dùng tự nhập API key (lưu trong Windows Credential Manager qua `SecretStore`) cho Anthropic Claude, OpenAI, hoặc Google Gemini. Không có nút đăng nhập OAuth bằng tài khoản AI.
  2. **Local Model:** Kết nối HTTP tới `127.0.0.1` (Ollama / LM Studio) — dữ liệu email không rời khỏi máy tính.
  - **Rào chắn bảo mật AI:** Thư đã giải mã từ S/MIME/OpenPGP **MUST NOT** được gửi lên BYOK Cloud AI (chỉ cho phép AI cục bộ nếu người dùng bật tường minh, mặc định tắt). Nội dung thư khi gửi vào prompt AI phải bọc trong ranh giới phân tách dữ liệu để giảm thiểu prompt injection; đầu ra AI không bao giờ thực thi lệnh gửi/xóa tự động.
- **OS Speech (`ports::SpeechEngine`, Beta):** Ủy quyền hoàn toàn cho Windows Speech Recognition / WinRT SpeechRecognizer (`vi-VN`) cho `Dictate` và Windows SpeechSynthesizer / WinRT SpeechSynthesizer (`vi-VN`) cho `Read Aloud` / `Immersive Reader`.

## Pre-Implementation & Verification Spikes

1. **Stalwart Live Capabilities Spike:** Pin phiên bản Stalwart; xác nhận JMAP Sharing, Group `Identity` Send-As, `maxDelayedSend` & `SMTP FUTURERELEASE`, `Authentication-Results` top-header stripping, JMAP Sieve `include` (RFC 6609), `:mailboxid` (RFC 9042), và `vacation` (RFC 5230) + `date` (RFC 5260).
2. **Windows CNG, CryptoAPI & Vietnam CA Spike:** Kiểm chứng `PFXImportCertStore`, `NCryptSignHash`/`NCryptDecrypt`, `CertGetCertificateChain` với EKU Email Protection trên cả chứng thư quốc tế và chứng thư CA Việt Nam (VNPT/Viettel/BKAV/NEAC), kiểm thử tương thích Outlook/Thunderbird.
3. **Gpg4win Assuan Spike:** Kiểm chứng `S.gpg-agent` (TCP loopback + 16-byte nonce) trên Windows với `PKSIGN`/`PKDECRYPT`.
4. **Vietnamese IME & OS Speech Spike:** Kiểm chứng gõ tiếng Việt (Unikey/EVKey/Windows Telex) trên vỏ `egui`/`winit` (+ fallback `glow` cho VM/RDP) và chất lượng gói giọng nói `vi-VN` của Windows Speech/TTS.
5. **VietSoft Suite IPC Contract Spike:** Chốt giao thức trao đổi dữ liệu giữa `VietMail` ↔ `VietCalendar` (`.ics` + RSVP status) và cơ chế khởi chạy kèm MotW với `VietWord`/`VietCell`/`VietSlide`/`VietPDF` và `vs-proof-vi`.

## Risks / Trade-offs

| Rủi ro | Hướng giảm thiểu |
|---|---|
| Phạm vi sản phẩm đầy đủ lớn (MVP + Beta + GA) dễ gây phình Core | Phân tách nghiêm ngặt theo đợt (`MVP` → `Beta` → `GA`) và giữ toàn bộ tính năng mới sau trait `ports` (L0) để Core L0–L4 luôn nhẹ và độc lập. |
| Prompt injection qua nội dung email khi dùng AI / MCP | MCP không cấp quyền `Send`/`Purge`; nội dung email gửi cho AI được strip HTML và đánh dấu ranh giới untrusted; cấm gửi thư mã hóa lên cloud AI. |
| Hóa đơn điện tử XML có nguy cơ XXE hoặc XML bomb | Dùng parser pure-Rust cấu hình tắt hoàn toàn DTD/external entities, giới hạn 2 MiB và độ sâu XML ≤ 32. |
| Chất lượng OS Speech tiếng Việt (Dictate / Read Aloud) phụ thuộc gói ngôn ngữ Windows | Tách sau `ports::SpeechEngine`, phát hiện khả dụng gói `vi-VN` lúc chạy và báo `CapabilityMissing` rõ ràng thay vì crash. |
| Tenant M365 tắt SMTP AUTH (`5.7.139`) | Giữ mã lỗi `SmtpAuthDisabledByTenant` rõ ràng ở MVP và mở rộng Microsoft Graph adapter sau trait `MailBackend` ở giai đoạn tiếp theo. |
