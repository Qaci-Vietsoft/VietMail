# Tasks: Email Module Core (Core-First)

## 0. Pre-Implementation Spikes (Tuần 1)

- [ ] 0.1 Pin phiên bản Stalwart Mail Server mục tiêu và kiểm chứng năng lực thực tế: JMAP Sharing (`session.accounts`, quyền `EmailSubmission`, lưu `Sent` chung), JMAP `Identity` nhóm, `maxDelayedSend` & `SMTP FUTURERELEASE`, hành vi strip/chèn `Authentication-Results`, JMAP Sieve `include` (RFC 6609) và `:mailboxid` (RFC 9042).
- [ ] 0.2 Spike Windows CNG & CryptoAPI: kiểm chứng `PFXImportCertStore`, `NCryptSignHash`/`NCryptDecrypt`, `CertGetCertificateChain` với EKU Email Protection (`1.3.6.1.5.5.7.3.4`), và tương thích CMS `SignedData`/`EnvelopedData` (AES-CBC & AES-GCM) với Outlook/Thunderbird.
- [ ] 0.3 Spike Gpg4win trên Windows: kiểm chứng đọc `S.gpg-agent` (TCP loopback + 16-byte nonce) và bắt tay Assuan (`INQUIRE`, `SIGKEY`, `SETHASH`, `PKSIGN`, `PKDECRYPT`).
- [ ] 0.4 *(Chỉ nếu chọn `egui` cho vỏ UI)* Spike gõ tiếng Việt IME (Unikey/EVKey/Windows Telex) trên `winit`/`egui` và fallback `glow` cho VM/RDP.

## 1. Workspace, Ports & Adapters, Storage & MIME Foundation

- [ ] 1.1 Khởi tạo Cargo workspace phân lớp chặt theo Ports & Adapters (`core-types`, `ports`, `link`, `confusables`, `model`, `html-blocks`, `search-index`, `mime-codec`, `smime`, `openpgp`, `proto-jmap`, `proto-imap-smtp`, `net`, `storage`, `engine`, `platform-win`, `ui-egui`, `vietmail-cli`, `xtask`) với `#![forbid(unsafe_code)]` cho L0–L4, cấu hình `cargo-deny` (cấm `openssl-sys`, cấm GPL/LGPL) và `cargo xtask layers` kiểm soát phụ thuộc một chiều.
- [ ] 1.2 Định nghĩa `core-types` (ID ổn định UUIDv7, `AccountCapabilities`, `ErrorCode` chuẩn hóa, `SignatureStatus`, `DisplayBlock`, `OutboxState`, `StatusWorkflowConfig`) và toàn bộ trait biên giới trong `ports` (`MailStore`, `MailBackend`, `SecretStore`, `CertChainVerifier`, `KeyProvider`, `BrowserLauncher`, `Notifier`, `Clock`, `AttachmentFileWriter`).
- [ ] 1.3 Triển khai `storage` cài đặt `ports::MailStore`: append-only log có magic header + `format_version` + commit record CRC32, kho blob content-addressed SHA-256 (> 1 KiB), tự phục hồi sau crash, hỗ trợ compact, bảng ánh xạ ID nội bộ ↔ server ID, cùng bảng bền vững cho `pending-ops` và `outbox` *(specs: email-messaging › Offline Storage)*.
- [ ] 1.4 Triển khai `mime-codec` (sans-IO) với `mail-parser` và `mail-builder`: đọc/ghi RFC 5322, `multipart/alternative` và `text/plain` thuần, Reply/Reply All (tôn trọng `Reply-To`, loại trừ địa chỉ tài khoản), Forward inline & Forward `message/rfc822`, đính kèm và inline `cid:` *(specs: email-messaging › Compose, Reply, Reply All, and Forward)*.

## 2. Pure Core Domain Logic (L0–L1, 100% không I/O)

- [ ] 2.1 Triển khai `html-blocks`: chuyển HTML → cây `DisplayBlock` tĩnh (giới hạn 2 MiB HTML, độ sâu ≤ 32, ảnh inline ≤ 16 MiB / 4096×4096 px), bỏ `<script>`/CSS external URL, chặn ảnh từ xa mặc định, chặn SVG/sai magic bytes, chế độ cô lập ảnh trong `Junk` và cô lập MIME part chống EFAIL *(specs: email-messaging › Safe HTML Rendering; spam-phishing-defense › Server-Side Spam; email-encryption › EFAIL)*.
- [ ] 2.2 Triển khai `ThreadIndex` (Union-Find tuyến tính `O(N α(N))`): ưu tiên `JMAP threadId` và Gmail `X-GM-THRID`, fallback theo cùng chủ đề đã chuẩn hóa + `Message-ID`/`In-Reply-To`/`References` (tối đa 32 `References`, mỗi ID ≤ 998 byte, chống vòng lặp tự tham chiếu) *(specs: email-threading › 3 requirements)*.
- [ ] 2.3 Triển khai `RuleAst` thống nhất trong `model`: trình biên dịch Sieve (RFC 5228, `:mailboxid` RFC 9042, script con tích hợp qua `include` RFC 6609) và bộ thực thi client-side rules idempotent có high-water mark + giới hạn 200 ms/thư *(specs: folders-labels-rules › Sieve & Client-Side Rules)*.
- [ ] 2.4 Triển khai `search-index`: tokenizer tiếng Việt (chữ thường, NFD bỏ dấu, `đ/Đ → d`), inverted word index theo trường (`subject`, `from`, `to`, `cc`, `body`, `attachment`, loại trừ bản rõ thư mã hóa), khớp tiền tố và parser truy vấn (`from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `after:`, `before:`) *(specs: email-search › Offline Index & Query Language)*.
- [ ] 2.5 Triển khai phân tích `Authentication-Results` (chỉ đọc header trên cùng khớp `authserv-id`), phát hiện giả mạo tên hiển thị/Unicode TR39/Punycode (so với Contacts + `Sent`), phát hiện lệch text/domain `href`, kiểm tra danh sách đuôi nguy hiểm thống nhất + double extension + magic bytes + cảnh báo `.zip` chứa file thực thi, và hàm làm sạch tên tệp hostile (`U+202E`, `../`, `CON`/`NUL`, `:`, dấu chấm/khoảng trắng cuối) *(specs: spam-phishing-defense › 4 requirements)*.

## 3. Sans-IO Protocols, Network Transport & Platform Adapters (L2, L3, L5)

- [ ] 3.1 Triển khai `proto-jmap` (sans-IO): JMAP Core/Mail/Submission (RFC 8620/8621), `Email/changes` & xử lý `cannotCalculateChanges`, patch `mailboxIds`/`keywords`, `Identity/set`, JMAP Sieve (RFC 9661), JMAP Sharing, JMAP delayed submission (`sendAt`/`undoStatus`) và EventSource/WebSocket push (RFC 8887) *(specs: multi-account, folders-labels-rules, compose-automation, shared-mailbox)*.
- [ ] 3.2 Triển khai `proto-imap-smtp` (sans-IO): IMAP4rev1 (`CONDSTORE`/`QRESYNC` RFC 7162, `MOVE` RFC 6851, `UIDPLUS`, `SPECIAL-USE` RFC 6154, `ACL` RFC 4314, `IDLE` RFC 2177, Gmail `X-GM-THRID`/`X-GM-MSGID`/`X-GM-LABELS`, `UIDVALIDITY` reset), ManageSieve (RFC 5804), và SMTP (`XOAUTH2`, `FUTURERELEASE` RFC 4865, nhận diện lỗi `5.7.139`) *(specs: email-messaging, multi-account, folders-labels-rules, compose-automation, shared-mailbox)*.
- [ ] 3.3 Triển khai `net`: transport bất đồng bộ trên `tokio` + `rustls` (`ring`) + `rustls-platform-verifier` (từ chối downgrade xuống bản rõ), HTTP client cho JMAP/OAuth, `hickory-resolver` cho DNS SRV (RFC 6186), và cài đặt `ports::MailBackend` cho JMAP và IMAP/SMTP + OAuth 2.0 PKCE loopback server *(specs: email-messaging › Encrypted Transport; multi-account › OAuth & DNS SRV)*.
- [ ] 3.4 Triển khai `platform-win`: Windows Credential Manager (`SecretStore` hỗ trợ refresh token gọn hoặc master key 32-byte + AES-256-GCM, xóa sạch secret khi gỡ tài khoản), mở trình duyệt OAuth (`BrowserLauncher`), ghi Mark-of-the-Web `Zone.Identifier` (`AttachmentFileWriter`), thông báo hệ thống (`Notifier`) *(specs: multi-account › Secret Store; spam-phishing-defense › Mark-of-the-Web)*.

## 4. Core Engine, Sync, Compose Automation & Shared Mailbox (L4)

- [ ] 4.1 Triển khai `EngineFacade` chạy trên `tokio` runtime riêng: Command/Query API (`serde` DTO, `ErrorCode` không phụ thuộc ngôn ngữ), `DomainEvent` bus, quản lý đa tài khoản cách ly, dò `AccountCapabilities`, xóa toàn bộ dữ liệu & credential khi gỡ tài khoản *(specs: multi-account › Account Isolation & Account Removal)*.
- [ ] 4.2 Triển khai bộ điều phối đồng bộ hai chiều & xử lý xung đột: hàng đợi `pending-ops` idempotent, cửa sổ đồng bộ cấu hình được (mặc định 90 ngày, tải thân thư cũ theo yêu cầu), đồng bộ thư mục (tạo/đổi tên/di chuyển/xóa, chặn xóa thư mục hệ thống), mô hình nhãn theo năng lực (`JmapMultiMailbox`, `GmailLabels`, `ImapKeywords` ASCII slug), khử trùng Gmail `X-GM-MSGID`, xung đột bản nháp hai thiết bị, push `IDLE`/`EventSource`, và mở rộng tìm kiếm server khử trùng lặp *(specs: email-messaging › Two-Way Sync; folders-labels-rules › Folders & Labels; email-search › Server Expansion)*.
- [ ] 4.3 Triển khai quản lý chữ ký (đồng bộ mặc định qua `JMAP Identity`, lưu cục bộ chữ ký Reply), quản lý `Templates`, máy trạng thái Outbox (`Pending` → `Dispatching` → `Sent` | `FailedRetryable` | `UncertainNeedsReview`), Hoàn tác gửi 5–30s, Hẹn giờ gửi server Stalwart + fallback client và **hủy lịch gửi** *(specs: compose-automation › 4 requirements)*.
- [ ] 4.4 Triển khai Shared Mailbox: gắn nhánh hộp thư chung & kiểm tra `SharedPermissions` (trả `PermissionDenied` khi chỉ đọc), tự động chọn `Identity` nhóm & lưu `Drafts`/`Sent` chung, cập nhật trạng thái bằng ASCII keyword (`vm-status-*`, `vm-assignee-<principalId>`, `StatusWorkflowConfig`) với patch nguyên tử và quy trình xử lý `ifInState` + `Email/changes` retry (tối đa 3 lần, không xung đột giả) / IMAP `UNCHANGEDSINCE` *(specs: shared-mailbox › 3 requirements)*.

## 5. Cryptography (S/MIME & OpenPGP) (L2 + L5)

- [ ] 5.1 Triển khai `smime` (L2) + adapter Windows CNG/CryptoAPI trong `platform-win` (L5): dựng & xác minh CMS `SignedData`, `EnvelopedData` (AES-CBC) & `AuthEnvelopedData` (AES-GCM), ủy quyền ký/giải mã qua `ports::KeyProvider` (`NCryptSignHash`/`NCryptDecrypt`), xác minh chuỗi chứng thư Email Protection EKU qua `ports::CertChainVerifier` (`CertGetCertificateChain` + cờ `revocation_checked`), nhập `.p12`/`.pfx` qua `PFXImportCertStore`, từ chối MD5/SHA-1/RSA < 2048 bit, ánh xạ về 4 trạng thái `SignatureStatus` thống nhất *(specs: email-encryption › Unified Status & S/MIME)*.
- [ ] 5.2 Triển khai `openpgp` (L2) + adapter Gpg4win Assuan trong `platform-win` (L5): ký, xác minh (4 trạng thái `SignatureStatus`), mã hóa, giải mã PGP/MIME với `pgp` (rPGP, `default-features = false`), từ chối gói thiếu MDC, kết nối `S.gpg-agent` (TCP+nonce Assuan `PKSIGN`/`PKDECRYPT`), kho khóa công khai người nhận với mô hình tin cậy `Unverified`/`Verified` *(specs: email-encryption › Unified Status & OpenPGP)*.
- [ ] 5.3 Hoàn thiện phòng thủ EFAIL (cấm tải ảnh từ xa trên thư có phần đã giải mã, render cô lập từng MIME part, mặc định bật mã hóa khi Reply thư mã hóa, không ghi bản rõ đã giải mã xuống blob đĩa/search index) và kiểm tra xóa sạch bộ nhớ bằng `zeroize` *(specs: email-encryption › EFAIL Defense & Memory Hygiene)*.

## 6. Headless CLI, Engine API Docs & Optional Thin UI Shell (L6 + Apps)

- [ ] 6.1 Xây dựng `vietmail-cli` headless nối đầy đủ `engine` + `storage` + `net` + `platform-win` để kiểm thử toàn bộ luồng end-to-end không cần UI, kèm tài liệu hợp đồng `docs/engine-api.md` cho team Frontend thống nhất.
- [ ] 6.2 *(Tùy chọn / sau khi Core L0–L5 xanh test)* Xây dựng vỏ `ui-egui` siêu mỏng (chỉ gọi `EngineFacade` và render `DomainEvent`, có fallback `glow`) phục vụ demo nội bộ trước khi gắn Frontend thống nhất của team.

## 7. Verification & Quality Gates

- [ ] 7.1 Viết unit test bao phủ 100% các `Scenario (GIVEN/WHEN/THEN)` trong cả 9 file `specs/*/spec.md` và property test (`proptest`) cho `html-blocks`, `mime-codec`, `ThreadIndex`, `Authentication-Results`, `search-index`, filename sanitizer, `smime`, `openpgp`.
- [ ] 7.2 Viết integration test với in-process stand-in servers (JMAP, IMAP/SMTP + CONDSTORE/UIDVALIDITY/FUTURERELEASE, OAuth PKCE) và chạy bộ kiểm thử xác nhận trực tiếp trên Stalwart Mail Server đã pin ở Task 0.1.
- [ ] 7.3 Chạy đầy đủ cổng chất lượng trên Windows: `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask layers`, `cargo deny check` (xác nhận không có `openssl-sys`, không có crate GPL/LGPL, không có advisory chưa xử lý).
