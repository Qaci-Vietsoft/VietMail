# Proposal: VietMail — Local-First Desktop Email Client (MVP → Beta → GA)

## Why

Team cần xây dựng **VietMail** — ứng dụng email desktop **local-first** chạy trên **Windows và macOS** trong hệ sinh thái sản phẩm **VietSoft** (`VietWord`, `VietCell`, `VietSlide`, `VietPDF`, `VietBrowser`, `VietMail`, `VietCalendar`, `VietNotion`), kết hợp với mail server tự chủ **Stalwart** và kết nối mượt mà tới các tài khoản ngoài (Gmail, Outlook/M365, email trường học/doanh nghiệp qua IMAP/SMTP).

Sản phẩm cần đáp ứng trọn vẹn bảng yêu cầu chức năng **VS-FEAT-01** (`01-doi-chieu-menu-microsoft-google.xlsx`, Sheet `VietMail`, `Ý xuyên suốt` và điểm tích hợp `VietCalendar`) qua 3 đợt phát hành **MVP → Beta → GA**, đồng thời đạt chuẩn kỹ thuật cao về an toàn bảo mật và khả năng mở rộng:
- **Kiến trúc Core-first & UI-agnostic (L0–L5):** Tham khảo kiến trúc phân lớp chặt chẽ, giao thức sans-IO và kỷ luật an toàn hostile-input của **MailCraft**; toàn bộ nghiệp vụ cốt lõi viết bằng **pure Rust** theo mô hình **Ports & Adapters** kết hợp **Engine Façade** (`Command`/`Query` + `DomainEvent` stream), tách biệt tuyệt đối khỏi tầng giao diện để Frontend thống nhất, CLI headless và cổng MCP cùng dùng chung một lõi duy nhất.
- **Sạch giấy phép & chạy tốt trên Windows và macOS:** Không dùng WebView2/Electron để hiển thị nội dung thư, không phụ thuộc C OpenSSL (`openssl-sys`), không dùng crate GPL/LGPL/AGPL/MPL (kiểm soát tự động bằng `cargo-deny`).
- **Bản địa hóa sâu cho người dùng Việt Nam:** Tìm kiếm tiếng Việt không dấu (`đ/Đ → d`), kiểm tra chính tả 3 tầng (`vs-proof-vi`), bộ mẫu thư sinh viên, hỗ trợ IME tiếng Việt, chữ ký số S/MIME tương thích CA Việt Nam (NEAC/VNPT/Viettel/BKAV/FPT) & USB Token, trợ năng giọng nói `vi-VN`, và nhận diện hóa đơn điện tử XML chuẩn Thông tư 78 / Nghị định 123.
- **AI & MCP an toàn tuyệt đối:** Hỗ trợ cổng MCP cho agent ngoài và plug-in AI BYOK/Local theo ADR-0012 với nguyên tắc bất biến **AI không bao giờ tự gửi thư hoặc tự xóa vĩnh viễn**.

## What Changes

Xây dựng trọn bộ ứng dụng **VietMail** từ đầu đến cuối gồm **13 nhóm năng lực (Capabilities)** từ tầng L0 (Core Types & Ports) đến L6 (Desktop UI / CLI / MCP):

1. **`email-messaging`**: Đọc HTML an toàn qua cây `DisplayBlock` tĩnh (không WebView), soạn/trả lời/trả lời tất cả/chuyển tiếp (gồm `Direct replies to` và `Request read receipt` ở GA), thao tác thư cốt lõi (`Delete`, `Archive`, `Move`, `Pin`, `Flag`, `Read/Unread`), in thư an toàn (`Print`), lưu trữ cục bộ có phiên bản (append-only log + SHA-256 blobs) và chạy offline đầy đủ (đọc, soạn, xếp hàng gửi khi mất mạng) ở Beta, đồng bộ hai chiều có xử lý xung đột và cửa sổ đồng bộ cấu hình được, truyền tải TLS bắt buộc.
2. **`multi-account`**: Quản lý đa tài khoản cách ly (Stalwart JMAP, Gmail OAuth 2.0 + PKCE, Outlook/M365 OAuth 2.0 + PKCE, mail trường học/doanh nghiệp IMAP/SMTP + DNS SRV RFC 6186), dò `AccountCapabilities`, lưu secret an toàn qua kho bí mật hệ điều hành (Windows Credential Manager / macOS Keychain), và cấu hình trả lời tự động khi vắng mặt (`Automatic Replies` qua Sieve `vacation` ở Beta).
3. **`email-threading`**: Gom nhóm hội thoại ưu tiên server thread ID (`JMAP threadId`, Gmail `X-GM-THRID`), fallback Union-Find tuyến tính có chặn DoS header, truy vấn danh sách hội thoại hỗ trợ sắp xếp và ưu tiên thư ghim, và phân loại `Focused / Other` (Ưu tiên/Khác ở GA).
4. **`folders-labels-rules`**: Cây thư mục hai chiều (tạo/đổi tên/di chuyển/xóa, chặn xóa thư mục hệ thống), mô hình nhãn đúng chuẩn giao thức (`JmapMultiMailbox`, `GmailLabels`, `ImapKeywords` ASCII) + ghim thư (`vm-pinned`), Rule AST biên dịch Sieve trên Stalwart (`include` RFC 6609, `:mailboxid` RFC 9042) & fallback client-side rules idempotent, cảnh báo quy tắc chuyển tiếp ra tên miền ngoài (Beta), `Snooze` tạm ẩn tới giờ hẹn (Beta), `Sweep` dọn thư theo người gửi & `Quick Steps` chuỗi thao tác 1 nút (GA).
5. **`email-search`**: Inverted word index pure Rust cho tiếng Việt không dấu (`đ/Đ → d`) trên cả thư văn bản thuần lẫn nội dung trích xuất từ HTML-only email, ngôn ngữ truy vấn có cấu trúc (`from:`, `to:`, `cc:`, `subject:`, `has:attachment`, `is:unread`, `is:pinned`, `is:flagged`, `after:`, `before:`, `filename:`), mở rộng tìm trên server khử trùng lặp, và tìm kiếm toàn văn trong nội dung tệp đính kèm TXT/PDF/DOCX/XLSX (GA).
6. **`compose-automation`**: Chữ ký đồng bộ qua `JMAP Identity` (biến thể Reply/Forward lưu cục bộ), mẫu thư + bộ mẫu dựng sẵn cho sinh viên kèm kiểm tra xưng hô chuẩn, nhắc quên đính kèm (VN/EN), kiểm tra chính tả tiếng Việt 3 tầng (`vs-proof-vi`), chuyển tệp đính kèm lớn thành link cloud, máy trạng thái Outbox tường minh (`Pending` → `Dispatching` → `Sent`/`FailedRetryable`/`UncertainNeedsReview`) cho Hoàn tác gửi (5–30s) & Hẹn giờ gửi fallback, và hẹn giờ gửi phía server Stalwart (`SMTP FUTURERELEASE` / JMAP delayed submission) kèm hủy lịch gửi.
7. **`spam-phishing-defense`**: Lọc SPF/DKIM/DMARC/spam trên Stalwart & nút báo cáo Spam/Phishing 1 chạm, xác minh duy nhất header `Authentication-Results` trên cùng khớp `authserv-id`, cảnh báo người gửi bên ngoài (External Sender Banner), phát hiện giả mạo domain Unicode TR39/Punycode/tên hiển thị/lệch link, chặn tệp nguy hiểm theo danh sách mở rộng thống nhất + macro Office + magic bytes + tệp nén có mật khẩu (ZIP/RAR/7z) + làm sạch tên tệp hostile + dấu nguồn tải xuống của hệ điều hành (Windows Mark-of-the-Web `Zone.Identifier`, macOS `com.apple.quarantine`), và nút `Unsubscribe` một chạm an toàn (RFC 2369 / RFC 8058).
8. **`email-encryption`**: Thống nhất 4 trạng thái xác minh chữ ký (`Verified`, `ValidUntrustedSigner`, `Tampered`, `Unverifiable`), S/MIME pure Rust (RustCrypto CMS) + kho khóa hệ điều hành (Windows CNG/CryptoAPI, macOS Security.framework/CryptoTokenKit) hỗ trợ đầy đủ CA Việt Nam (Root CA chuẩn NEAC, VNPT, Viettel, BKAV, FPT) và USB Token, OpenPGP qua `pgp` (rPGP) + `gpg-agent` Assuan (Gpg4win TCP+nonce trên Windows, Unix socket trên macOS), phòng thủ EFAIL toàn diện và vệ sinh bộ nhớ nhạy cảm (`zeroize`).
9. **`shared-mailbox`** (Beta): Hộp thư dùng chung & ủy quyền (Delegation) trên Stalwart (JMAP Sharing + IMAP ACL RFC 4314 / NAMESPACE), gửi thay mặt nhóm qua `Identity` chung + lưu `Drafts`/`Sent` chung, workflow cộng tác bằng ASCII keyword không tiền tố `$` (`vm-status-*`, `vm-assignee-<principalId>`) kết hợp kiểm soát xung đột chính xác (không xung đột giả).
10. **`suite-integrations`**: Phân tích lời mời họp `.ics`/iMIP (RFC 6047) kèm RSVP (`Accept`/`Decline`/`Tentative`) và đồng bộ hai chiều sang `VietCalendar` (MVP), mở tệp Office đính kèm an toàn kèm MotW qua `VietWord`/`VietCell`/`VietSlide`/`VietPDF` (MVP), và nhận diện + kiểm tra chữ ký số hóa đơn điện tử XML chuẩn Việt Nam Thông tư 78 / Nghị định 123 (GA).
11. **`ai-and-mcp`**: Cổng MCP (Model Context Protocol) cho agent bên ngoài với rào chắn an toàn tuyệt đối (**AI KHÔNG BAO GIỜ tự gửi thư**) ở MVP; kiến trúc Plug-in AI hỗ trợ BYOK (Claude/OpenAI/Gemini) và mô hình cục bộ (Ollama/LM Studio, không đăng nhập OAuth bằng tài khoản AI theo ADR-0012) phục vụ Tóm tắt chuỗi thư, Dịch, Viết lại theo giọng & người nhận (Beta) và Gợi ý trả lời nhanh Smart Reply (GA).
12. **`accessibility-speech`**: Nhập giọng nói tiếng Việt qua OS Speech-to-Text (`Dictate`) và Đọc to / Chế độ đọc tập trung (`Read Aloud` / `Immersive Reader`) qua OS TTS ở Beta.
13. **`frontend-ui-shell`**: Hợp đồng `EngineFacade` (Command/Query + `DomainEvent` + `ErrorCode` + `AccountCapabilities`), `vietmail-cli` headless kiểm thử toàn tuyến, và lớp giao diện Desktop (Reading pane, Density, Sort, Conversation view, Rich Editor Toolbar gồm Format/Link/Table/Pictures/Emoji/Spellcheck, dải cảnh báo bảo mật, tương thích bộ gõ tiếng Việt IME và fallback `glow`).

## Capabilities

### New Capabilities

- `email-messaging`: Đọc HTML an toàn, soạn/trả lời/chuyển tiếp, thao tác thư cốt lõi (Delete/Archive/Move/Pin/Flag), in thư an toàn, lưu trữ cục bộ (offline đầy đủ ở Beta), đồng bộ hai chiều & TLS.
- `multi-account`: Đa tài khoản cách ly, OAuth 2.0 + PKCE, DNS SRV, kho secret OS, và Automatic Replies (Sieve vacation).
- `email-threading`: Gom hội thoại server/Union-Find chống DoS, truy vấn sắp xếp hội thoại, và Focused Inbox.
- `folders-labels-rules`: Cây thư mục hai chiều, nhãn chuẩn giao thức, Rule AST (Sieve + client fallback), cảnh báo chuyển tiếp ra ngoài, Snooze, Sweep & Quick Steps.
- `email-search`: Inverted index tiếng Việt không dấu (plain + HTML), truy vấn có cấu trúc, mở rộng tìm server, và tìm trong nội dung tệp đính kèm.
- `compose-automation`: Chữ ký, mẫu thư + bộ mẫu sinh viên, nhắc quên đính kèm, chính tả `vs-proof-vi`, tệp lớn → link cloud, Outbox state machine, Undo Send & Scheduled Send.
- `spam-phishing-defense`: Lọc spam + báo cáo 1 chạm, `Authentication-Results`, cảnh báo người gửi ngoài/phishing/homograph, chặn đính kèm nguy hiểm + nén có mật khẩu + MotW, và Unsubscribe an toàn.
- `email-encryption`: S/MIME (gồm CA Việt Nam & USB Token) và OpenPGP qua kho khóa hệ điều hành (Windows CNG / macOS Keychain) và `gpg-agent`, 4 trạng thái xác minh, phòng thủ EFAIL.
- `shared-mailbox` (Beta): Gắn hộp thư nhóm & ủy quyền, gửi thay mặt nhóm, workflow cộng tác chống xung đột giả.
- `suite-integrations`: Tích hợp lịch `.ics` ↔ `VietCalendar`, mở tệp Office qua `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, và nhận diện hóa đơn điện tử XML.
- `ai-and-mcp`: Cổng MCP an toàn, Plug-in AI BYOK/Local, tóm tắt/dịch/viết lại/Smart Reply với nguyên tắc AI không tự gửi thư.
- `accessibility-speech`: Nhập giọng nói (`Dictate`) và đọc to (`Read Aloud` / `Immersive Reader`) sử dụng API gốc của hệ điều hành.
- `frontend-ui-shell`: Hợp đồng `EngineFacade`, `vietmail-cli` headless và lớp trình bày Desktop UI (Reading pane, Density, Sort, Rich Editor, IME tiếng Việt).

### Modified Capabilities

*(None — đặc tả greenfield xây dựng trọn vẹn từ đầu.)*

## Out of Scope (Explicitly Excluded)

Theo `VS-FEAT-01` và các quyết định kiến trúc nền tảng:
- **Poll (Bình chọn trong email):** Không triển khai.
- **Họp trực tuyến / Video (Teams / Google Meet / Present online):** Không triển khai (chỉ hỗ trợ dán liên kết họp bất kỳ vào nội dung thư).
- **Đăng nhập OAuth bằng tài khoản AI (vd: "Sign in with Claude"):** Không triển khai theo ADR-0012 (chỉ dùng BYOK API key, mô hình cục bộ `127.0.0.1`, hoặc điều khiển từ ngoài qua cổng MCP).
- **Chạy mã Add-in / Extension bên thứ ba bên trong tiến trình ứng dụng ở MVP:** Không triển khai vì rủi ro bảo mật (thay bằng cổng MCP và gói tác vụ AI dạng văn bản thuần).
- **Giao thức cũ / độc quyền:** POP3, Exchange EWS, Zimbra SOAP, import `.pst` (tách riêng nếu có nhu cầu doanh nghiệp về sau).
- **Microsoft Graph API đầy đủ trong MVP:** Giai đoạn MVP dùng Outlook/M365 qua `XOAUTH2 IMAP/SMTP` (nhận diện rõ lỗi SMTP AUTH bị tắt `5.7.139`); Microsoft Graph sẽ cắm bổ sung sau qua trait `MailBackend` mà không đổi kiến trúc Core.
- **Phiên bản Mobile / Web / Linux:** Tập trung Desktop Windows và macOS; kiến trúc Core pure Rust sẵn sàng biên dịch thêm nền tảng khác sau này.

## Resolved Decisions (Pre-Implementation)

1. **Core-first & Ports-and-Adapters (L0–L6):** Mọi tích hợp I/O, OS và hệ sinh thái (`MailStore`, `MailBackend`, `SecretStore`, `KeyProvider`, `CertChainVerifier`, `SpellChecker`, `CloudAttachmentUploader`, `CalendarBridge`, `SuiteAppLauncher`, `AiProvider`, `SpeechEngine`, `PrintService`, `AttachmentTextExtractor`) đều đi qua trait trong `ports` (L0). Toàn bộ L0–L4 và L6 áp dụng `#![forbid(unsafe_code)]`, test được 100% không cần mạng thật hay UI thật.
2. **Nguyên tắc an toàn AI tối thượng (Human-in-the-Loop):** Mọi công cụ AI và MCP tool chỉ được đọc, tìm kiếm, tóm tắt, phân loại, hoặc tạo/cập nhật `Draft` có cờ `created_by_agent = true`; **cấm tuyệt đối** đường lệnh cho phép AI hoặc MCP tự gửi thư (`Send`) hay xóa vĩnh viễn (`Purge`) mà không có xác nhận tường minh từ người dùng trên giao diện.
3. **Microsoft Graph (OQ1):** Giai đoạn MVP kết nối Outlook/M365 qua `XOAUTH2 IMAP/SMTP` và bắt rõ lỗi `5.7.139` (`ErrorCode::SmtpAuthDisabledByTenant`); Microsoft Graph tách thành một change riêng cắm qua `ports::MailBackend`.
4. **Shared Mailbox Keywords (OQ2):** Dùng ASCII chữ thường không có tiền tố `$` (tránh xung đột không gian IANA): `vm-status-open`, `vm-status-pending`, `vm-status-done` (không có keyword nào = mới), `vm-assignee-<principalId>` (tối đa 1 người phụ trách), cấu hình hóa qua `StatusWorkflowConfig`.
5. **Licensing & Desktop Build (Windows, macOS):** 100% dependency đạt chính sách MIT/Apache-2.0/ISC (kiểm soát bằng `cargo-deny`), không phụ thuộc C OpenSSL (`openssl-sys`) và không dùng crate LGPL/GPL/AGPL/MPL.

## Impact

- **Kiến trúc Client:** Workspace Rust thuần phân lớp chặt theo Ports & Adapters (`L0`–`L5` headless core với adapter hệ điều hành `platform-win` và `platform-mac` + `L6` swappable frontend + `apps/vietmail-cli`, `apps/vietmail-mcp`, `apps/vietmail`, `xtask`), chạy `EngineFacade` trên `tokio` runtime riêng.
- **Phụ thuộc Server:** Stalwart Mail Server (phiên bản được pin ở Spike 0.1) hỗ trợ JMAP Core/Mail/Sieve/Sharing, IMAP4rev1 (CONDSTORE/QRESYNC/ACL/NAMESPACE/UIDPLUS/MOVE), SMTP (`FUTURERELEASE`), SPF/DKIM/DMARC/spam.
- **Lộ trình phát hành theo đợt:**
  - **MVP:** Core L0–L5 đầy đủ (Messaging, Multi-Account, Threading, Folders/Labels/Rules, Vietnamese Search, Compose Automation + Student Templates + Forgotten Attachment + `vs-proof-vi` port + Cloud Upload port, Spam/Phishing/External Sender/Encrypted Archive/Unsubscribe, `.ics` ↔ VietCalendar, Office Hand-off, Safe Print) + `vietmail-cli` + `vietmail-mcp` + Desktop UI Shell MVP trên Windows và macOS.
  - **Beta:** S/MIME (gồm CA Việt Nam / NEAC & USB Token) & OpenPGP + phòng thủ EFAIL, AI Plug-in BYOK/Local (Tóm tắt/Dịch/Viết lại), `Snooze`, `Automatic Replies` (Sieve `vacation`), Cảnh báo quy tắc chuyển tiếp ra ngoài, Shared Mailbox & Delegation (JMAP Sharing + IMAP ACL/NAMESPACE), chế độ offline đầy đủ (đọc, soạn, xếp hàng gửi khi mất mạng), và OS Speech (`Dictate` / `Read Aloud`).
  - **GA:** `Sweep`, `Quick Steps`, `Focused Inbox`, `Direct replies to`, `Request read receipt` (MDN), AI Smart Reply, Tìm kiếm toàn văn trong nội dung tệp đính kèm, và Nhận diện Hóa đơn điện tử XML Việt Nam (Thông tư 78 / Nghị định 123).
