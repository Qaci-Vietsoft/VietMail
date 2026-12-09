# Technical Design: VietMail Complete End-to-End Architecture

## Context

**VietMail** là ứng dụng email desktop **local-first, Windows-first** (sẵn sàng mở rộng đa nền tảng sau MVP) nằm trong bộ sản phẩm **VietSoft** (`VietWord`, `VietCell`, `VietSlide`, `VietPDF`, `VietBrowser`, `VietMail`, `VietCalendar`, `VietNotion`), kết hợp với mail server tự chủ **Stalwart** và hỗ trợ đa tài khoản ngoài (Gmail, Outlook/M365, email trường học/doanh nghiệp qua IMAP/SMTP).

Toàn bộ kiến trúc được xây dựng từ đầu theo kỷ luật phân lớp chặt chẽ, giao thức sans-IO và chuẩn an toàn hostile-input (tham khảo thiết kế **MailCraft**):
- **Zero-trust hostile input:** Mọi dữ liệu bên ngoài (MIME, HTML, header, tên tệp, chứng thư, tệp đính kèm, `.ics`, hóa đơn XML, phản hồi server, phản hồi từ LLM/MCP) đều là dữ liệu không tin cậy — mọi parser bắt buộc có giới hạn cứng về dung lượng/độ sâu/thời gian, cấm `unwrap()`/`expect()`/`panic!()` ở code production, không thực thi script hay tự động mở kết nối mạng khi mở thư.
- **Core-first & UI-agnostic:** Toàn bộ logic cốt lõi (L0–L5) biên dịch và kiểm thử độc lập không có bất kỳ dependency đồ họa nào; mọi giao tiếp với Desktop UI, CLI headless và cổng MCP đi qua một hợp đồng duy nhất là `EngineFacade` (`Command`/`Query` + `DomainEvent` + `ErrorCode`).
- **Pure Rust & License Hygiene:** Không dùng WebView2/Electron để hiển thị nội dung thư, không link C OpenSSL (`openssl-sys`), không dùng crate GPL/LGPL/AGPL/MPL (kiểm soát tự động bằng `cargo-deny`).

## Goals / Non-Goals

### Goals
- Bao phủ trọn vẹn 100% yêu cầu sản phẩm **VS-FEAT-01** của VietMail across **MVP → Beta → GA** (13 capabilities) trên cùng một kiến trúc nhất quán.
- Giữ vững quy tắc phụ thuộc một chiều nghiêm ngặt `L0 < L1 < L2 < L3 < L4 < L5 < L6` được kiểm chứng tự động bằng `cargo xtask layers`.
- Cô lập toàn bộ I/O mạng, lưu trữ, API hệ điều hành Windows, tích hợp hệ sinh thái VietSoft, AI provider và cổng MCP sau các trait trong `ports` (L0).
- Đồng bộ hai chiều bền bỉ, minh bạch luật giải quyết xung đột, máy trạng thái Outbox chống gửi trùng/chống mất thư, và bảo vệ chống xung đột giả trên Shared Mailbox.
- Đảm bảo an toàn mặc định: HTML → `DisplayBlock` tĩnh, phòng thủ phishing/EFAIL/hostile attachment, S/MIME (gồm CA Việt Nam / NEAC & USB Token) + OpenPGP thuần Rust kết hợp OS key provider, và rào chắn AI/MCP tuyệt đối (không tự gửi thư, không gửi thư mã hóa lên AI cloud).

### Non-Goals
- Không triển khai tính năng `Poll` (bình chọn trong email), gọi video/Teams/Meet, hay đăng nhập OAuth bằng tài khoản AI (ADR-0012).
- Không cho phép chạy mã plugin/add-in bên thứ ba bên trong tiến trình VietMail ở MVP.
- Không triển khai POP3, Exchange EWS, Zimbra SOAP, import `.pst`, hoặc Microsoft Graph đầy đủ trong MVP (Graph sẽ được cắm sau qua trait `MailBackend`).

## Layered Crate Architecture (Ports & Adapters — L0 đến L6 + Apps)

Quy tắc phụ thuộc một chiều bắt buộc: **crate ở layer `N` chỉ được phụ thuộc crate ở layer `< N`** (kiểm tra tự động bằng `cargo xtask layers`). Giao thức ở L2 viết hoàn toàn **sans-IO**; mọi I/O thực tế nằm ở L3 (`net`, `storage`) hoặc adapter L5 (`platform-win`) và được tiêm vào `engine` (L4) qua các trait ở `ports` (L0) tại composition root (`apps/*`).

| Layer | Crate | Trách nhiệm chính | Quy tắc `unsafe` |
|---|---|---|---|
| **L0** | `core-types` | Định danh ổn định UUIDv7 (`AccountId`, `MailboxId`, `MessageId`, `ThreadId`, `DraftId`, `OutboxItemId`, `RuleId`, `SnoozeId`, `QuickStepId`), `AccountCapabilities`, `ErrorCode`, `SignatureStatus`, `DisplayBlock`, `OutboxState`, `StatusWorkflowConfig`, `Keyword` chuẩn hóa (`vm-pinned`, `vm-status-*`, `vm-assignee-*`, `vm-snoozed`), `AuthWarning`, `PhishingWarning`, `ExternalForwardingAlert`, `CalendarInviteSummary`, `EInvoiceSummary`, `PrintDocument`. | `#![forbid(unsafe_code)]` |
| **L0** | `ports` | Toàn bộ trait biên giới (Ports): `MailStore`, `MailBackend`, `SecretStore`, `CertChainVerifier`, `KeyProvider`, `BrowserLauncher`, `Notifier`, `Clock`, `AttachmentFileWriter`, `SpellChecker` (`vs-proof-vi`), `CloudAttachmentUploader`, `CalendarBridge` (`VietCalendar`), `SuiteAppLauncher` (`VietWord`/`VietCell`/`VietSlide`/`VietPDF`), `AiProvider`, `SpeechEngine` (`Dictate`/`ReadAloud`), `PrintService`, `AttachmentTextExtractor`. | `#![forbid(unsafe_code)]` |
| **L0** | `link`, `confusables` | Chuẩn hóa URL/Punycode (RFC 3492), bảng Unicode TR39 skeleton, magic bytes sniffing, danh sách đuôi nguy hiểm thống nhất (gồm macro Office), kiểm tra ZIP entry + cờ mã hóa tệp nén có mật khẩu (ZIP/RAR4/RAR5/7z), làm sạch tên tệp hostile, kiểm tra `List-Unsubscribe` URL an toàn. | `#![forbid(unsafe_code)]` |
| **L1** | `model` | Mô hình tài khoản/mailbox, `ThreadIndex` (Union-Find tuyến tính + Conversation summary/sorting + Focused Inbox scorer), `RuleAst` thống nhất (trình biên dịch Sieve + bộ thực thi client rules + External Forwarding Detector + Sweep + Quick Steps), phân tích `Authentication-Results`, phát hiện phishing & External Sender, Forgotten Attachment Detector (VN/EN), Student Template Pack & Vietnamese Salutation Helper, iCalendar/iMIP `.ics` Parser & RSVP Builder, Vietnamese e-Invoice XML Parser (TT78/NĐ123). | `#![forbid(unsafe_code)]` |
| **L1** | `html-blocks` | Parser HTML → cây `DisplayBlock` tĩnh (HTML ≤ 2 MiB, độ sâu ≤ 32, ảnh inline ≤ 16 MiB / 4096×4096 px), loại bỏ `<script>`/CSS external URL/SVG, cô lập `Junk` & EFAIL, `extract_plain_text` trích xuất văn bản sạch từ HTML (cho `search-index`, `Read Aloud`, tóm tắt AI), và dựng tài liệu in tĩnh (`PrintDocument`). | `#![forbid(unsafe_code)]` |
| **L1** | `search-index` | Tokenizer tiếng Việt (chữ thường, NFD bỏ dấu, `đ/Đ → d`), inverted word index theo trường (`subject`, `from`, `to`, `cc`, `body` gồm cả văn bản trích từ HTML, `attachment` name + GA attachment full-text), khớp tiền tố và parser truy vấn có cấu trúc (`from:`, `to:`, `cc:`, `subject:`, `has:attachment`, `is:unread`, `is:pinned`, `is:flagged`, `after:`, `before:`, `filename:`). | `#![forbid(unsafe_code)]` |
| **L2** | `mime-codec` | Đọc/ghi RFC 5322 (sans-IO với `mail-parser`/`mail-builder`), `multipart/alternative`, `text/plain`, `message/rfc822`, đính kèm & inline `cid:`, `Reply-To` (Direct replies to), `Disposition-Notification-To` (MDN RFC 8098), `List-Unsubscribe` / `List-Unsubscribe-Post` (RFC 2369/8058), `text/calendar` (iMIP RFC 6047), trích xuất tệp đính kèm XML hóa đơn. | `#![forbid(unsafe_code)]` |
| **L2** | `smime` | Dựng/xác minh CMS `SignedData`, `EnvelopedData` (AES-CBC) & `AuthEnvelopedData` (AES-GCM) bằng RustCrypto (`cms`, `x509-cert`, `der`, `aes`, `cbc`, `aes-gcm`, `rsa`/`p256`/`p384`); từ chối MD5/SHA-1/RSA < 2048 bit; ủy quyền khóa riêng qua `ports::KeyProvider` và xác minh chuỗi EKU Email Protection (gồm CA Việt Nam / Root CA NEAC) qua `ports::CertChainVerifier`. | `#![forbid(unsafe_code)]` |
| **L2** | `openpgp` | Ký/xác minh/mã hóa/giải mã PGP/MIME (RFC 3156/9580) qua `pgp` (rPGP, `default-features = false`), bắt buộc MDC, kho khóa công khai với trạng thái tin cậy `Unverified`/`Verified`, ủy quyền khóa riêng qua `ports::KeyProvider` (`gpg-agent`). | `#![forbid(unsafe_code)]` |
| **L2** | `proto-jmap`, `proto-imap-smtp` | Máy trạng thái & codec **sans-IO** cho JMAP (RFC 8620/8621/9661/Sharing/EventSource/WebSocket/delayed submission), IMAP4rev1 (`CONDSTORE`/`QRESYNC` RFC 7162, `MOVE` RFC 6851, `UIDPLUS`, `SPECIAL-USE` RFC 6154, `ACL` RFC 4314, `NAMESPACE`, `IDLE` RFC 2177, `APPEND`, Gmail `X-GM-*`), ManageSieve (RFC 5804 + `vacation` RFC 5230 + `date` RFC 5260), SMTP (`XOAUTH2`, `FUTURERELEASE` RFC 4865, `5.7.139`). | `#![forbid(unsafe_code)]` |
| **L3** | `net` | Transport mạng bất đồng bộ `tokio` + `rustls` (`ring` provider) + `rustls-platform-verifier` (cấm downgrade bản rõ), `hickory-resolver` (DNS SRV RFC 6186), HTTP client (HTTPS-only) cho JMAP/OAuth PKCE loopback/One-Click Unsubscribe/Cloud Upload/AI BYOK & `127.0.0.1` Ollama/LM Studio; cài đặt `MailBackend` (JMAP & IMAP/SMTP), `CloudAttachmentUploader`, `AiProvider`. | `#![forbid(unsafe_code)]` |
| **L3** | `storage` | Cài đặt `ports::MailStore`: file log append-only có magic header + `format_version: u32` + commit record CRC32, kho blob content-addressed SHA-256 (> 1 KiB), crash recovery, compaction, bảng ánh xạ ID nội bộ ↔ server ID, hàng đợi bền vững `pending-ops` & `outbox`, bảng KV settings (templates, signatures, snooze schedule, quick steps, focused inbox overrides, external-forwarding baseline). | `#![forbid(unsafe_code)]` |
| **L4** | `engine` | `EngineFacade` chạy trên `tokio` runtime riêng: điều phối toàn bộ Command/Query & `DomainEvent` bus cho 13 capabilities (multi-account, sync & conflict resolution, compose/signatures/templates/outbox/undo/schedule, search, rules/snooze/sweep/quick steps, shared mailbox, spam/phishing/unsubscribe, encryption & EFAIL guard, `.ics`/VietCalendar bridge, AI assistant với guard cấm tự gửi, print export). | `#![forbid(unsafe_code)]` |
| **L5** | `platform-win` | Adapter Windows cài đặt các trait của `ports`: Windows Credential Manager + AES-256-GCM Token Vault (`SecretStore`), Windows CNG `NCryptSignHash`/`NCryptDecrypt` (`KeyProvider`), CryptoAPI `CertGetCertificateChain` Email Protection EKU & `PFXImportCertStore` (`CertChainVerifier` — hỗ trợ kho Root CA Windows + neo NEAC/CA Việt Nam + USB Token), Gpg4win `S.gpg-agent` TCP+nonce Assuan, MotW `Zone.Identifier` (`AttachmentFileWriter`), `ShellExecuteW` (`BrowserLauncher`), WinRT Toast (`Notifier`), `SuiteAppLauncher` (VietWord/Cell/Slide/PDF), `CalendarBridge` (VietCalendar), Windows Speech/TTS `vi-VN` (`SpeechEngine`), Windows Print spooler (`PrintService`). | `unsafe` cô lập tối thiểu + comment `// SAFETY:` |
| **L6** | `ui-egui` *(hoặc Unified Frontend)* | Lớp giao diện Desktop mỏng giao tiếp 100% qua `EngineFacade` & `DomainEvent`: Reading pane (Right/Bottom/Off), Density, Sort, Conversation view, Rich Compose Toolbar (Format/Link/Table/Pictures/Emoji/Spellcheck), dải cảnh báo bảo mật, hộp thoại xác nhận (nhắc quên đính kèm, RSVP lịch, hóa đơn XML, AI Draft preview). Hỗ trợ IME tiếng Việt (Unikey/EVKey/Windows Telex) & fallback `glow` cho VM/RDP. | `#![forbid(unsafe_code)]` |
| **Apps** | `vietmail-cli`, `vietmail-mcp`, `vietmail`, `xtask` | Composition root: `vietmail-cli` (headless CLI & E2E verification); `vietmail-mcp` (MCP server stdio JSON-RPC 2.0 chỉ đọc/tìm kiếm/tạo Draft, cấm tool gửi/xóa vĩnh viễn); `vietmail` (Desktop app); `xtask` (kiểm tra `layers`, `cargo-deny`, release gates). | `#![forbid(unsafe_code)]` |

## Key Technical Decisions

### 1. Core–Frontend & MCP Contract (`EngineFacade`)
- Mọi tương tác từ Desktop UI, CLI hoặc cổng MCP vào Core đi qua một hợp đồng bất đồng bộ duy nhất trên `tokio`:
  - **Commands & Queries:** `engine.execute(Command) -> Result<CommandResult, EngineError>` và `engine.query(Query) -> Result<QueryResult, EngineError>`.
  - **Events:** `engine.subscribe() -> Receiver<DomainEvent>` (`SyncProgress`, `MailboxUpdated`, `MessageArrived`, `OutboxStateChanged`, `OutboxNeedsReview`, `ConflictDetected`, `AuthRequired`, `ExternalForwardingDetected`, `SnoozeWokeUp`).
  - **DTO & Error Contract:** Toàn bộ đầu vào/đầu ra `#[derive(Serialize, Deserialize)]`, dùng ID ổn định (UUIDv7) và `ErrorCode` enum trung lập ngôn ngữ kèm tham số có cấu trúc (tầng L6 tự bản địa hóa sang tiếng Việt/Anh).
  - **Capabilities-Driven UI:** Mỗi tài khoản cung cấp `AccountCapabilities` (`sieve`, `vacation_sieve`, `delayed_send: Option<u64>`, `sharing`, `label_model`, `server_threading`, `push_mode`, `cloud_upload_limit`), giúp UI/MCP bật/tắt năng lực theo khả năng thực tế của máy chủ thay vì hardcode tên nhà cung cấp.

### 2. Identity Model, Versioned Offline Storage & Decrypted Data Hygiene
- **Định danh nội bộ tách rời ID server:** Mỗi thư có `MessageId` nội bộ ổn định (UUIDv7) gắn với `AccountId`, ánh xạ sang định danh server (`JmapEmailId(String)`, `ImapUid { uidvalidity: u32, uid: u32 }`, hoặc `GmailMsgId(u64)`). Đổi `UIDVALIDITY` hoặc di chuyển thư IMAP không làm vỡ tham chiếu nội bộ khi còn khớp được qua `X-GM-MSGID` / `Message-ID` + hash.
- **Versioned Append-Only Log + SHA-256 Blobs:** File log bắt đầu bằng magic bytes + `format_version: u32` (phục vụ migration); mỗi giao dịch kết thúc bằng bản ghi commit kèm CRC32; khi crash giữa chừng, các bản ghi sau commit cuối hợp lệ bị bỏ qua tự động. Thân thư và tệp đính kèm > 1 KiB lưu write-once theo mã băm SHA-256 để tự động khử trùng lặp, hỗ trợ compaction.
- **Quy mô mục tiêu & Cửa sổ đồng bộ:** Vận hành mượt tới 200.000 thư; thân thư nạp lười (lazy load) từ blob khi mở; cửa sổ đồng bộ toàn văn mặc định **90 ngày** (cấu hình được theo tài khoản), thư cũ hơn giữ metadata hoặc tải theo yêu cầu khi mở/tìm kiếm server.
- **Chính sách dữ liệu giải mã (At-Rest Hygiene):** Bản rõ đã giải mã từ thư S/MIME hoặc OpenPGP **chỉ tồn tại trong RAM khi đang xem** — tuyệt đối không ghi bản rõ xuống blob đĩa và không lập chỉ mục vào `search-index`. Đóng gói sau `ports::MailStore` để sẵn sàng bổ sung backend mã hóa toàn bộ kho offline (như SQLCipher) về sau nếu cần.

### 3. Core Messaging, Safe HTML, Safe Print & Two-Way Sync Conflict Rules
- **Safe HTML Rendering (`html-blocks`):** Chuyển đổi HTML sang cây `DisplayBlock` tĩnh (HTML ≤ 2 MiB, độ sâu ≤ 32, ảnh inline ≤ 16 MiB / 4096×4096 px); bỏ `<script>`, event handler, CSS external URL, chặn ảnh từ xa mặc định, chặn SVG/sai magic bytes, cô lập hoàn toàn ảnh trong `Junk` và cô lập MIME part cho thư đã giải mã EFAIL.
- **Thao tác thư cốt lõi:**
  - **Pin (`vm-pinned`):** Sử dụng ASCII keyword `vm-pinned` (tương thích JMAP keywords và IMAP custom keywords) để đồng bộ ghim thư đa thiết bị; `Query::Threads` và danh sách thư luôn hỗ trợ sắp xếp ghim lên đầu (`pinned_first: true`).
  - **Archive & Delete:** `ArchiveMessage` chuyển thư sang thư mục `MailboxRole::Archive` (hoặc gỡ label `Inbox` để giữ trong `All Mail` trên Gmail). `DeleteMessage` chuyển sang `Trash`, hoặc xóa vĩnh viễn khi đã nằm trong `Trash`/`Junk`.
  - **Safe Print (`PrintDocument`):** Kết xuất `DisplayBlock` + metadata tiêu đề (`From`, `To`, `Cc`, `Date`, `Subject`, danh sách tên đính kèm) sang tài liệu in HTML/PDF tĩnh sạch 100% (không `<script>`, tôn trọng chính sách chặn ảnh từ xa; thư trong `Junk` hoặc thư đã giải mã EFAIL luôn giữ chặn ảnh từ xa khi in).
- **Đồng bộ hai chiều & Xử lý xung đột:**
  - **Hàng đợi `pending-ops` idempotent:** Mọi thao tác ghi bền vững trước dưới dạng delta (`SetKeyword`, `UnsetKeyword`, `PatchMailboxes { add, remove }`, `DeleteMessage`, `UpsertDraft`).
  - **Server Wins Existence:** Nếu thư đã bị xóa vĩnh viễn trên server trước khi `pending-ops` đẩy lên, thao tác đánh dấu/gắn nhãn trên thư đó được hủy gọn (không crash, không hồi sinh thư đã xóa) và đồng bộ trạng thái xóa về local.
  - **IMAP Sync, Sent Append & Gmail Deduplication:** Dùng `CONDSTORE`/`QRESYNC` (RFC 7162) để tải delta; khi `UIDVALIDITY` đổi, xóa ánh xạ UID cũ của thư mục đó và đồng bộ lại; với Gmail IMAP, khử trùng lặp local theo `X-GM-MSGID` và "Move" = thêm label đích + gỡ label nguồn. Sau khi gửi SMTP trên máy chủ IMAP thông thường không tự lưu `Sent` (khác Gmail/Stalwart), tự động `IMAP APPEND` bản sao cờ `\Seen` vào thư mục `SPECIAL-USE \Sent` (lỗi `APPEND` không được làm fail trạng thái đã gửi của thư).
  - **JMAP Sync:** Dùng `Email/changes` theo `state`; khi gặp `cannotCalculateChanges`, tự động đồng bộ lại trong cửa sổ đồng bộ hiện tại.
  - **Xung đột bản nháp hai thiết bị:** Không bao giờ âm thầm ghi đè — giữ cả hai bản (tạo bản nháp xung đột cho thay đổi cục bộ và phát `DomainEvent::ConflictDetected`).
  - **Push Realtime:** `IMAP IDLE` (RFC 2177) cho IMAP và JMAP `EventSource`/WebSocket (RFC 8887) cho Stalwart, kèm exponential backoff + jitter khi rớt mạng.

### 4. Multi-Account Auth, TLS & Credential Storage
- **Stalwart:** JMAP over HTTPS (Basic/Bearer hoặc OAuth 2.0) là giao thức ưu tiên; hỗ trợ IMAP/SMTP fallback.
- **Gmail (MVP):** OAuth 2.0 + PKCE (RFC 7636) qua trình duyệt hệ thống + loopback redirect (`127.0.0.1` cổng động) với `XOAUTH2` cho IMAP/SMTP (`X-GM-THRID`, `X-GM-MSGID`, `X-GM-LABELS`). *(Ghi chú phân phối: scope `https://mail.google.com/` là restricted scope — triển khai nội bộ Workspace dùng app Internal; phân phối công khai yêu cầu Google verification/CASA).*
- **Outlook / M365 (MVP):** OAuth 2.0 + PKCE với `XOAUTH2` cho IMAP/SMTP. Nếu tenant tắt SMTP AUTH (lỗi `5.7.139`), trả `ErrorCode::SmtpAuthDisabledByTenant` rõ ràng để hướng dẫn cấu hình hoặc cắm Microsoft Graph ở giai đoạn sau.
- **Server khác (Mail trường học/doanh nghiệp):** IMAP/SMTP over TLS/STARTTLS (từ chối tuyệt đối downgrade xuống bản rõ) + dò tự động bằng `hickory-resolver` qua DNS SRV (RFC 6186).
- **TLS & Secret Store:** `rustls` (`ring`) + `rustls-platform-verifier`. Trên Windows (`platform-win`), lưu 32-byte master key trong Windows Credential Manager (tránh giới hạn ~2.5 KiB) để mã hóa AES-256-GCM kho refresh token cục bộ (hoặc lưu trực tiếp token gọn nếu dưới ngưỡng). Access token chỉ nằm trong RAM và bọc `zeroize`. Gỡ tài khoản phải xóa sạch cả dữ liệu offline lẫn credential khỏi OS store.

### 5. Conversation Threading, Sorting & Focused Inbox
- **`ThreadIndex` tuyến tính `O(N α(N))`:**
  1. Ưu tiên server thread ID trong phạm vi từng tài khoản (`JMAP threadId`, Gmail `X-GM-THRID`).
  2. Fallback cho IMAP thường: gom hai thư cùng tài khoản khi có **cùng chủ đề đã chuẩn hóa** (bỏ lặp `Re:`, `Fwd:`, `Fw:`, `[...]`) **VÀ** có liên kết qua `Message-ID`, `In-Reply-To` hoặc `References` (đọc tối đa **32** `References` gần nhất, mỗi ID ≤ **998** byte; bỏ qua tự tham chiếu vòng lặp).
- **`Query::Threads`:** Trả danh sách hội thoại theo hộp thư gồm số thư tổng/chưa đọc, danh sách người tham gia, trạng thái ghim/cờ, đoạn trích ngắn, hỗ trợ 4 chế độ sắp xếp (Ngày mới/cũ, Người gửi, Tiêu đề) và tùy chọn `pinned_first: true`.
- **Focused Inbox (GA):** Bộ phân loại thuần cục bộ `model::focused` dựa trên tín hiệu trong hộp thư (từng trao đổi/gửi cho người này, có địa chỉ trực tiếp ở `To:`, không có `List-Unsubscribe`/`Precedence: bulk`) kèm bảng override do người dùng đánh dấu "Luôn chuyển sang Ưu tiên/Khác".

### 6. Folders, Labels, Unified Rule AST, Snooze, OOO, Sweep & Quick Steps
- **Mô hình nhãn chuẩn giao thức (không nhét Unicode thô vào keyword):**
  - `JmapMultiMailbox` (Stalwart): Nhãn Unicode là JMAP Mailbox (một thư thuộc nhiều `mailboxIds`); `keywords` chỉ chứa cờ hệ thống (`$seen`, `$flagged`, `$answered`, `$forwarded`, `$junk`, `$notjunk`) và keyword ASCII `vm-*`.
  - `GmailLabels` (Gmail): Ánh xạ sang `X-GM-LABELS`.
  - `ImapKeywords` (IMAP thường): Ánh xạ tên hiển thị Unicode sang ASCII keyword `vm-label-<slug>` kèm bảng ánh xạ cục bộ.
- **Rule AST thống nhất (`model`):**
  - **Stalwart (`capabilities.sieve == true`):** Biên dịch `RuleAst` sang Sieve (RFC 5228) dùng `:mailboxid` (RFC 9042, không gãy khi đổi tên thư mục) vào script con `vietmail-rules.sieve` nạp qua `include` (RFC 6609) để **không ghi đè** các script sẵn có khác; đẩy qua JMAP Sieve (RFC 9661) hoặc ManageSieve (RFC 5804).
  - **Tài khoản ngoài (client fallback):** Chạy chỉ trên thư mới vượt **high-water mark**, ngân sách **≤ 200 ms/thư**, chỉ cho phép hành động **idempotent** (gắn nhãn, di chuyển, đánh dấu đọc/gắn cờ — cấm auto-forward ở client để tránh gửi trùng trên nhiều máy).
- **External Forwarding Alert (Beta):** Khi thêm rule `Action::Forward { to }` trỏ ra ngoài `organization_domains`, hoặc khi đồng bộ phát hiện lệnh `redirect` mới trên server Sieve trỏ ra ngoài so với baseline đã xác nhận, phát `DomainEvent::ExternalForwardingDetected { account, target_address, source }`.
- **Snooze (Beta):** Lưu lịch `SnoozeItem { message, original_mailbox, wake_at }` trong settings và ẩn khỏi `Inbox` (di chuyển `Snoozed` nếu có hoặc gắn `vm-snoozed`). Khi `Clock::now() >= wake_at`, Engine worker tự trả thư về `Inbox`, gỡ `vm-snoozed`, đánh dấu nổi bật và phát `DomainEvent::SnoozeWokeUp`.
- **Automatic Replies / Out-of-Office (Beta):** Quản lý script Sieve riêng `vietmail-vacation.sieve` dùng `vacation` (RFC 5230) + `date` (RFC 5260) nạp qua `include` (RFC 6609), độc lập hoàn toàn với `vietmail-rules.sieve`.
- **Sweep & Quick Steps (GA):** `Sweep` hỗ trợ 4 chế độ dọn thư theo người gửi (di chuyển tất cả, di chuyển tất cả + tạo rule tương lai, chỉ giữ thư mới nhất, giữ thư trong N ngày gần nhất). `QuickStep { id, name, shortcut, actions }` thực thi tuần tự các bước và đẩy vào `pending-ops`.

### 7. Offline Vietnamese Search, HTML Indexing, Server Expansion & Attachment Search
- Inverted word index pure Rust với tokenizer tiếng Việt thống nhất (chữ thường, NFD bỏ dấu combining marks, `đ/Đ → d`) trên các trường `subject`, `from`, `to`, `cc`, `body` (gồm cả văn bản sạch trích xuất qua `html-blocks::extract_plain_text` cho HTML-only email; tuyệt đối loại trừ thư mã hóa), `attachment` (tên tệp ở MVP, bổ sung nội dung toàn văn ở GA).
- Khớp tiền tố từ và parser truy vấn có cấu trúc: `from:`, `to:`, `cc:`, `subject:`, `has:attachment`, `is:unread`, `is:pinned`, `is:flagged`, `after:`, `before:`, `filename:`.
- Mở rộng tìm kiếm lên server qua `JMAP Email/query` hoặc `IMAP SEARCH`, khử trùng lặp theo `MessageId`/server ID và nạp thân thư theo yêu cầu.
- **Attachment Full-Text Search (GA):** Trích xuất văn bản qua `ports::AttachmentTextExtractor` cho TXT/PDF/DOCX/XLSX (≤ 10 MiB, timeout 500 ms), bỏ qua tệp nguy hiểm và thư mã hóa.

### 8. Compose Automation, Outbox State Machine & Vietnamese Compose Aids
- **Chữ ký & Mẫu thư:** Tách chữ ký thư mới và Reply/Forward; đồng bộ cặp chữ ký mặc định lên Stalwart qua `JMAP Identity` (`htmlSignature`/`textSignature`), lưu cục bộ biến thể Reply/Forward. Mẫu thư tùy chỉnh lưu dạng RFC 5322 trong thư mục `Templates`.
- **Built-in Student Templates Pack:** Bộ mẫu tiếng Việt chuẩn mực (`xin-phep-nghi`, `hoi-diem`, `xin-xac-nhan`, `nop-bai-gui-tai-lieu`) kèm metadata kiểm tra xưng hô chuẩn (`Kính gửi Thầy/Cô`, `Em tên là...`, `Trân trọng`) lưu tĩnh ở `model`, cho phép nhân bản vào `Templates` để tùy biến.
- **Forgotten Attachment Detector:** Quét pure-Rust trước lệnh `Send` trên tiêu đề và phần nội dung mới viết (bỏ phần trích dẫn `>`/reply history) tìm cụm từ VN/EN chỉ ý định đính kèm (`đính kèm`, `tệp kèm theo`, `file đính kèm`, `gửi kèm`, `xem file`, `attachment`, `attached`, `enclosed`). Nếu chưa đính kèm tệp và `acknowledge_no_attachment == false`, trả `ErrorCode::PossibleMissingAttachment { matched_phrase }`.
- **Vietnamese Spellcheck (`vs-proof-vi` 3 tầng):** Trait `ports::SpellChecker` nhận văn bản thuần + locale (`vi-VN`), trả `SpellDiagnostic { span, tier: Typo | ToneDiacritic | GrammarStyle, suggestions }`.
- **Large Attachment → Cloud Link:** Khi tổng đính kèm vượt ngưỡng cấu hình (mặc định 20 MiB trên tài khoản có `capabilities.cloud_upload_limit`), gọi `ports::CloudAttachmentUploader` tải lên lưu trữ đám mây, nhận liên kết có thời hạn và chèn thẻ liên kết chuẩn hóa vào thân thư thay vì nhúng MIME quá cỡ.
- **Máy trạng thái Outbox (chống gửi trùng & mất thư):**
  - `Pending { send_at }` → `Dispatching { started_at }` (fsync trước khi truyền) → `Sent` | `FailedRetryable { reason, attempts }` (lỗi xảy ra trước điểm cam kết gửi của server) | `UncertainNeedsReview { started_at, reason }` (crash/đứt kết nối sau khi đã bắt đầu truyền).
  - `Undo Send` (trễ cấu hình 5–30s) và `Send Later` fallback dùng chung trạng thái `Pending { send_at }`; chỉ được rút về `Draft` khi còn ở `Pending`.
  - Khi khởi động lại sau crash: `Pending` tiếp tục gửi khi tới hạn; `UncertainNeedsReview` **không bao giờ tự gửi lại** và **không bao giờ bị xóa** — phát `DomainEvent::OutboxNeedsReview`.
  - **Server-side Scheduled Send (Stalwart):** Ưu tiên JMAP delayed submission (`sendAt`/`undoStatus`) hoặc `SMTP FUTURERELEASE` (RFC 4865) trong giới hạn `capabilities.delayed_send`; vượt ngưỡng hoặc tài khoản ngoài thì fallback Outbox cục bộ với cờ `scheduled_locally: true`, hỗ trợ hủy lịch gửi ở cả hai chế độ.

### 9. Anti-Spam, Phishing Defense, Attachment Hardening & Safe Unsubscribe
- **Spam & One-Click Report:** Stalwart chạy SPF/DKIM/DMARC + spam scoring và đẩy thư rác vào `Junk` (client cô lập hoàn toàn ảnh trong `Junk`). Lệnh `ReportMessage { account, message, kind: Spam | Phishing }` nguyên tử: gắn `$junk` / gỡ `$notjunk`, di chuyển vào `Junk`, kích hoạt học spam server và (với `Phishing`) ghi sự kiện bảo mật / tùy chọn báo cáo quản trị nội bộ.
- **Tamper-Resistant `Authentication-Results`:** Chỉ đọc header trên cùng có `authserv-id` khớp cấu hình máy chủ nhận thư của tài khoản; phát `AuthWarning::DmarcFail` / `SpfFail` khi xác thực thất bại.
- **External Sender & Phishing Detection:** So sánh domain `From` với `organization_domains` để gắn `PhishingWarning::ExternalSender { sender_domain }`. So khớp domain người gửi với Contacts + `Sent` qua Unicode TR39 skeleton và Punycode (RFC 3492); cảnh báo tên hiển thị chứa email khác và link có text URL khác domain `href`.
- **Attachment Defense (Single Source of Truth ở `link`/`core-types`):**
  - Danh sách đuôi nguy hiểm thống nhất: `.exe`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.jse`, `.lnk`, `.iso`, `.scr`, `.html`, `.htm`, `.svg`, `.hta`, `.msi`, `.jar`, `.wsf`, `.cpl`, `.chm`, `.vhd`, `.vhdx`, `.img`, `.one`, `.xll`, `.reg`, `.docm`, `.xlsm`, `.pptm`; kiểm tra double extension, magic bytes (`MZ`, ELF, Mach-O, script/HTML/SVG), và cảnh báo `.zip` chứa tệp thực thi bên trong.
  - **Tệp nén có mật khẩu:** Kiểm tra ZIP bit 0 (`general purpose bit flag & 0x0001 != 0`) / WinZip AES method `99`, RAR4/RAR5 encrypted header flags (`0x0004`/`0x0080`), 7z (`37 7A BC AF 27 1C` + `kEncodedHeader`/AES codec `06 F1 07 01`) → `AttachmentBlockReason::PasswordProtectedArchive`.
  - **Hostile Filename & MotW:** Loại bỏ RTLO (`U+202E`), `../`/`/`/`\`, tên thiết bị Windows (`CON`, `NUL`, `PRN`, `AUX`, `COM1`–`9`, `LPT1`–`9`), dấu `:` (ADS), dấu chấm/khoảng trắng cuối; bắt buộc ghi Mark-of-the-Web (`Zone.Identifier`, `ZoneId=3`) qua `platform-win`.
- **Safe One-Click Unsubscribe:** Đọc `List-Unsubscribe` (RFC 2369) và `List-Unsubscribe-Post: List-Unsubscribe=One-Click` (RFC 8058). Chỉ hiển thị khi thư không có `DmarcFail` và KHÔNG nằm trong `Junk`. Khi xác nhận: ưu tiên HTTPS POST `List-Unsubscribe=One-Click` (không gửi cookie/credential, cấm redirect sang HTTP); nếu chỉ có `mailto:` thì tạo bản nháp/xác nhận trước khi gửi.

### 10. Pure-Rust Cryptography (S/MIME + Vietnam CA, OpenPGP) & EFAIL Defense
- **Thống nhất `SignatureStatus` (4 trạng thái):** `Verified`, `ValidUntrustedSigner`, `Tampered`, `Unverifiable { reason }`, kèm `revocation_checked: bool` và `coverage: Whole | Partial` (chỉ trả `Verified` khi `coverage == Whole`, chuỗi tin cậy hợp lệ, khớp `From` và còn hạn).
- **S/MIME (RFC 8551 / CMS RFC 5652 / X.509 RFC 5280):**
  - Dựng/xác minh CMS bằng RustCrypto hỗ trợ cả **AES-CBC (`EnvelopedData`)** và **AES-GCM (`AuthEnvelopedData`)** theo `SMIMECapabilities`; từ chối MD5, SHA-1, RSA < 2048 bit.
  - Ký/giải mã bằng khóa riêng ủy quyền qua `ports::KeyProvider` → Windows CNG (`NCryptSignHash`/`NCryptDecrypt`), hỗ trợ khóa non-exportable và USB Token PKCS#11/CSP/CNG (không bao giờ xuất khóa riêng).
  - Kiểm tra chuỗi theo EKU Email Protection (`1.3.6.1.5.5.7.3.4`) qua Windows CryptoAPI (`CertGetCertificateChain` + `CertVerifyCertificateChainPolicy`) và nhập `.p12`/`.pfx` qua `PFXImportCertStore`. Hỗ trợ đầy đủ **CA Việt Nam (NEAC / VNPT-CA / Viettel-CA / BKAV-CA / FPT-CA)** thông qua kho Root CA Windows kết hợp tùy chọn nạp neo Vietnam National Root CA (NEAC) trong cấu hình `CertChainVerifier`. Chính sách CRL/OCSP minh bạch (`revocation_checked = false` khi offline).
- **OpenPGP (RFC 3156 / 9580):**
  - Dùng `pgp` (rPGP, `default-features = false`), từ chối gói thiếu MDC.
  - Trên Windows (Gpg4win), `platform-win` đọc `S.gpg-agent` (TCP loopback + 16-byte nonce) để giao tiếp Assuan (`INQUIRE`, `SIGKEY`, `SETHASH`, `PKSIGN`, `PKDECRYPT`). Khóa công khai thu thập tự động mang trạng thái `Unverified` cho tới khi người dùng xác nhận fingerprint.
- **Phòng thủ EFAIL & Memory Hygiene:** Mọi thư có phần đã giải mã bắt buộc cấm tải tài nguyên từ xa, render cô lập từng MIME part, mặc định bật mã hóa khi Reply, không ghi bản rõ xuống đĩa/index, và xóa sạch secret/passphrase trong RAM bằng `zeroize`.

### 11. Shared Mailbox (Stalwart JMAP Sharing + IMAP ACL/NAMESPACE)
- Mô hình hóa Shared Mailbox là một `MailboxTree` con dưới tài khoản chính (tách riêng bộ đếm chưa đọc, `Drafts`, `Sent`, chữ ký và `SharedPermissions`, trả `ErrorCode::PermissionDenied` khi chỉ đọc).
- Phát hiện và gắn qua **JMAP Sharing** (MVP) và **IMAP `NAMESPACE` + `ACL` (RFC 4314)** (Beta); gửi thay mặt dùng `Identity` nhóm và lưu `Drafts`/`Sent` vào hộp thư chung.
- **Keyword Workflow & Chống xung đột giả:** Dùng `vm-status-open`, `vm-status-pending`, `vm-status-done` (loại trừ nhau) và `vm-assignee-<principalId>` (tối đa 1), cấu hình qua `StatusWorkflowConfig`. Patch nguyên tử kèm JMAP `ifInState`: khi gặp `stateMismatch`, gọi `Email/changes(sinceState)` — nếu thư đích không đổi thì tự retry (tối đa 3 lần, không xung đột giả); nếu thư đích đã đổi thì nạp metadata mới và phát `ConflictDetected`. Trên IMAP dùng `STORE ... (UNCHANGEDSINCE <modseq>)`.

### 12. VietSoft Suite Integrations (`.ics` ↔ VietCalendar, Office Hand-Off, e-Invoice XML)
- **`.ics` / iMIP (RFC 6047) ↔ `VietCalendar` (MVP):** `model::ical` phân tích `text/calendar` hoặc đính kèm `.ics` (≤ 1 MiB, ≤ 50 sự kiện) lấy `METHOD`, `UID`, `SUMMARY`, `DTSTART`/`DTEND` (timezone-aware), `RRULE`, `LOCATION`, `ORGANIZER`, `ATTENDEE`. Lệnh `RespondCalendarInvite` gửi iMIP `METHOD:REPLY` qua Outbox và đồng bộ sang `VietCalendar` qua `ports::CalendarBridge`. Lời mời từ người lạ mặc định ở trạng thái `PendingApproval` (không tự chèn lịch).
- **Office Hand-Off (MVP):** `ports::SuiteAppLauncher` ánh xạ `.docx`/`.odt` → `VietWord`, `.xlsx`/`.ods` → `VietCell`, `.pptx`/`.odp` → `VietSlide`, `.pdf` → `VietPDF`; bắt buộc chạy kiểm tra an toàn (chặn macro/sai magic bytes), ghi ra thư mục tạm cách ly kèm MotW (`ZoneId=3`), rồi mới bàn giao app đích.
- **Hóa đơn điện tử XML Việt Nam (GA — Thông tư 78 / Nghị định 123):** `model::einvoice` phân tích tệp `.xml` ≤ 2 MiB với parser tắt hoàn toàn DTD/external entity (chống XXE), trích xuất `<HDon><DLHDon>` / `<TTChung>`, `<NBan>`, `<NMua>`, `<TToan>`, `<MCCQT>`, kiểm tra hiện diện & cấu trúc `<DSCKS>`, trả `EInvoiceSummary` và hỗ trợ xuất bảng kê CSV/JSON.

### 13. AI Plug-in (BYOK/Local), MCP Gateway & OS Speech
- **MCP Server (`apps/vietmail-mcp`, MVP):** Stdio JSON-RPC 2.0 bọc `EngineFacade`. Các tool hợp lệ: `search_emails`, `list_mailboxes`, `read_thread`, `get_message_summary`, `create_draft`, `update_draft`, `list_templates`, `apply_label_suggestion`. **Rào chắn cứng:** KHÔNG tồn tại tool `send_email` hay xóa vĩnh viễn trên MCP surface; mọi bản nháp do agent tạo mang cờ `created_by_agent = true`.
- **AI Plug-in (`ports::AiProvider`, Beta/GA):** Hỗ trợ BYOK Cloud API (Anthropic Claude, OpenAI, Google Gemini; API key lưu trong OS Secret Store; không OAuth AI theo ADR-0012) và Local Model (`127.0.0.1` Ollama / LM Studio). Phục vụ Tóm tắt chuỗi thư, Dịch, Viết lại theo giọng & người nhận (Beta) và Smart Reply tối đa 3 gợi ý mở ra Draft (GA). **Rào chắn bảo mật:** Cấm tuyệt đối gửi nội dung thư đã giải mã S/MIME/OpenPGP lên BYOK Cloud AI; bọc nội dung email trong ranh giới phân tách dữ liệu để chống prompt injection.
- **OS Speech (`ports::SpeechEngine`, Beta):** Ủy quyền cho Windows Speech Recognition (`vi-VN`) cho `Dictate` và Windows SpeechSynthesizer (`vi-VN`) cho `Read Aloud` / `Immersive Reader`, tự động báo `CapabilityMissing` khi thiếu gói ngôn ngữ.

## Pre-Implementation & Verification Spikes

1. **Stalwart Live Capabilities Spike:** Pin phiên bản Stalwart cụ thể; xác nhận JMAP Sharing (`session.accounts`, `EmailSubmission`, `Sent` chung), Group `Identity` Send-As, `maxDelayedSend` & `SMTP FUTURERELEASE`, hành vi strip/chèn đầu `Authentication-Results`, JMAP Sieve `include` (RFC 6609), `:mailboxid` (RFC 9042), và `vacation` (RFC 5230) + `date` (RFC 5260).
2. **Windows CNG, CryptoAPI & Vietnam CA Spike:** Xác nhận `PFXImportCertStore`, `NCryptSignHash`/`NCryptDecrypt`, `CertGetCertificateChain` với EKU Email Protection (`1.3.6.1.5.5.7.3.4`) trên cả chứng thư quốc tế lẫn CA Việt Nam (NEAC/VNPT/Viettel/BKAV/FPT) & USB Token, kiểm thử tương thích CMS với Outlook/Thunderbird.
3. **Gpg4win Assuan Spike:** Xác nhận đọc `S.gpg-agent` (TCP loopback + 16-byte nonce) trên Windows và bắt tay Assuan (`PKSIGN`/`PKDECRYPT`).
4. **Vietnamese IME & OS Speech Spike:** Kiểm chứng gõ tiếng Việt (Unikey/EVKey/Windows Telex) trên `egui`/`winit` (+ fallback `glow` cho VM/RDP) và chất lượng gói giọng nói `vi-VN` của Windows Speech/TTS.
5. **VietSoft Suite IPC Contract Spike:** Chốt giao thức bàn giao `.ics`/RSVP với `VietCalendar`, khởi chạy tệp kèm MotW với `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, và giao diện gọi `vs-proof-vi`.

## Risks / Trade-offs

| Rủi ro / Đánh đổi | Hướng giảm thiểu |
|---|---|
| Phạm vi sản phẩm đầy đủ lớn (13 capabilities, MVP → Beta → GA) dễ làm phình Core | Phân đợt chặt chẽ (`MVP` → `Beta` → `GA`), cô lập mọi tích hợp ngoài sau trait `ports` (L0) và kiểm soát phụ thuộc bằng `cargo xtask layers`. |
| Prompt injection qua nội dung email khi dùng AI / MCP | MCP không cung cấp tool `Send`/`Purge`; nội dung gửi AI bị strip HTML và bọc ranh giới untrusted; cấm gửi thư đã giải mã lên AI cloud. |
| Tự dựng/verify CMS quanh RustCrypto `cms` phức tạp (CRLF canonicalization, `signedAttrs`, AES-CBC/GCM) | Làm spike tuần 1 với vector thực từ Outlook/Thunderbird và chứng thư CA Việt Nam; ủy quyền khóa riêng qua Windows CNG. |
| Tenant Microsoft 365 mới tắt SMTP AUTH mặc định (`5.7.139`) | Phát hiện rõ `ErrorCode::SmtpAuthDisabledByTenant`; kiến trúc `MailBackend` sẵn sàng cắm Microsoft Graph adapter ở giai đoạn tiếp theo. |
| Append-only log có thể tốn RAM trên hộp thư > 200k thư | Áp dụng cửa sổ đồng bộ 90 ngày mặc định, lazy load body từ SHA-256 blobs, hỗ trợ compaction và trừu tượng hóa sau `ports::MailStore`. |
| Hóa đơn điện tử XML có nguy cơ XXE / XML bomb | Parser XML pure-Rust tắt hoàn toàn DTD/external entities, giới hạn cứng 2 MiB và độ sâu XML ≤ 32. |
| Phân phối công khai OAuth Gmail yêu cầu Google verification / CASA | Rõ phạm vi triển khai: tổ chức nội bộ Workspace dùng app `Internal`; bản công khai lập kế hoạch verification riêng. |
| Chất lượng OS Speech tiếng Việt (`Dictate`/`Read Aloud`) phụ thuộc gói ngôn ngữ Windows | Tách sau `ports::SpeechEngine`, dò khả dụng gói `vi-VN` lúc chạy và trả `CapabilityMissing` rõ ràng thay vì crash. |
