# Proposal: VietMail Complete End-to-End Specification (MVP → Beta → GA)

## Why

Bản đặc tả trước đó (`email-module-core`) mới bao phủ lõi kỹ thuật Email Core (9 năng lực kỹ thuật, tập trung vào giao thức, lưu trữ offline, đồng bộ, lọc, tìm kiếm, bảo mật và mã hóa), nhưng **chưa đối chiếu đầy đủ** với bảng yêu cầu sản phẩm chính thức **VS-FEAT-01** (`01-doi-chieu-menu-microsoft-google.xlsx`, Sheet `VietMail`, `Ý xuyên suốt` và điểm tích hợp `VietCalendar`).

Qua rà soát thực tế giữa `VS-FEAT-01` và `email-module-core`:
- **~40–45% yêu cầu MVP trong Excel** chưa được đặc tả (như: Ghim thư `Pin`, Báo cáo spam/lừa đảo 1 nút, In thư `Print`, Nhắc quên đính kèm, Chính tả tiếng Việt `vs-proof-vi`, Bộ mẫu thư sinh viên tích hợp sẵn, Chuyển tệp lớn sang link cloud, Cảnh báo người gửi bên ngoài, Nút `Unsubscribe` một chạm, Cảnh báo tệp nén có mật khẩu, Lời mời họp `.ics`/RSVP đồng bộ `VietCalendar`, Mở tệp Office bằng `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, Cổng `MCP`, và lớp giao diện hiển thị MVP).
- **Nhiều yêu cầu Beta và GA quan trọng** cũng chưa có đặc tả hợp đồng (như: `Snooze`, `Automatic Replies` Sieve vacation, Cảnh báo quy tắc chuyển tiếp ra ngoài, Plug-in AI BYOK/Local cho Tóm tắt/Dịch/Viết lại/Smart Reply, Nhập giọng nói `Dictate` & Đọc to `Read Aloud`, S/MIME hỗ trợ CA Việt Nam, `Sweep`, `Quick Steps`, `Focused Inbox`, `Read Receipt` & `Direct replies to`, Tìm trong nội dung tệp đính kèm, và Nhận diện hóa đơn điện tử XML chuẩn Thông tư 78 / Nghị định 123).

Thay đổi `vietmail-complete-spec` xây dựng lại **một bộ OpenSpec đầy đủ, nhất quán từ đầu đến cuối** cho toàn bộ sản phẩm **VietMail** qua 3 đợt phát hành (**MVP → Beta → GA**), bảo toàn toàn bộ nền tảng kiến trúc Core-first, local-first, pure Rust, Ports & Adapters, UI-agnostic và kỷ luật an toàn hostile-input đã triển khai ở Phase 1–4.

## What Changes

Thiết lập bộ đặc tả hoàn chỉnh gồm **13 nhóm năng lực (Capabilities)** bao phủ 100% yêu cầu sản phẩm VietMail (MVP, Beta, GA) từ tầng L0 (Core Types & Ports) đến L6 (Desktop UI / CLI / MCP):

1. **`email-messaging`**: Đọc HTML an toàn (DisplayBlock, không WebView), soạn/trả lời/trả lời tất cả/chuyển tiếp (gồm `Direct replies to` và `Request read receipt` ở GA), thao tác thư cốt lõi (`Delete`, `Archive`, `Move`, `Pin`, `Flag`, `Read/Unread`), in thư an toàn (`Print`), lưu trữ offline append-only + SHA-256 blobs, đồng bộ hai chiều có xử lý xung đột, truyền tải TLS bắt buộc.
2. **`multi-account`**: Đa tài khoản cách ly (Stalwart JMAP, Gmail OAuth2+PKCE, Outlook/M365 OAuth2+PKCE, mail trường/IMAP+SMTP + DNS SRV RFC 6186), dò `AccountCapabilities`, lưu secret qua OS Credential Store, và cấu hình trả lời tự động khi vắng mặt (`Automatic Replies` qua Sieve `vacation` ở Beta).
3. **`email-threading`**: Gom hội thoại ưu tiên `JMAP threadId`/`X-GM-THRID`, fallback Union-Find tuyến tính có chặn DoS header, truy vấn danh sách hội thoại kèm chế độ sắp xếp, và phân loại `Focused / Other` (Ưu tiên/Khác ở GA).
4. **`folders-labels-rules`**: Cây thư mục hai chiều, nhãn chuẩn giao thức (`JmapMultiMailbox`, `GmailLabels`, `ImapKeywords` ASCII) + ghim thư (`vm-pinned`), Rule AST biên dịch Sieve (`include` RFC 6609, `:mailboxid` RFC 9042) & client fallback idempotent, cảnh báo quy tắc chuyển tiếp ra ngoài (Beta), `Snooze` tạm ẩn tới giờ hẹn (Beta), `Sweep` dọn thư theo người gửi & `Quick Steps` chuỗi thao tác 1 nút (GA).
5. **`email-search`**: Inverted word index tiếng Việt không dấu (`đ/Đ → d`) bao gồm nội dung trích xuất từ HTML, truy vấn có cấu trúc mở rộng (`from:`, `to:`, `cc:`, `subject:`, `has:attachment`, `is:unread`, `is:pinned`, `is:flagged`, `after:`, `before:`, `filename:`), mở rộng tìm server khử trùng lặp, và tìm trong nội dung tệp đính kèm PDF/DOCX/XLSX/TXT (GA).
6. **`compose-automation`**: Chữ ký đồng bộ qua `JMAP Identity`, mẫu thư + bộ mẫu dựng sẵn cho sinh viên (xin phép nghỉ, hỏi điểm, xin xác nhận, kiểm tra xưng hô), nhắc quên đính kèm (VN/EN), kiểm tra chính tả tiếng Việt 3 tầng (`vs-proof-vi`), chuyển tệp đính kèm lớn thành link cloud, máy trạng thái Outbox an toàn cho Hoàn tác gửi (5–30s) & Hẹn giờ gửi client fallback, và hẹn giờ gửi phía server Stalwart kèm hủy lịch gửi.
7. **`spam-phishing-defense`**: Lọc spam/auth server Stalwart & nút báo cáo Spam/Phishing 1 chạm, xác minh `Authentication-Results` chống giả mạo, cảnh báo người gửi bên ngoài (External Sender Banner), phát hiện giả mạo domain TR39/Punycode/tên hiển thị/lệch link, chặn tệp nguy hiểm + magic bytes + tệp nén có mật khẩu + làm sạch tên tệp hostile + Mark-of-the-Web (`Zone.Identifier`), và nút `Unsubscribe` một chạm an toàn (RFC 2369 / RFC 8058).
8. **`email-encryption`**: Trạng thái xác minh 4 mức thống nhất (`Verified`, `ValidUntrustedSigner`, `Tampered`, `Unverifiable`), S/MIME qua Windows CNG/CryptoAPI (hỗ trợ đầy đủ CA Việt Nam / Root CA chuẩn NEAC, VNPT, Viettel, BKAV), OpenPGP qua rPGP + `gpg-agent` Assuan TCP+nonce, phòng thủ EFAIL và vệ sinh bộ nhớ nhạy cảm (`zeroize`).
9. **`shared-mailbox`**: Hộp thư dùng chung & ủy quyền (Delegation) trên Stalwart (JMAP Sharing + IMAP ACL RFC 4314), gửi thay mặt nhóm qua `Identity` chung + lưu `Drafts`/`Sent` chung, workflow cộng tác bằng ASCII keyword (`vm-status-*`, `vm-assignee-*`) chống xung đột giả.
10. **`suite-integrations`**: Phân tích lời mời họp `.ics`/iMIP (RFC 6047) kèm RSVP (`Accept`/`Decline`/`Tentative`) và đồng bộ hai chiều sang `VietCalendar` (MVP), mở tệp Office đính kèm bằng bộ app `VietWord`/`VietCell`/`VietSlide`/`VietPDF` giữ nguyên bảo vệ MotW (MVP), và nhận diện + kiểm tra chữ ký số hóa đơn điện tử XML chuẩn Việt Nam Thông tư 78 / Nghị định 123 (GA).
11. **`ai-and-mcp`**: Cổng MCP (Model Context Protocol) cho agent bên ngoài với hàng rào an toàn tuyệt đối (**AI KHÔNG BAO GIỜ tự gửi thư**) ở MVP; kiến trúc Plug-in AI hỗ trợ BYOK (Claude/OpenAI/Gemini) và mô hình cục bộ (Ollama/LM Studio, không có đăng nhập OAuth Claude theo ADR-0012) phục vụ Tóm tắt chuỗi thư, Dịch, Viết lại theo giọng & người nhận (Beta) và Gợi ý trả lời nhanh Smart Reply (GA).
12. **`accessibility-speech`**: Nhập giọng nói tiếng Việt qua OS Speech-to-Text (`Dictate`) và Đọc to / Chế độ đọc tập trung (`Read Aloud` / `Immersive Reader`) qua OS TTS ở Beta.
13. **`frontend-ui-shell`**: Hợp đồng `EngineFacade` (Command/Query + `DomainEvent` + `ErrorCode` + `AccountCapabilities`), `vietmail-cli` headless kiểm thử toàn tuyến, và đặc tả lớp giao diện Desktop (Reading pane, Density, Sort, Conversation view, Rich Editor Toolbar gồm Link/Table/Pictures/Emoji, tương thích bộ gõ tiếng Việt IME).

## Capabilities

### New Capabilities
- `email-messaging`: Đọc HTML an toàn, soạn/trả lời/chuyển tiếp, thao tác thư cốt lõi (Delete/Archive/Move/Pin/Flag), in thư, lưu trữ offline, đồng bộ hai chiều & TLS.
- `multi-account`: Đa tài khoản cách ly, OAuth2+PKCE, DNS SRV, kho secret OS, và Automatic Replies (Sieve vacation).
- `email-threading`: Gom hội thoại server/Union-Find chống DoS, truy vấn sắp xếp hội thoại, và Focused Inbox.
- `folders-labels-rules`: Cây thư mục hai chiều, nhãn chuẩn giao thức, Rule AST (Sieve + client fallback), cảnh báo chuyển tiếp ra ngoài, Snooze, Sweep & Quick Steps.
- `email-search`: Inverted index tiếng Việt không dấu, truy vấn có cấu trúc, mở rộng tìm server, và tìm trong tệp đính kèm.
- `compose-automation`: Chữ ký, mẫu thư + bộ mẫu sinh viên, nhắc quên đính kèm, chính tả `vs-proof-vi`, tệp lớn → link cloud, Outbox state machine, Undo Send & Scheduled Send.
- `spam-phishing-defense`: Lọc spam + báo cáo 1 nút, `Authentication-Results`, cảnh báo người gửi ngoài/phishing/homograph, chặn đính kèm nguy hiểm + nén có mật khẩu + MotW, và Unsubscribe an toàn.
- `email-encryption`: S/MIME (gồm CA Việt Nam) & OpenPGP qua CNG/`gpg-agent`, 4 trạng thái xác minh, phòng thủ EFAIL.
- `shared-mailbox`: Gắn hộp thư nhóm & ủy quyền, gửi thay mặt nhóm, workflow cộng tác chống xung đột giả.
- `suite-integrations`: Tích hợp lịch `.ics` ↔ `VietCalendar`, mở tệp Office qua `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, và nhận diện hóa đơn điện tử XML.
- `ai-and-mcp`: Cổng MCP an toàn, Plug-in AI BYOK/Local, tóm tắt/dịch/viết lại/Smart Reply với nguyên tắc AI không tự gửi thư.
- `accessibility-speech`: Nhập giọng nói (`Dictate`) và đọc to (`Read Aloud` / `Immersive Reader`) sử dụng API gốc của hệ điều hành.
- `frontend-ui-shell`: Hợp đồng `EngineFacade`, `vietmail-cli` headless và đặc tả trình bày Desktop UI (Reading pane, Density, Sort, Rich Editor, IME tiếng Việt).

### Modified Capabilities
*(None — đây là bộ đặc tả chuẩn đầy đủ mới hợp nhất và thay thế phạm vi hẹp của `email-module-core` mà không phá vỡ lịch sử change cũ.)*

## Out of Scope (Explicitly Excluded)

Theo `VS-FEAT-01` và các ADR nền tảng:
- **Poll (Bình chọn trong email):** Không làm (đánh dấu `Không` trong VS-FEAT-01).
- **Họp trực tuyến / Video (Teams / Google Meet / Present online):** Không làm (chỉ hỗ trợ dán link họp bất kỳ).
- **Đăng nhập OAuth bằng tài khoản AI (vd: "Sign in with Claude"):** Không làm theo ADR-0012 (chỉ dùng BYOK API key, mô hình cục bộ hoặc điều khiển từ ngoài qua MCP).
- **Chạy mã Add-in / Extension bên thứ ba bên trong app ở MVP:** Không làm vì rủi ro bảo mật (thay bằng cổng MCP và gói tác vụ AI dạng văn bản thuần).
- **Giao thức cũ / độc quyền:** POP3, Exchange EWS, Zimbra SOAP, import `.pst` (tách riêng nếu có nhu cầu doanh nghiệp về sau).
- **Microsoft Graph API đầy đủ:** Giai đoạn MVP dùng Outlook/M365 qua `XOAUTH2 IMAP/SMTP` (bắt lỗi `5.7.139`); Microsoft Graph cắm sau qua trait `MailBackend`.

## Resolved Decisions

1. **Giữ nguyên Core-first & Ports-and-Adapters (L0–L6):** Mọi tính năng mới (`vs-proof-vi`, cloud upload, VietCalendar hand-off, suite app launcher, AI provider, OS speech, MCP server) đều đi qua trait biên giới trong `ports` (L0) để giữ L0–L4 hoàn toàn pure Rust, `#![forbid(unsafe_code)]`, test được 100% không cần mạng/UI thật.
2. **Nguyên tắc an toàn AI tối thượng (Human-in-the-Loop):** Mọi công cụ AI và MCP tool chỉ được tạo/cập nhật `Draft`, tóm tắt, phân loại hoặc đề xuất; **cấm tuyệt đối** đường lệnh cho phép AI hoặc MCP tự gọi gửi thư ra ngoài (`Send`) mà không có xác nhận tường minh từ người dùng trên giao diện.
3. **Kế thừa toàn bộ thành quả Phase 1–4:** Không viết lại code đã ổn định; mọi tính năng mới mở rộng theo đúng ranh giới crate (`core-types`, `ports`, `model`, `link`, `html-blocks`, `search-index`, `engine`, `platform-win`, `apps/*`).

## Impact

- **Phạm vi đặc tả:** Nâng từ 9 capabilities (35 requirements, 54 scenarios) lên **13 capabilities** bao phủ 100% yêu cầu MVP, Beta và GA của VietMail theo `VS-FEAT-01`.
- **Lộ trình triển khai:** Tách rõ kế hoạch hoàn thiện phần còn thiếu (`plans/vietmail-gap-completion-plan.md`) theo thứ tự ưu tiên: Hoàn tất Phase 4 Engine → Bổ sung các lỗ hổng MVP Core & Integration → Hoàn thiện CLI + Thin UI MVP → Phase Beta (Crypto S/MIME VN-CA/OpenPGP, AI Plug-in, Snooze, OOO, Speech) → Phase GA (Sweep, Quick Steps, Focused Inbox, Attachment Search, Read Receipt, e-Invoice XML).
