# Tasks: VietMail Complete End-to-End Implementation (MVP → Beta → GA)

> Ghi chú trạng thái: Các mục đánh dấu `[x]` là phần nền Core L0–L5 đã triển khai, pass test và commit lên `main` (`66b67d9`, `2502ba7`, `527b18b`, `eb5a850`, `600ec98`). Từ 2026-12-09 change này là nguồn chuẩn duy nhất; `email-module-core` không còn được tick. Các mục `[ ]` là phần còn thiếu cần hoàn thiện (xem lộ trình thi công chi tiết tại `plans/vietmail-gap-completion-plan.md`).

## 0. Pre-Implementation & Live Verification Spikes

- [ ] 0.1 Pin phiên bản Stalwart Mail Server mục tiêu và kiểm chứng thực tế: JMAP Sharing (`session.accounts`, `EmailSubmission`, `Sent` chung), Group `Identity` Send-As, `maxDelayedSend` & `SMTP FUTURERELEASE`, hành vi strip/đặt lên đầu `Authentication-Results`, JMAP Sieve `include` (RFC 6609), `:mailboxid` (RFC 9042), và `vacation` (RFC 5230) + `date` (RFC 5260).
- [ ] 0.2 Spike Windows CNG & CryptoAPI (gồm CA Việt Nam): kiểm chứng `PFXImportCertStore`, `NCryptSignHash`/`NCryptDecrypt`, `CertGetCertificateChain` với EKU Email Protection (`1.3.6.1.5.5.7.3.4`) trên cả chứng thư quốc tế và chứng thư CA Việt Nam (NEAC/VNPT/Viettel/BKAV), kiểm thử tương thích CMS với Outlook/Thunderbird.
- [ ] 0.3 Spike Gpg4win Assuan trên Windows: kiểm chứng đọc `S.gpg-agent` (TCP loopback + 16-byte nonce) và bắt tay Assuan (`INQUIRE`, `SIGKEY`, `SETHASH`, `PKSIGN`, `PKDECRYPT`).
- [ ] 0.4 Spike tiếng Việt IME (Unikey/EVKey/Windows Telex) trên vỏ `egui`/`winit` + fallback `glow` cho VM/RDP, và kiểm chứng chất lượng gói giọng nói `vi-VN` của Windows Speech/TTS.
- [ ] 0.5 Spike hợp đồng tích hợp nội bộ VietSoft: chốt giao thức bàn giao `.ics`/RSVP với `VietCalendar`, khởi chạy tệp kèm MotW với `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, và giao diện gọi `vs-proof-vi`.

## 1. Core Foundation (L0–L3 & L5) — Đã hoàn thành nền tảng

- [x] 1.1 Khởi tạo Cargo workspace phân lớp chặt (`L0`–`L5`, `#![forbid(unsafe_code)]` L0–L4, `cargo-deny`, `cargo xtask layers`).
- [x] 1.2 Triển khai `core-types` và `ports` (IDs UUIDv7, `AccountCapabilities`, `ErrorCode`, `SignatureStatus`, `DisplayBlock`, `OutboxState`, `StatusWorkflowConfig`, toàn bộ trait biên giới Core).
- [x] 1.3 Triển khai `storage` (`FileMailStore`: append-only log có `format_version` + CRC32 commit, kho blob SHA-256, crash recovery, compaction, `pending-ops`, `outbox`).
- [x] 1.4 Triển khai `mime-codec` (RFC 5322, `multipart/alternative`, `text/plain`, Reply/Reply All, Forward inline & `message/rfc822`, đính kèm & inline `cid:`).
- [x] 1.5 Triển khai L0–L1 pure domain logic: `html-blocks`, `ThreadIndex` (Union-Find chống DoS), `RuleAst` (Sieve + client fallback), `search-index` tiếng Việt không dấu, `auth_results` + `phishing` (TR39/Punycode/href) + `link::attachment` (đuôi nguy hiểm/magic bytes/ZIP entries/hostile filename).
- [x] 1.6 Triển khai L2–L3 & L5: `proto-jmap`, `proto-imap-smtp` (IMAP/CONDSTORE/QRESYNC/ACL/MOVE/IDLE/Gmail/ManageSieve/SMTP FUTURERELEASE), `net` (rustls+ring+platform-verifier, DNS SRV, OAuth PKCE loopback), `platform-win` (Credential Manager + Token Vault, MotW `Zone.Identifier`, `BrowserLauncher`, `Notifier`).

## 2. Core Engine L4 (Phase 4) & Khắc phục giới hạn nền — [MVP Core]

- [x] 2.1 Hoàn thiện test, pass 4 gates (`cargo test`, `clippy -D warnings`, `xtask layers`, `cargo deny`) và commit/push Phase 4 `crates/engine` (`EngineFacade`, multi-account isolation, two-way sync, folders/labels/rules, compose/signatures/templates/outbox/undo/schedule, shared mailbox workflow & conflict control — commit `eb5a850`).
- [x] 2.2 Khắc phục các giới hạn kỹ thuật còn tồn sau Phase 4: trích xuất văn bản sạch từ HTML-only email vào `search-index` (trừ thư mã hóa), hỗ trợ `IMAP APPEND` bản sao vào `Sent` cho máy chủ IMAP thông thường, và nối truy vấn `ThreadIndex` (Conversation view + sort + `pinned_first`) vào `EngineFacade`.

## 3. Lỗ hổng MVP theo VS-FEAT-01 (Bổ sung bắt buộc đạt 100% MVP)

- [x] 3.1 Mở rộng thao tác thư & bảo mật MVP: thêm lệnh `ArchiveMessage`, `Pin` (`vm-pinned`), báo cáo 1 nút `ReportSpam`/`ReportPhishing` (`$junk` + di chuyển `Junk` + cô lập ảnh), cảnh báo người gửi bên ngoài (`PhishingWarning::ExternalSender`), phát hiện tệp nén có mật khẩu (ZIP/RAR/7z encrypted flag → `AttachmentBlockReason::PasswordProtectedArchive`), và nút `Unsubscribe` an toàn (RFC 2369 / RFC 8058 One-Click POST, chặn trong `Junk`/DMARC fail).
- [x] 3.2 Mở rộng hỗ trợ soạn thảo MVP: bộ phát hiện **Nhắc quên đính kèm** (VN/EN, bỏ qua phần quote), **Bộ mẫu thư sinh viên dựng sẵn** (xin phép nghỉ, hỏi điểm, xin xác nhận, nộp bài kèm kiểm tra xưng hô), cổng `ports::SpellChecker` kết nối **`vs-proof-vi`** 3 tầng, và cổng `ports::CloudAttachmentUploader` chuyển tệp đính kèm lớn (> 20 MiB) thành link cloud. *(Đã có cổng + test; adapter `vs-proof-vi` chờ spike 0.5, adapter lưu trữ cloud chờ API máy chủ — hiện trả `CapabilityMissing`.)*
- [x] 3.3 Triển khai xuất bản in an toàn (`PrintDocument` từ `DisplayBlock` tĩnh, không script/remote fetch trái phép + `ports::PrintService`). *(Đã có `PrintDocument`, trang in HTML tĩnh có CSP, lệnh `ExportPrint`/`PrintMessage`, cổng + test; adapter Windows Print spooler chưa làm — không có thì `PrintMessage` trả `CapabilityMissing`, `ExportPrint` vẫn dùng được.)*
- [x] 3.4 Triển khai tích hợp VietSoft Suite MVP: bộ phân tích `.ics`/iMIP (RFC 6047, ≤ 1 MiB) + RSVP (`Accept`/`Decline`/`Tentative`) + cổng `ports::CalendarBridge` sang `VietCalendar` (chờ duyệt lời mời từ người lạ), và cổng `ports::SuiteAppLauncher` mở tệp `.docx`/`.xlsx`/`.pptx`/`.pdf` an toàn kèm MotW qua `VietWord`/`VietCell`/`VietSlide`/`VietPDF`. *(Parser `model::ical` + RSVP iMIP qua Outbox, lời mời người lạ `PendingApproval`, `link::suite_app_to_open` chặn macro/sai magic bytes, launcher `crates/host` đọc `suite-apps.json` không qua shell. Còn mở: adapter `CalendarBridge` thật (hợp đồng thuộc spike 0.5), đường dẫn cài đặt thật của bộ Suite.)*
- [x] 3.5 Triển khai `apps/vietmail-cli` headless đầy đủ + `docs/engine-api.md` + cổng MCP `apps/vietmail-mcp` (chỉ đọc/tìm kiếm/tạo Draft có cờ `created_by_agent = true`, cấm tuyệt đối tool gửi/xóa vĩnh viễn). *(Composition root dùng chung `crates/host`; test E2E chạy trên engine + kho thật với tài khoản offline. Còn mở: chạy thật với Stalwart (chưa có server), đăng nhập OAuth trong CLI (chưa có client id), MCP song song với app desktop (cần IPC).)*
- [x] 3.6 Xây dựng lớp giao diện Desktop MVP (`ui-egui` mỏng hoặc tích hợp Frontend thống nhất qua `EngineFacade`): Reading Pane (Right/Bottom/Off), Density, Conversation View, Sort, Rich Compose Toolbar (Format/Link/Table/Pictures/Emoji/Spellcheck), dải cảnh báo bảo mật, IME tiếng Việt và fallback `glow`. *(`ui-egui` mỏng: thanh công cụ soạn thư sinh HTML đã escape (`rich`), dải cảnh báo bảo mật một mức, ký/mã hóa, hẹn giờ gửi, mẫu, liên kết đám mây, đổi tài khoản gửi; cài đặt bộ lọc/chữ ký/chính sách/chứng thư/khóa; thư mục, nhãn, trạng thái hộp thư dùng chung, tìm trên máy chủ, in. `wgpu` mặc định, `glow` trên RDP/không GPU. Còn mở: kiểm thử tay IME Unikey/EVKey/Windows Telex và chạy trên VM (spike 0.x), bố cục theo thiết kế chính thức.)*

## 4. Giai đoạn Beta (Cryptography, AI Plug-in, Snooze, OOO, Delegation, Speech)

- [x] 4.1 Triển khai `smime` (L2) + adapter Windows CNG/CryptoAPI (L5): CMS `SignedData`/`EnvelopedData` (AES-CBC)/`AuthEnvelopedData` (AES-GCM), `NCryptSignHash`/`NCryptDecrypt`, `CertGetCertificateChain` EKU Email Protection, `PFXImportCertStore`, từ chối MD5/SHA-1/RSA < 2048, 4 trạng thái `SignatureStatus` (commit `600ec98`; phần CA Việt Nam / NEAC / USB Token tách sang 4.6).
- [x] 4.2 Triển khai `openpgp` (L2) + adapter Gpg4win Assuan TCP+nonce (L5): ký/xác minh/mã hóa/giải mã PGP/MIME (`pgp` rPGP `default-features = false`), bắt buộc MDC, kho khóa công khai `Unverified`/`Verified`, hoàn thiện phòng thủ EFAIL (Reply thư mã hóa mặc định bật mã hóa, không ghi bản rõ xuống đĩa/index) và `zeroize` (commit `600ec98`; kiểm chứng Gpg4win thật thuộc spike 0.3).
- [x] 4.3 Triển khai `Snooze` (tạm ẩn thư tới `wake_at`, worker tự động đánh thức về `Inbox`), `Automatic Replies` (Sieve `vacation` RFC 5230 + `date` RFC 5260 qua `include`), **Cảnh báo quy tắc chuyển tiếp ra tên miền ngoài** (`ExternalForwardingDetected`), và gắn hộp thư dùng chung qua **IMAP ACL / NAMESPACE** (bổ sung cho JMAP Sharing). *(Snooze: keyword `vm-snoozed` + lịch cục bộ, đánh thức lúc đồng bộ / nhịp Outbox / khởi động. Trả lời tự động: script `vietmail-vacation` được `include`, chỉ chạy trên server (`vacation_sieve`), Gmail/không Sieve trả `capability_missing {auto_reply}`. Cảnh báo chuyển tiếp: bộ lọc cục bộ khi lưu, `redirect` trên server sau đồng bộ (tối đa 10 phút/lần), xác nhận hoặc tắt (`redirect` → `keep`). IMAP `NAMESPACE` + `MYRIGHTS`: mỗi cây dùng chung là một tài khoản riêng. Còn mở: kiểm thử với Stalwart/Dovecot thật.)*
- [ ] 4.4 Triển khai Plug-in AI (`ports::AiProvider` + adapter BYOK HTTPS & Localhost Ollama/LM Studio, không OAuth AI): Tóm tắt chuỗi thư, Dịch email, Viết lại theo giọng & người nhận (chỉ ghi vào Draft, chặn tuyệt đối gửi nội dung thư đã giải mã lên AI cloud).
- [ ] 4.5 Triển khai trợ năng giọng nói hệ điều hành (`ports::SpeechEngine` + adapter Windows Speech/TTS `vi-VN`): `Dictate` trong soạn thảo và `Read Aloud` / `Immersive Reader`.
- [ ] 4.6 Hoàn thiện S/MIME cho CA Việt Nam (sau spike 0.2): tùy chọn nạp neo Vietnam National Root CA (NEAC) vào cấu hình `CertChainVerifier`, ký/giải mã bằng khóa trên USB Token (CNG/CSP, không bao giờ xuất khóa riêng), kiểm thử với chứng thư thật của NEAC/VNPT/Viettel/BKAV/FPT.

## 5. Giai đoạn GA (Năng suất nâng cao & Nghiệp vụ Việt Nam)

- [ ] 5.1 Triển khai **Sweep** (4 chế độ dọn thư theo người gửi), **Quick Steps** (chuỗi thao tác một nút cấu hình được), và **Focused Inbox** (`Focused`/`Other` cục bộ kèm ghi đè người gửi).
- [ ] 5.2 Triển khai **Direct replies to** (tùy chỉnh `Reply-To` khi soạn), **Request read receipt** (MDN RFC 8098, hỏi xác nhận trước khi gửi hồi âm), và **AI Smart Reply** (tối đa 3 gợi ý mở ra Draft, không tự gửi).
- [ ] 5.3 Triển khai **Tìm kiếm toàn văn trong nội dung tệp đính kèm** (`ports::AttachmentTextExtractor` cho TXT/PDF/DOCX/XLSX ≤ 10 MiB, timeout 500 ms, loại trừ tệp nguy hiểm & thư mã hóa).
- [ ] 5.4 Triển khai bộ nhận diện **Hóa đơn điện tử XML Việt Nam** (`model::einvoice`, Thông tư 78 / Nghị định 123, parser XML tắt DTD/XXE ≤ 2 MiB, trích xuất thông tin hóa đơn & trạng thái `<DSCKS>`, xuất bảng kê CSV/JSON).

## 6. Verification & Release Quality Gates

- [ ] 6.1 Bảo phủ 100% các `Scenario (GIVEN/WHEN/THEN)` của cả 13 file `specs/*/spec.md` bằng unit/integration test và property test (`proptest`) cho mọi parser hostile (`html-blocks`, `mime-codec`, `ThreadIndex`, `auth_results`, `search-index`, `link::attachment`, `ical`, `einvoice`, `smime`, `openpgp`).
- [ ] 6.2 Chạy kiểm thử tích hợp end-to-end với in-process stand-in servers VÀ xác nhận trực tiếp trên Stalwart Mail Server thật đã pin ở Task 0.1.
- [ ] 6.3 Xác nhận xanh tuyệt đối 4 cổng chất lượng trên Windows trước mỗi mốc phát hành (MVP / Beta / GA): `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask layers`, `cargo deny check`.
