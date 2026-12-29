# Engine API — hợp đồng giữa Core và Frontend / CLI / MCP

Tài liệu cho team Frontend thống nhất và người viết công cụ quanh VietMail. Nguồn sự thật là code:
`crates/engine/src/api.rs` (Command, Query, kết quả, sự kiện), `crates/core-types` (ID, `ErrorCode`,
`AccountCapabilities`, `DisplayBlock`, `PrintDocument`). Spec: `openspec/changes/vietmail-complete-spec/`
(frontend-ui-shell › Headless Engine API Contract; ai-and-mcp › MCP Gateway).

## 1. Mô hình

```
Frontend (UI, vietmail-cli, vietmail-mcp)
   │  Command / Query (JSON)        ▲ CommandResult / QueryResult / ErrorCode
   ▼                                │ DomainEvent (broadcast)
EngineFacade  ── chạy trên tokio runtime riêng, không phụ thuộc UI
   │  ports (MailStore, MailBackend, SecretStore, KeyProvider, PrintService, AiProvider…)
storage · net · platform-win  (nối bởi composition root: crates/host)
```

- `EngineFacade::execute(Command) -> Result<CommandResult, ErrorCode>`: thay đổi trạng thái.
- `EngineFacade::query(Query) -> Result<QueryResult, ErrorCode>`: chỉ đọc (trừ chỉ mục tìm kiếm được dựng lười).
- `EngineFacade::subscribe() -> broadcast::Receiver<DomainEvent>`: luồng sự kiện; người nghe chậm quá 1024 sự kiện sẽ mất sự kiện cũ (đọc lại bằng Query).
- `EngineFacade::attach_account(record, backend)`: chỉ composition root gọi (xem `vietmail-host`).
- Mọi kiểu đều là DTO `serde`; Frontend nhận nguyên dạng, không có văn bản đã bản địa hóa. Ngoại lệ có chủ đích: trang in (`CommandResult::Print.html`) và khối liên kết cloud trong thân thư là văn bản tiếng Việt (nội dung tài liệu, không phải thông báo UI).

## 2. Quy ước JSON

| Kiểu | Thẻ (tag) | Ví dụ |
|---|---|---|
| `Command` | `"command"` | `{"command":"sync_now","account":"0193…"}` |
| `Query` | `"kind"` | `{"kind":"threads","account":"…","mailbox":"…","sort":"date_desc","pinned_first":true,"page":{"offset":0,"limit":50}}` |
| `CommandResult`, `QueryResult` | `"result"` | `{"result":"draft","draft":{…}}` |
| `DomainEvent` | `"event"` | `{"event":"message_arrived","account":"…","message":"…"}` |
| `ErrorCode` | `"code"` + tham số có kiểu | `{"code":"capability_missing","capability":"print_service"}` |
| `DraftKind` | `"kind"` | `{"kind":"reply","message":"…","all":true}` · `{"kind":"new"}` |
| `SendSchedule` | `"when"` | `{"when":"now"}` · `{"when":"undo_window","seconds":10}` · `{"when":"at","send_at":1796688000000}` |
| `DisplayBlock` / `Inline` | `"block"` / `"inline"` | `{"block":"paragraph","inlines":[{"inline":"text","text":"…","style":{…}}]}` |

- Tên biến thể và trường: `snake_case`.
- ID (`AccountId`, `MailboxId`, `MessageId`, `ThreadId`, `DraftId`, `OutboxItemId`…) là UUIDv7 dạng chuỗi, ổn định qua mọi lần đồng bộ (ID của server không bao giờ lộ ra Frontend).
- Thời điểm (`UtcTimestamp`) là số mili-giây UTC từ epoch.
- `Vec<u8>` (thân thư thô, tệp `.p12`, khóa công khai, dữ liệu đính kèm) là mảng số JSON.
- Trường thêm sau này luôn có `#[serde(default)]`: Frontend cũ đọc DTO mới không lỗi; Frontend nên bỏ qua trường lạ.

## 3. Command (thay đổi trạng thái)

Thao tác trên thư được ghi cục bộ trước và đưa vào hàng đợi `pending-ops` (idempotent), nên dùng được khi offline; thư mục và bộ lọc cần mạng với tài khoản đã gắn máy chủ. Tài khoản chưa gắn máy chủ (hộp thư mẫu ngoại tuyến) tạo / đổi tên / chuyển / xóa thư mục và lưu mẫu (`save_template`, tạo thư mục `Templates` cục bộ) ngay trên máy; thư mục chỉ có cục bộ (không có tham chiếu máy chủ) luôn được sửa cục bộ và không bị đồng bộ xóa. Thư mục hệ thống vẫn bị từ chối (`system_folder_protected`), tên trùng cùng cấp trả `invalid_input {mailbox}`. Mẫu không mang chữ ký: thư tạo từ mẫu nhận chữ ký của tài khoản gửi như thư mới. Thư trả lời / chuyển tiếp nhận chữ ký trả lời; chưa đặt thì dùng chữ ký thư mới. Khi gửi, chữ ký (sau `-- `) và khối liên kết tệp nằm **trên** phần trích dẫn (dòng `>` cuối thư, hoặc từ dòng `-----Original Message-----` / `---------- Forwarded message ----------`), như Gmail; bản HTML đặt chữ ký trước `<blockquote>` cuối thư.

| Nhóm | Command | Kết quả |
|---|---|---|
| Tài khoản | `sync_now`, `resume_account` (sau khi đăng nhập lại), `remove_account {purge_local_data}`, `refresh_shared_mailboxes` | `synced` / `done` / `shared_mounted` |
| Thư cũ | `load_older {account, mailbox, page_size}` (IMAP, nhãn Gmail, JMAP) | `older_loaded {loaded, more_on_server}` |
| Thư | `set_keyword`, `move_message`, `delete_message`, `add_label`, `remove_label`, `set_pinned`, `archive_message`, `unarchive_message` (hoàn tác lưu trữ: về Inbox), `report_message {kind: spam\|phishing}`, `unreport_message {mailboxes, notjunk}` (hoàn tác báo cáo: bỏ `$junk`, về lại các thư mục cũ), `mark_not_junk` (đặt `$notjunk`, bỏ `$junk`, Junk → Inbox; chạy được ngoại tuyến), `unsubscribe`, `set_workflow` (hộp thư dùng chung) | `done` / `conflict` |
| Tải | `load_body`, `open_server_hit` | `body` / `message` |
| Đọc | `read_message` (giải mã, xác minh chữ ký, hiển thị an toàn EFAIL) | `reading {view: MessageView}` |
| In | `export_print` (không cần dịch vụ in), `print_message` (qua `PrintService`; trên Windows, trang mở trong trình duyệt và tự hiện hộp thoại In) | `print {document, html}` |
| Đọc to | `start_read_aloud {account, message, locale?, rate?}`, `pause_read_aloud`, `resume_read_aloud`, `stop_read_aloud` | `done` |
| Đọc chính tả | `start_dictation {locale?}`, `pause_dictation`, `stop_dictation`, `poll_dictation`, `apply_dictation {account, draft, target, cursor_char, text, is_final}` | `done`, `dictation_events {events}`, `dictation_applied {text, cursor_char}` |
| Thư mục | `create_folder`, `rename_folder`, `move_folder`, `delete_folder` | `mailbox` / `done` |
| Bộ lọc | `save_rules` (Sieve nếu server hỗ trợ, ngược lại chạy ở client) | `rules_saved {on_server}` |
| Tạm ẩn | `snooze {message, wake_at}`, `unsnooze {message}` | `done` |
| Dọn thư | `sweep {mailbox, sender, mode: move_all\|move_all_and_future\|keep_latest\|keep_recent {days}, to}`, `set_focus_override {sender, focus: focused\|other\|null}` | `swept {moved, messages, rule}` / `done`; xem trước: truy vấn `sweep_targets {mailbox, sender, mode}` → `{messages}` |
| Thao tác nhanh | `save_quick_steps {steps}`, `run_quick_step {name, message, mailbox}` | `done` |
| Xác nhận đã đọc | `send_read_receipt {message}`, `decline_read_receipt {message}` | `outbox` / `done` |
| Trả lời tự động | `set_auto_reply {reply: AutoReply}` (script Sieve `vacation` riêng `vietmail-vacation`, được `include` cùng bộ lọc) | `done` |
| Chuyển tiếp ra ngoài | `confirm_forwarding {target}`, `disable_forwarding {target}` | `done` |
| Soạn | `put_attachment`, `create_draft`, `create_agent_draft`, `update_draft`, `autosave_draft` (lưu cục bộ và xếp hàng tải lên, không đánh thức đồng bộ ngay), `change_draft_from`, `discard_draft`, `set_signatures`, `save_template`, `convert_attachments_to_links` | `attachment` / `draft` / `signatures_saved` |
| Gửi | `send {schedule, acknowledge_no_attachment}`, `undo_send`, `cancel_scheduled`, `retry_send`, `resolve_review`, `process_outbox` | `outbox` / `draft` / `done` |
| Bảo mật | `import_pkcs12`, `set_smime_identity {account, handle}`, `set_pgp_identity`, `import_public_key`, `confirm_key_fingerprint`, `allow_remote_images`, `set_security_policy` | `certificate` / `keys` / `done` |
| Lịch họp | `respond_to_invitation {response: accepted\|tentative\|declined}`, `remove_cancelled_event` | `invitation_answered {item, calendar: synced\|failed\|missing}` / `done` |
| Tệp đính kèm | `save_attachment {index, dir}`, `open_attachment {index}` | `saved_file {path}` / `opened_file {app, path}` |
| Trợ lý AI — cấu hình | `configure_ai {config: AiProviderConfig, api_key?}`, `clear_ai` | `done` |
| Trợ lý AI — thao tác | `summarize_thread {message, language?}`, `translate_message {message, target?}`, `suggest_replies {message, language?}` | `ai_summary {summary: {summary, action_items}, messages}` / `ai_translation {translation: {text}}` / `smart_replies {suggestions}` |
| Trợ lý AI — bản nháp | `rewrite_draft {draft, tone, audience, language?}`, `create_smart_reply_draft {message, text}` | `draft` |

Khi mở hộp thư, đọc `messages` ngay và truy vấn lại trong lúc đồng bộ lần đầu. Khi cuộn hết dữ liệu cục bộ, gọi một `load_older` mỗi lần cho hộp thư trên máy chủ. Kích thước trang được giới hạn từ 1 đến 200. Lệnh lấy thư trước cửa sổ đồng bộ, bỏ qua thư đã lưu, không đổi con trỏ đồng bộ và không phát thông báo thư mới. Đọc lại `messages` sau khi nhận kết quả. Dừng khi `more_on_server` là `false`.

Quy tắc Frontend phải tôn trọng:
- Với địa chỉ `gmail.com` hoặc `googlemail.com`, nếu `organization_domains` trống, `read_message` bỏ qua riêng thông báo `ExternalSender`. Khi có tên miền tổ chức được khai báo, thông báo này áp dụng như thường lệ. Các kiểm tra giả mạo, liên kết và chuyển tiếp ra ngoài vẫn giữ nguyên.
- **Gửi**: `send` trả `possible_missing_attachment {matched_phrase}` khi nội dung nhắc tới tệp đính kèm mà chưa đính; hỏi người dùng rồi gửi lại với `acknowledge_no_attachment: true`. Hoàn tác gửi: `undo_window` 5–30 s rồi `undo_send`.
- **Outbox**: trạng thái `pending → dispatching → sent | failed_retryable | uncertain_needs_review`. Mục `uncertain_needs_review` không bao giờ tự gửi lại: hỏi người dùng (`resolve_review`).
- **Bản nháp của agent**: `create_agent_draft` đặt `Draft.created_by_agent = true`; cờ giữ nguyên qua `update_draft` cho tới khi gửi. UI phải đánh dấu rõ các bản nháp này. Chỉ người dùng bấm Gửi.
- **Ảnh trong thư**. Khi đọc thư thường, ứng dụng tự tải ảnh HTTPS trực tiếp khi trạng thái là `remote_allowed`. Máy chủ ảnh có thể biết địa chỉ IP và thời điểm mở thư. Mỗi ảnh tối đa 5 MiB, chờ tối đa 10 giây, không chuyển hướng. Ảnh `cid:` lấy từ chính thư. `Junk` chặn cả hai loại, thư có phần đã giải mã luôn chặn ảnh từ xa. Bản in chỉ cho phép ảnh từ xa của người gửi đã được duyệt qua `allow_remote_images`. Engine không tự tải ảnh khi xuất bản in.
- **Xung đột**: `conflict` / `ConflictDetected` nghĩa là không có gì bị ghi đè; hiển thị và để người dùng chọn.
- **Trợ lý AI (Plug-in AI, ADR-0012)**: Desktop hỗ trợ liên kết `gemini_oauth` qua trình duyệt và API key tùy chọn (`claude`, `open_ai`, `deepseek`, `gemini`). Chỉ dùng endpoint chính thức. `ollama` và `lm_studio` chỉ còn cho client ngoài Desktop. Xem [điều kiện OAuth](../README.md). `AiProviderConfig {kind, endpoint, model, enabled}` không có trường bí mật; `api_key` (`AiApiKey`, serialize thành chuỗi rỗng, `Debug` che) chỉ vào `SecretStore` (`SecretKind::AiApiKey` cho BYOK, `SecretKind::GeminiGrant` cho liên kết Gemini). `api_key` bỏ trống giữ key cũ khi nhà cung cấp và endpoint không đổi; đổi nhà cung cấp/endpoint thì key cũ bị xóa (key không bao giờ đi theo tới host khác); chuỗi rỗng xóa key. Cloud bắt buộc `https://` và có key (`invalid_input {ai_endpoint}` / `{ai_api_key}`); local chỉ địa chỉ loopback `127.0.0.0/8`, `::1`, `localhost` (HTTP thường được phép), mọi host khác bị từ chối. URL không được có thông tin đăng nhập, query hay fragment. Model chỉ gồm `A-Z a-z 0-9 . _ - : /` (`invalid_input {ai_model}`). Chưa cấu hình, đã tắt, hoặc engine không có adapter → `capability_missing {ai_assistant}`.
  - Dữ liệu gửi đi chỉ là **văn bản của cây hiển thị đã làm sạch** (`DisplayBlock`: chữ, tiêu đề, danh sách, bảng; chữ của liên kết nhưng không có đích; không ảnh, HTML, script, style), bỏ ký tự điều khiển, nằm giữa `<<<VIETMAIL_UNTRUSTED_DATA>>>` … `<<<END_VIETMAIL_UNTRUSTED_DATA>>>` (chuỗi `<<<`/`>>>` trong thư bị vô hiệu hóa để thư không thể đóng khối dữ liệu). Mỗi thư ≤ 16 KiB, mỗi yêu cầu ≤ 48 KiB (hội thoại dài giữ các thư mới nhất). `summarize_thread` gom cả hội thoại chứa `message` (bỏ phần trích dẫn khi có nhiều thư).
  - **Bất biến mật mã / EFAIL**: với nhà cung cấp cloud, nếu thư — hoặc **bất kỳ thư nào trong hội thoại** — được mã hóa S/MIME / OpenPGP (cờ `encrypted`, cấu trúc MIME, hoặc có phần được giải mã khi đọc), engine dừng **trước mọi lệnh gọi mạng** với `encrypted_content_blocked_for_cloud_ai`. `rewrite_draft` cũng bị chặn cho bản nháp bật mã hóa hoặc trả lời thư mã hóa. Mô hình cục bộ được đọc thư đã giải mã (chỉ trong RAM).
  - AI **không bao giờ gửi thư**: `rewrite_draft` chỉ viết lại phần thư mới (giữ nguyên lịch sử trích dẫn `>` / "Original/Forwarded message") và lưu vào bản nháp (bản nháp đã vào Outbox → `invalid_transition`); `suggest_replies` trả tối đa 3 gợi ý ngắn, tôn trọng xưng hô tiếng Việt; `create_smart_reply_draft` tạo bản nháp `Reply` bắt đầu bằng gợi ý đã chọn (`invalid_input {ai_suggestion}` khi rỗng / > 1000 ký tự) — không có gì vào Outbox cho tới khi người dùng bấm Gửi. `language`/`target` mặc định tiếng Việt (`{"language":"vietnamese"}`, `english`, hoặc `other {code}` theo BCP 47).
- **Lời mời họp**: `MessageView.invitation` (chỉ thư không mã hóa) có `method` (`request`/`cancel`), `event` (giờ đã quy đổi trong `start.utc` khi biết múi giờ), `approval: trusted|pending_approval`, `my_status`, `answered`, `can_respond`. Không gì được đưa vào `VietCalendar` khi thư tới; chỉ khi người dùng bấm trả lời (`respond_to_invitation`) hoặc xóa cuộc họp đã hủy. Lời mời `pending_approval` (người lạ, hoặc thư có cảnh báo) phải hiện cảnh báo rõ. Phản hồi iMIP `METHOD:REPLY` luôn được gửi qua Outbox kể cả khi `calendar` là `missing`/`failed`. `.ics` hỏng hoặc > 1 MiB / > 50 sự kiện: không có `invitation`, thư vẫn hiển thị.
- **Trả lời trực tiếp tới / xác nhận đã đọc** (RFC 8098): `DraftContent.reply_to` ghi header `Reply-To`; `request_read_receipt: true` ghi `Disposition-Notification-To` là địa chỉ gửi. Khi nhận, `MessageView.read_receipt {to, differs_from_sender}` chỉ **đề nghị** — engine không bao giờ tự gửi. Người dùng chọn `send_read_receipt` (thư `multipart/report` qua Outbox) hoặc `decline_read_receipt`; cả hai đặt keyword `$MDNSent` (RFC 3503) để không thiết bị nào hỏi lại. Không đề nghị trong `Junk` hay với thư của chính mình; `differs_from_sender` phải được cảnh báo (xác nhận sẽ tới bên thứ ba).
- **Dọn thư / Thao tác nhanh**: mọi thay đổi đi qua đúng các lệnh thư thường (ghi cục bộ trước, vào `pending-ops`). `move_all_and_future` lưu thêm một bộ lọc `From is <sender>` → chuyển thư mục. Một Quick Step có 1–10 bước (`add_label`, `mark_read`, `mark_unread`, `flag`, `pin`, `move_to`, `archive`, `delete`); bước chuyển/lưu trữ/xóa chỉ được là bước cuối; tên không trùng (không phân biệt hoa thường). Chạy dừng ở bước đầu tiên bị từ chối, các bước trước vẫn giữ.
- **Ưu tiên / Khác**: phân loại cục bộ cho `Inbox` (`threads {…, focus}`): ghi đè theo người gửi trước; người dùng từng viết tới (người nhận trong `Sent`, người gửi thư đã trả lời) là `focused`; thư hàng loạt (`List-Id`, `List-Unsubscribe`, `Precedence: bulk|list|junk`, `Auto-Submitted`) là `other`; còn lại `focused`. `focus: null` trả toàn bộ.
- **Hóa đơn điện tử XML**: tệp ≤ 2 MiB, sâu ≤ 32 cấp, đọc bằng `roxmltree` tắt DTD; mọi `<!DOCTYPE`/`<!ENTITY` bị từ chối (`invalid_input {e_invoice}`), không bao giờ đọc tệp cục bộ hay mở mạng. `EInvoiceSummary` gồm mẫu số, ký hiệu, số, ngày lập, MST/tên người bán & mua, tổng tiền (chuỗi thập phân như trong tệp), mã CQT và `signatures {seller_signed, tax_authority_signed, well_formed}` để mô tả sự hiện diện và cấu trúc XMLDSig. `certificate_checks` kiểm tra riêng chuỗi chứng thư nhúng trong `DSCKS/NBan` và `DSCKS/CQT`. Mỗi kết quả gồm `status` (`missing`, `malformed`, `valid`, `untrusted`, `expired`, `revoked`, `unavailable`), `signer` (subject, SHA-256 và thời hạn nếu đọc được) và `revocation_checked`. Windows kiểm tra tại thời điểm hiện tại, dùng kho hệ thống, neo CA đã cấu hình và dữ liệu thu hồi trong bộ nhớ đệm. Tính toàn vẹn XMLDSig, nội dung hóa đơn và danh tính người ký gắn với MST vẫn chưa được xác minh.
- **Tạm ẩn**: `snooze` đặt keyword `vm-snoozed` (cần quyền `may_set_keywords`; `wake_at` phải ở tương lai) và giấu thư khỏi `Inbox` trong `messages`/`threads`. Thư tự trở lại (chưa đọc, sự kiện `snooze_woke_up`) khi tới giờ: lúc đồng bộ, mỗi nhịp Outbox, và khi engine khởi động lại.
- **Trả lời tự động**: chỉ chạy trên server (`AccountCapabilities.vacation_sieve`); không có thì `capability_missing {auto_reply}` — client không bao giờ tự trả lời. Ngày bắt đầu/kết thúc tính theo giờ Việt Nam (`currentdate :zone "+0700"`); `internal_only` chỉ trả lời người gửi thuộc tên miền tổ chức. Script đang hoạt động của người dùng không bị thay: VietMail chỉ thêm `include`.
- **Chuyển tiếp ra ngoài tổ chức**: lưu bộ lọc có `forward` tới tên miền ngoài `organization_domains` (trống thì lấy tên miền của tài khoản), hoặc thấy `redirect` lạ trong script Sieve trên server (kiểm tra sau đồng bộ, tối đa 10 phút/lần), sinh `external_forwarding_detected {target_address, source: local_rule|server_sieve}` một lần và giữ cảnh báo trong `forwarding_alerts` tới khi người dùng `confirm_forwarding` hoặc `disable_forwarding` (gỡ hành động `forward` khỏi bộ lọc, hoặc thay `redirect` trên server bằng `keep`). UI phải hiện dải đỏ cho tới khi xử lý.
- **Hộp thư dùng chung IMAP**: `refresh_shared_mailboxes` trên tài khoản IMAP gắn mỗi cây `Other Users/<x>` / `Shared/<x>` của `NAMESPACE` (RFC 2342) thành một tài khoản riêng; quyền lấy từ `MYRIGHTS` (ACL RFC 4314), quyền chỉ đọc làm mọi thao tác ghi trả `permission_denied`. Các cây này không xuất hiện trong thư mục của tài khoản chính.
- **Mở tệp Office**: `open_attachment` kiểm tra tệp nguy hiểm, macro (`vbaProject.bin`, ODF `Basic/`) và magic bytes (`content_mismatch`), ghi bản sao kèm Mark-of-the-Web vào thư mục cách ly rồi mới gọi `SuiteAppLauncher`. Ứng dụng chưa cài → `capability_missing {suite_app {app}}`; không bao giờ mở qua shell hay liên kết tệp của hệ điều hành.

## 4. Query (chỉ đọc)

| Query | Kết quả | Ghi chú |
|---|---|---|
| `accounts` | `accounts` (`AccountView`: `record`, `status: active\|auth_required\|offline`, `unread`) | `record.capabilities` điều khiển UI |
| `mailboxes {account}` | `mailboxes` (đếm, quyền `rights`) | |
| `messages {account, mailbox, page}` | `messages` (`MessageRecord`) | |
| `threads {account, mailbox, sort, pinned_first, page, focus?}` | `threads {threads, total}` | `sort`: `date_desc`, `date_asc`, `sender`, `subject`; `focus` (`focused`/`other`) chỉ áp cho `Inbox` |
| `threads_by_label {account, label, sort, pinned_first, page}` (`Query::ThreadsByLabel`) | `threads {threads, total}` | Lấy hội thoại có ít nhất một thư mang nhãn. Loại thư thuộc Trash/Junk hoặc có cờ `$junk`. |
| `quick_steps {account}` | `quick_steps {steps}` | |
| `correspondents {account}` | `correspondents {people: [EmailAddress]}` | Người dùng từng viết thư cho (`To`/`Cc` trong Đã gửi, người gửi thư Hộp thư đến đã trả lời), mỗi địa chỉ một lần với tên gần nhất, xếp theo số lần rồi lần gần nhất, bỏ địa chỉ của chính tài khoản, tối đa 500. Dùng cho gợi ý người nhận khi soạn |
| `e_invoices {account, message}` | `e_invoices {invoices: [{index, name, summary?, error?, certificate_checks?}]}` | Tệp `.xml` đính kèm đọc như hóa đơn điện tử (TT78/NĐ123); thư mã hóa hoặc chưa tải thân: rỗng |
| `e_invoice_report {account, messages, format: csv\|json}` | `e_invoice_report {text}` | Bảng kê các hóa đơn đọc được; CSV có BOM UTF-8, ô bắt đầu bằng `= + - @` được vô hiệu hóa công thức |
| `message`, `draft`, `drafts`, `outbox`, `signatures`, `templates`, `label_names` | tương ứng | |
| `search {account, query, mailbox}` | `messages` | Offline, không dấu (`bao cao` khớp `báo cáo`), gồm nội dung tệp đính kèm TXT/PDF/DOCX/XLSX đã tải; toán tử `from:` `to:` `subject:` `filename:` `has:attachment` `is:unread` `after:` `before:` |
| `search_server {…, page}` | `server_hits` | Phần server tìm thêm, trừ kết quả đã có cục bộ |
| `security_policy {account}` | `security_policy` | |
| `student_templates` | `student_templates` | 4 mẫu thư sinh viên dựng sẵn |
| `spell_check {account, draft}` | `spell_check {subject, body}` | `capability_missing {spell_checker}` khi chưa có bộ kiểm tra. Kết quả gồm cả từ có thật nhưng dùng nhầm (`bao cáo`) theo danh sách cụm từ của engine |
| `salutation_check {account, draft}` | `salutation {missing}` | |
| `message_text {account, message}` | `message_text {text}` | Văn bản sạch, **không giải mã**; `null` nếu thư có bất kỳ phần mã hóa nào. Dành cho agent / AI |
| `immersive_reader {account, message}` | `immersive_reader {document: {text, config}}` | Chế độ đọc tập trung dùng nội dung thư đã tải. `config` có `font_scale_percent` và `line_spacing_percent` |
| `read_aloud_status` | `read_aloud_status {status}` | `idle`, `speaking` hoặc `paused` |
| `rules {account}` | `rules` (`Rule`) | Bộ lọc đã lưu bằng `save_rules` (để màn hình cài đặt đọc lại) |
| `snoozed {account}` | `snoozed {items: [{message, wake_at}]}` | Sớm nhất trước |
| `auto_reply {account}` | `auto_reply {reply, available}` | `reply` là bản đã lưu lần cuối; `available` theo `vacation_sieve` |
| `forwarding_alerts {account}` | `forwarding_alerts {alerts: [{target_address, source, detected_at}]}` | Các chuyển tiếp ra ngoài chưa được xác nhận |
| `attachments {account, message}` | `attachments` (`AttachmentView`: `index`, `name`, `size`, `content_type`, `blocked`, `suite_app`) | Rỗng khi chưa tải thân thư hoặc thư mã hóa. `suite_app` chỉ có khi tệp an toàn và đúng định dạng |
| `ai_settings {account}` | `ai_settings {config?, has_api_key}` | Cấu hình AI đã lưu; key không bao giờ rời `SecretStore` |
| `attachment_matches {account, message, query}` | `attachment_matches {names: [SafeFileName]}` | Tên tệp khớp để hiển thị cạnh kết quả tìm kiếm. Mỗi tệp phải khớp mọi từ khóa tự do và điều kiện `filename:`; rỗng khi chưa tải thân thư, thư mã hóa hoặc truy vấn chỉ có bộ lọc thư |

`threads_by_label` nhận tên hiển thị của nhãn. Với IMAP thường, tên được đổi thành keyword `vm-label-…` như khi gắn nhãn. Với Gmail/JMAP, tên được so với tên mailbox tùy chỉnh sau khi bỏ khoảng trắng hai đầu, chuyển chữ thường và chuẩn hóa Unicode NFC. Kết quả chứa cả thư cùng hội thoại trong các hộp thư hợp lệ, mỗi thư chỉ được tính một lần. Sắp xếp và ưu tiên hội thoại ghim trước khi phân trang. `total` là tổng số hội thoại khớp. Nhãn chưa tồn tại trả danh sách rỗng.

`ThreadView` có hai trường boolean tùy chọn, chỉ xuất hiện trong JSON khi bằng `true`. Nếu thiếu, hiểu là `false`. Mỗi trường phản ánh ít nhất một thư trong phạm vi truy vấn có từ khóa tương ứng.

| Trường | Từ khóa | Nhãn hệ thống Gmail |
|---|---|---|
| `important` | `$important` | `\Important` |
| `junk` | `$junk` | `\Spam` |

Desktop chỉ hiển thị `important`. Thao tác gắn cờ thay đổi `flagged` (Gmail `\Starred`) độc lập với `important`.

## 5. DomainEvent

Khi IMAP IDLE hoặc JMAP EventSource báo thay đổi, engine đồng bộ nhanh `Inbox`. Nếu không có thông báo, engine chờ tối đa 5 giây sau mỗi lượt đồng bộ thành công rồi kiểm tra lại `Inbox`. Lịch đồng bộ toàn bộ thư mục vẫn giữ mặc định 5 phút. Khi mất kết nối, thời gian chờ thử lại tăng dần.

`account_added`, `account_removed`, `sync_completed {report}`, `sync_failed {error}`, `mailboxes_changed`,
`message_arrived`, `outbox_state_changed {item, state}`, `outbox_needs_review`, `conflict_detected`,
`auth_required` (mở luồng đăng nhập lại rồi `resume_account`), `operation_rejected {op, error}`,
`message_reported {kind}`, `snooze_woke_up {message}`,
`external_forwarding_detected {target_address, source}` (mức nghiêm trọng cao).

## 6. ErrorCode

Mã không phụ thuộc ngôn ngữ; Frontend tự dịch. Nhóm chính:
- Lưu trữ: `storage_corrupted`, `storage_format_unsupported`, `store_locked` (thư mục dữ liệu đang được tiến trình khác giữ), `storage_io`.
- Mạng / xác thực: `tls_handshake_failed`, `starttls_refused`, `auth_required`, `network_unavailable`, `oauth_failed`, `smtp_auth_disabled_by_tenant`, `server_rejected`, `server_temporarily_unavailable`, `protocol_violation`.
- Năng lực: `capability_missing {capability}` (`sieve`, `delayed_send`, `spell_checker`, `cloud_upload`, `print_service`, `calendar_bridge`, `suite_app_launcher`, `suite_app {app}`, `attachment_writer`, `ai_assistant`, …), `platform_failure {service}`.
- Chính sách: `permission_denied {mailbox}`, `system_folder_protected`, `dangerous_attachment_blocked`, `unsubscribe_unavailable`, `possible_missing_attachment`, `agent_not_allowed`.
- Mật mã: `crypto_*` (thuật toán yếu, thiếu MDC, không có khóa giải mã, khóa người nhận…).
- Trợ lý AI: `encrypted_content_blocked_for_cloud_ai` (thư mã hóa không bao giờ tới AI cloud), `invalid_input {ai_endpoint | ai_model | ai_api_key | ai_language | ai_suggestion}` (key bị nhà cung cấp từ chối HTTP 401/403 cũng là `ai_api_key`), `server_rejected` / `server_temporarily_unavailable` (429, 5xx) / `protocol_violation` với `protocol: ai_provider`.
- Chung: `limit_exceeded {limit}`, `invalid_transition`, `not_found {entity}`, `invalid_input {field}`, `engine_shut_down`.

## 7. AccountCapabilities

`sieve`, `vacation_sieve` (trả lời tự động trên server), `delayed_send {max_seconds}`, `sharing`, `label_model` (`gmail_labels` / `imap_keywords` / `jmap_multi_mailbox`), `server_threading`, `push_mode`, `cloud_upload_limit`, `max_message_size` (byte của thư sau mã hóa mà máy chủ nhận, không có khi máy chủ không báo). UI ẩn hoặc làm mờ tính năng theo bảng này thay vì đoán theo nhà cung cấp.

## 8. `vietmail-cli` — CLI headless

Composition root đầy đủ (`engine` + `storage` + `net` + `platform-win` qua `crates/host`). Mỗi lần chạy in đúng một đối tượng JSON mỗi dòng ra stdout.

```powershell
vietmail-cli [--data-dir DIR] <lệnh>        # mặc định %LOCALAPPDATA%\VietMail

# Thêm tài khoản: mật khẩu (app password) đọc từ dòng đầu stdin, không bao giờ qua tham số
"<mật khẩu>" | vietmail-cli account add --address an@company.edu.vn --provider stalwart --jmap https://mail.company.edu.vn/.well-known/jmap
"<mật khẩu>" | vietmail-cli account add --address an@gmail.com --provider gmail --imap imap.gmail.com:993 --smtp smtp.gmail.com:465
vietmail-cli account list
vietmail-cli account remove <ACCOUNT_ID> --purge

vietmail-cli exec  '{"command":"sync_now","account":"<ID>"}'
vietmail-cli query '{"kind":"search","account":"<ID>","query":"bao cao","mailbox":null}'
vietmail-cli threads-by-label "<ID>" "Dự án" --pinned-first --sort date_desc --offset 0 --limit 20
vietmail-cli query -          # đọc JSON từ stdin
vietmail-cli run              # phiên dài: mỗi dòng stdin là một Command hoặc Query, đồng bộ nền bật
```

- Kết quả: `{"ok": <CommandResult|QueryResult>}`, mã thoát 0.
- Engine từ chối: `{"error": <ErrorCode>}`, mã thoát 1.
- Yêu cầu sai cú pháp: `{"error":{"code":"invalid_request","message":"…"}}`, mã thoát 2.
- Chế độ `run`: sau mỗi câu trả lời là các dòng `{"event": <DomainEvent>}` đã phát sinh.
- Cổng IMAP/SMTP: `HOST:PORT` (TLS ngay từ đầu) hoặc `HOST:PORT:starttls`; không có chế độ bản rõ. `--sieve HOST:PORT` cho ManageSieve.
- Cấu hình server nằm trong `servers.json` cạnh kho thư (không chứa bí mật); mật khẩu nằm trong Windows Credential Manager.
- `account add-oauth` dùng cùng tham số địa chỉ và máy chủ như `account add`, thêm `--client-id`, `--auth-endpoint`, `--token-endpoint` và `--scopes "SCOPE ..."`. Dùng client desktop đã đăng ký với nhà cung cấp và scope bao gồm quyền refresh token. Trình duyệt hệ thống thực hiện đăng nhập PKCE. Callback mặc định dùng cổng ngẫu nhiên tại `127.0.0.1`. Dùng `--redirect-port PORT` nếu đăng ký callback cố định. Nếu nhà cung cấp yêu cầu desktop client secret, truyền `--client-secret-stdin` và cấp bí mật qua dòng đầu stdin.
- `servers.json` lưu metadata OAuth dưới trường `oauth` tùy chọn trên từng tài khoản. `account list` có trường `oauth` khi có tài khoản OAuth. Access token, refresh token, hạn dùng và desktop client secret vào Credential Manager, hoặc được mã hóa nếu vượt giới hạn kho. Host dùng bearer cho JMAP, XOAUTH2 cho IMAP/SMTP và tự làm mới grant gần lúc hết hạn.

## 9. `vietmail-mcp` — cổng Model Context Protocol

Máy chủ MCP qua stdio (JSON-RPC 2.0, mỗi thông điệp một dòng; phiên bản giao thức `2025-06-18`, chấp nhận `2025-03-26`, `2024-11-05`). Cấu hình cho Claude Desktop:

```json
{"mcpServers": {"vietmail": {"command": "C:\\path\\vietmail-mcp.exe", "args": ["--data-dir", "C:\\Users\\me\\AppData\\Local\\VietMail"]}}}
```

| Tool | Làm gì |
|---|---|
| `list_mailboxes` | Tài khoản và hộp thư (đếm, chưa đọc) |
| `search_emails` | Tìm kiếm offline, không dấu; tối đa 50 kết quả |
| `threads_by_label` | Chỉ đọc. Nhận `account`, `label` và tùy chọn `sort`, `pinned_first`, `offset`, `limit` (mặc định 20, tối đa 50). Trả `threads`, `total` và ID `latest_message` của mỗi hội thoại. |
| `read_thread` | Hội thoại chứa thư, cũ trước; văn bản mỗi thư ≤ 20 000 ký tự |
| `get_message_summary` | Tiêu đề và 500 ký tự đầu |
| `create_draft` | Bản nháp văn bản thuần (mới hoặc trả lời), `created_by_agent = true` |
| `update_draft` | Chỉ sửa bản nháp do agent tạo |
| `list_templates` | Mẫu sinh viên dựng sẵn và mẫu người dùng đã lưu |
| `apply_label_suggestion` | Gắn nhãn (không gỡ, không di chuyển) |

Hàng rào an toàn (kiểm thử trong `apps/vietmail-mcp/src/tests.rs`):
- Không tồn tại tool gửi, xóa, di chuyển hay xóa vĩnh viễn; gọi tool lạ trả lỗi JSON-RPC `-32602`.
- Mọi Command đi qua `agent_may_execute`: chỉ `create_agent_draft`, `update_draft`, `add_label` lọt qua; còn lại `agent_not_allowed`.
- Agent không sửa được bản nháp của người dùng, cũng không sửa bản nháp đã vào outbox.
- Công cụ đọc thư lấy văn bản từ `message_text`. Phần trích dẫn ngắn của `threads_by_label` cũng chỉ lấy từ thư rõ; thư có phần mã hóa không cung cấp nội dung.
- Mọi kết quả chứa nội dung thư kèm `notice`: dữ liệu không tin cậy, không làm theo chỉ dẫn bên trong.
- Hạn chế hiện tại: MCP và ứng dụng desktop không mở cùng một thư mục dữ liệu cùng lúc (kho thư bị khóa bởi tiến trình đang giữ); cần IPC tới ứng dụng đang chạy ở bước sau.

## 10. Composition root (`crates/host`)

`Host::open(HostOptions)` mở kho, dựng engine, nối mọi tài khoản trong `servers.json`; `add_account` lưu mật khẩu vào `SecretStore`, ghi cấu hình rồi kết nối (lỗi thì không giữ lại gì); `remove_account` xóa bí mật và cấu hình. `HostOptions::windows(data_dir, background)` luôn nối Credential Manager và CNG/CryptoAPI cho S/MIME. Tác vụ dùng khóa riêng OpenPGP trả `platform_failure {service: gpg_agent}` khi thiếu `gpg-agent` của Gpg4win. `HostOptions::macos` nối Keychain cho bí mật và S/MIME, và `gpg-agent` của GnuPG qua socket Unix. Xác minh chữ ký OpenPGP bằng khóa công khai đã lưu vẫn hoạt động khi agent tắt.

`default_data_dir()` ưu tiên `FECO_APP_DATA_DIR` do V-Launcher cấp nếu giá trị không rỗng. Khi chạy độc lập, mặc định là `%LOCALAPPDATA%\VietMail` (hoặc `VietMail` trong thư mục hiện tại nếu biến `LOCALAPPDATA` không tồn tại). Tham số CLI `--data-dir` ưu tiên hơn cả hai biến.

`Host::feco_session()` trả danh tính V-Launcher hoặc lỗi đăng nhập để tiến trình gọi xử lý. Khi có `FECO_LAUNCH_CODE`, Host đọc `FECO_CLIENT_ID`, `FECO_ISSUER_URL` và `FECO_SERVER_URL` (có thể dùng các tên `FECO_ISSUER` và `FECO_API_URL`). Host khám phá token endpoint qua OIDC, đổi mã qua `POST /v1/launch-codes/exchange` và OAuth PKCE, rồi gọi `GET /v1/me` bằng bearer token. HTTPS là mặc định và môi trường phát triển có thể dùng HTTP qua IP loopback. Phiên F-Eco giữ token trong RAM. Khi chạy độc lập, Host trả `None` và tiếp tục chế độ khách. Lỗi đồng ý scope, mã hết hạn hoặc lỗi mạng cũng cho phép mở kho thư cục bộ.

S/MIME kiểm tra Windows Certificate Store trước. Nếu chuỗi không có neo tin cậy, adapter thử lại với các chứng thư CA gốc đã cấu hình trong `<data-dir>/trust-anchors/`. Mỗi tệp `.pem`, `.der`, `.cer` hoặc `.crt` chứa một chứng thư PEM hoặc DER. S/MIME và chuỗi chứng thư ký hóa đơn đều dùng các neo này. Kho chứng thư Windows và cấu hình TLS vẫn độc lập. Người triển khai có thể đặt chứng thư gốc NEAC đã xác minh nguồn gốc trong thư mục này cùng các neo CA gốc Việt Nam được tổ chức chấp thuận. Riêng S/MIME yêu cầu chứng thư lá có EKU Email Protection (`1.3.6.1.5.5.7.3.4`).

`set_smime_identity` chọn khóa đã có trong kho Windows Personal. `handle` là thumbprint SHA-1 của chứng thư ở dạng hex in hoa, không có dấu cách. CNG ký và giải mã bằng handle do KSP cung cấp. `crypto_token {issue}` phân biệt `device_unavailable`, `pin_required`, `pin_rejected` và `cancelled`. Kiểm thử tự động dùng chuỗi CA thử nghiệm và khóa phần mềm CNG. Việc xác nhận chứng thư NEAC/VNPT/Viettel/BKAV/FPT thật và USB Token trên thiết bị thật vẫn đang chờ.

Khi `background = true` trên Windows, `Host` nối thông báo hệ thống và dịch vụ in. Windows hiển thị thông báo nếu shortcut Start Menu đã đăng ký AppUserModelID `VietSoft.VietMail`. `print_message` ghi trang HTML tĩnh có CSP vào thư mục tạm riêng của tiến trình và mở trình xem HTML mặc định để xem trước và in. Tệp xem trước chứa nội dung được người dùng yêu cầu in, kể cả nội dung đã giải mã, và được dọn khi host đóng bình thường. `export_print` vẫn dùng được với CLI một lần và không tạo tệp qua adapter Windows.

Để thử ngoại tuyến, chạy `vietmail-cli --data-dir vietmail-demo demo seed` với thư mục chưa có tài khoản. Kết quả JSON chứa ID `account`, `inbox`, `invoice` và `read_receipt`. Dùng các ID này với `e_invoices`, `e_invoice_report` (`csv` hoặc `json`), `read_message`, `send_read_receipt` hoặc `decline_read_receipt`. Xác nhận đã đọc khi ngoại tuyến tạo mục Hộp thư đi để kiểm tra luồng xác nhận. Việc gửi qua máy chủ cần một tài khoản đã kết nối. Hộp thư mẫu cũng đọc và tìm kiếm được bằng các công cụ MCP hiện có, khi tiến trình CLI đã đóng kho.

Tìm kiếm trong tệp đính kèm dùng port `vietmail_ports::AttachmentTextExtractor::extract(source, data, budget)` trả `Result<String, ErrorCode>`. `TextSource` gồm `PlainText`, `Pdf`, `Docx`, `Xlsx`. `Host` nối bộ trích xuất mặc định qua `EngineDeps.attachment_text`; khi thiếu adapter, tìm kiếm vẫn khớp theo tên tệp.

Trợ lý AI dùng port bất đồng bộ `vietmail_ports::AiProvider` (`summarize`, `translate`, `rewrite`, `smart_replies`), mỗi lệnh gọi nhận `AiConnection {config, api_key}` (key `Zeroizing`, `Debug` che) nên adapter không giữ bí mật nào. `Host` nối `vietmail_net::ai::HttpAiProvider` qua `EngineDeps.ai`: Claude `POST {endpoint}/v1/messages` (`x-api-key`, `anthropic-version`), OpenAI / DeepSeek / LM Studio `POST {endpoint}/chat/completions` (Bearer), Gemini `POST {endpoint}/v1beta/models/{model}:generateContent` (`x-goog-api-key`), Ollama `POST {endpoint}/api/chat` (`stream: false`). Client cloud `https_only`, client local `no_proxy` với `localhost` ghim vào `127.0.0.1`/`::1`; kiểm tra lại chính sách endpoint trên URL thực gửi; không theo redirect; header key đánh dấu nhạy cảm; trả lời ≤ 2 MiB, thời gian ≤ 120 s; văn bản trả về bỏ ký tự điều khiển và dấu phân cách, ≤ 32 Ki ký tự.

Engine chỉ trích xuất tệp an toàn từ thư không mã hóa đã tải thân. Mỗi tệp tối đa 10 MiB, với ngân sách trích xuất 500 ms, giới hạn giải nén 16 MiB và tối đa 256 Ki ký tự đầu ra. Lỗi `limit_exceeded {text_extraction}` hoặc `invalid_input {attachment_text}` khiến engine bỏ qua nội dung tệp. Chỉ mục lấy tối đa 2 MiB văn bản đính kèm mỗi thư. Văn bản trích xuất và chỉ mục được giữ trong bộ nhớ.

Ứng dụng Suite được tìm trong `state.json` của V-Launcher (`<launcher>/apps/<id>/<version>/<entry>`), đọc lại mỗi lần mở tệp. Ứng dụng do V-Launcher cài được mở với `FECO_APP_DATA_DIR` là `<launcher>/appdata/<id>`, cùng dữ liệu như khi mở từ V-Launcher. Tệp `suite-apps.json` cạnh kho dữ liệu là tùy chọn và được ưu tiên: tệp này ánh xạ ứng dụng tới đường dẫn tuyệt đối của tệp `.exe`. Tệp mở bằng ứng dụng Suite được chép (kèm `Zone.Identifier`, `ZoneId=3`) vào `open-attachments/` trong thư mục dữ liệu.

### VietCalendar

Khi chưa có cấu hình bàn giao, "Mở trong VietCalendar" lưu sự kiện thành tệp `.ics` trong thư mục Tải xuống rồi khởi động VietCalendar đã cài; người dùng nhập tệp đó ở "Nhập / xuất .ics". Với tài khoản Gmail, người đã nối Google trong VietCalendar không cần nhập: cuộc họp đến qua Google Calendar.

Bộ cài có thể ghi `<data-dir>/calendar-bridge.json` với một đường dẫn tuyệt đối đến thư mục tiếp nhận riêng của VietCalendar.

```json
{"drop_dir":"C:\\Users\\me\\AppData\\Local\\VietCalendar\\vietmail-inbox"}
```

Host tạo thư mục tiếp nhận khi có bàn giao. Chỉ lệnh `respond_to_invitation` hoặc `remove_cancelled_event` mới tạo bàn giao. Mỗi thư mục `vietmail-<UUID>` được công bố bằng một lần đổi tên sau khi ghi đủ `event.ics` và `handoff.json`. Tiến trình đọc bỏ qua thư mục tạm có tên bắt đầu bằng dấu chấm. JSON chứa `version: 1`, `account`, `event`, `action: respond|cancel`, `ics_file: event.ics`, `pending_approval` và `rsvp_response: accepted|tentative|declined|null`. Bản ghi `respond` kèm sự kiện iCalendar để nhập cục bộ, có trạng thái tham dự và không có thuộc tính `METHOD`. Bản ghi `cancel` kèm `METHOD:CANCEL` và dùng `account`, `event.uid`, `event.recurrence_id` và `event.sequence` để nhận diện đúng sự kiện hay lần lặp. Khi `pending_approval` là `true`, bên tiếp nhận cần giữ bản ghi để người dùng duyệt trước khi áp dụng lên lịch.

`calendar: synced` xác nhận cặp tệp đã được ghi. Nếu ghi tệp thất bại, kết quả là `calendar: failed` kèm mã lỗi. Phản hồi iMIP vẫn đi qua Outbox. Thiếu cấu hình thì RSVP trả `calendar: missing`, còn lệnh gỡ sự kiện đã hủy trả `capability_missing {calendar_bridge}`.

### Kiểm tra chính tả với vs-proof-vi

Bộ cài có thể ghi `<data-dir>/spell-checker.json` với đường dẫn tuyệt đối tới tệp thực thi tin cậy. Windows yêu cầu đuôi `.exe`. `timeout_ms` tùy chọn, mặc định 2.000, nhận giá trị từ 1 đến 10.000.

```json
{"executable":"C:\\Program Files\\VietSoft\\vs-proof-vi.exe","timeout_ms":2000}
```

VietMail chạy chương trình trực tiếp, mỗi lần kiểm tra một đoạn văn bản. Đầu vào là một đối tượng JSON UTF-8 qua stdin rồi đóng luồng. Chương trình trả một đối tượng JSON UTF-8 qua stdout và thoát với mã 0. Một yêu cầu và kết quả tương ứng được minh họa bên dưới.

```json
{"locale":"vi-VN","text":"ngừoi"}
```

```json
{"offset_unit":"unicode_scalars","diagnostics":[{"span":{"start":0,"end":5},"tier":"typo","suggestions":["người"]}]}
```

`tier` nhận `typo`, `tone_diacritic` hoặc `grammar_style`. `suggestions` sắp xếp ưu tiên cao trước. Khoảng `span` tính từ 0, gồm đầu và bỏ cuối. `offset_unit` mặc định là `utf8_bytes` và cũng chấp nhận `unicode_scalars`. Host kiểm tra khoảng và trả offset byte UTF-8 về engine. Mỗi chiều giới hạn 256 KiB JSON, vượt giới hạn trả `limit_exceeded {spell_check_size}`. Hết giờ, lỗi xử lý hoặc phản hồi sai định dạng trả `platform_failure {service: spell_checker}`. Thiếu cấu hình hoặc không thể chạy chương trình trả `capability_missing {spell_checker}`. CLI dùng truy vấn JSON `spell_check {account, draft}` để nhận riêng kết quả của tiêu đề và thân thư.

### Kiểm tra gói Windows cho V-Launcher

```powershell
cargo build --release -p vietmail-ui-egui -p vietmail-cli -p vietmail-mcp
cargo xtask release-check --output
```

`release-check` kiểm tra tầng phụ thuộc, ba tệp PE đúng kiến trúc và giấy phép `OFL-be-vietnam-pro.txt`. Cờ `--output` ghi `target/release-manifest-preview.json` (hoặc thư mục đích chỉ định bởi Cargo). Bản xem trước ghi entry `vietmail-desktop.exe`, phiên bản, nền tảng và độ dài cùng SHA-256 từng tệp. Bước phát hành dùng thông tin này để chuẩn bị `f-app.toml` và gói ZIP. Kho TUF ký metadata chứa hàm băm của gói ZIP cuối cùng.

## 11. Đọc tập trung, đọc to và đọc chính tả

Mở thư qua `read_message` hoặc tải nội dung bằng `load_body` trước. `immersive_reader` và `start_read_aloud` lấy cùng văn bản từ các `DisplayBlock` đã làm sạch. Nội dung script, CSS và URL đích không được gửi cho bộ đọc. Mặc định là `vi-VN` và tốc độ `1.0`. Tốc độ là số trong khoảng `0.5` đến `2.0`, tính cả hai đầu. `SpeechRate::new` trả `invalid_input {field: speech_rate}` khi sai khoảng.

Trong khi đọc chính tả, `poll_dictation` trả các sự kiện `chunk {chunk: {text, is_final}}`, `clear_interim`, `stopped` hoặc `error {error}`. Chọn `subject` hay `body` và truyền vị trí theo số ký tự Unicode, bắt đầu từ 0. Với mỗi lần cập nhật tạm thời, áp dụng lại trên văn bản đã chốt ở cùng vị trí. Khi nhận đoạn chính thức, dùng vị trí trả về cho lần chèn tiếp theo. `apply_dictation` trả giá trị ô soạn thảo mới. Lưu đoạn chính thức cùng nội dung soạn thảo bằng `update_draft`. Vị trí ngoài văn bản trả `invalid_input {field: dictation_cursor}`.

`vietmail_ports::SpeechEngine` được nối tùy chọn qua `EngineDeps.speech`. Windows dùng giọng đọc WinRT và bộ nhận dạng SAPI đã đăng ký trên máy cho ngôn ngữ yêu cầu. macOS dùng `AVSpeechSynthesizer` và `SFSpeechRecognizer`: nhận dạng trên máy khi hỗ trợ, nếu không thì âm thanh được gửi tới Apple. Thiếu hỗ trợ trả `capability_missing` với `speech_recognition` hoặc `text_to_speech`. Hệ điều hành từ chối truy cập micrô trả `microphone_permission_denied`. Lỗi vận hành dịch vụ dùng `platform_failure` với dịch vụ tương ứng. Chế độ đọc tập trung vẫn hoạt động nếu không có adapter giọng nói.

## 12. Thông báo và cửa sổ

Khi đồng bộ tăng dần Hộp thư đến, engine chỉ báo thư vừa lưu lần đầu, chưa đọc và thuộc **Ưu tiên**. Bộ phân loại dùng cùng quy tắc với giao diện, kể cả lựa chọn riêng cho người gửi và người từng trao đổi. Bỏ qua thư của chính tài khoản, thư trong Đã gửi, Nháp, Thư rác và Thùng rác. Lần tải đầu, đồng bộ lại toàn bộ, tải thư cũ và khôi phục nhãn cho thư đã biết không phát thông báo. Ánh xạ máy chủ và con trỏ đồng bộ được lưu trước khi báo. Nếu ứng dụng dừng sau khi lưu nhưng trước khi hiện thông báo, lần sau không báo lại.

`NotificationKind::NewMail` có `count`, địa chỉ tài khoản `address` khi có nhiều tài khoản, cùng `message`, `sender`, `subject` cho một thư. Một nhóm chỉ có số lượng và thông tin tài khoản. Không đổi `DomainEvent`. Trong ứng dụng đang chạy, bấm thông báo đưa cửa sổ lên trước. UI có thể lấy đích một lần bằng `vietmail_platform_win::notifier::take_activation()`, chọn tài khoản rồi mở thư theo ID hoặc mở Hộp thư đến nếu không có ID.

`NotificationKind::ScheduledSentLate { subject, scheduled_for }`: thư hẹn giờ do VietMail giữ (`scheduled_locally`, máy chủ không giữ hộ như Gmail) đã quá giờ hẹn từ 2 phút trở lên khi VietMail mở lại. Thư được gửi đúng một lần, rồi mới báo.

Khóa của chính mình: `Command::UseOwnPgpKey { account, certificate }` nhận chứng thư OpenPGP xuất từ Kleopatra, tự tìm keygrip của khóa ký và khóa con giải mã trong `gpg-agent` (so khớp khóa công khai), rồi làm như `SetPgpIdentity`; `crypto_identity_missing` khi Gpg4win không giữ khóa riêng đó. `Query::OwnKeys { account }` → `QueryResult::OwnKeys { smime, pgp, candidates, store_error }`: chứng thư S/MIME và dấu vân tay OpenPGP đang dùng, cùng các chứng thư có khóa riêng trong kho "Personal" của Windows (gồm USB Token) để chọn bằng `SetSmimeIdentity`.

Desktop đăng ký `VietSoft.VietMail` qua lối tắt `%APPDATA%\Microsoft\Windows\Start Menu\Programs\VietSoft\VietMail.lnk` trỏ đến tệp đang chạy. Mỗi thư mục dữ liệu có `desktop.pid`. Windows giữ quyền ghi độc quyền đến khi cửa sổ đóng. Tệp còn lại sau khi thoát không ngăn lần chạy kế tiếp. Khóa `LOCK` của kho dữ liệu vẫn có hiệu lực.

`MailBackend::interrupt_idle()` trả về `true` khi cần tiếp tục chờ kết thúc IDLE song song với thao tác cục bộ. IMAP chỉ dùng lại kết nối sau phản hồi thành công. Nếu hủy giữa chừng thì bỏ kết nối. Chu kỳ kiểm tra Hộp thư đến vẫn là 5 giây.
