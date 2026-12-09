# Email Messaging Specification

## Purpose

Đặc tả toàn bộ các thao tác email cốt lõi của VietMail bao gồm hiển thị nội dung HTML an toàn không dùng WebView, soạn/trả lời/chuyển tiếp (gồm Direct replies to và Read receipt ở GA), các hành động thư cơ bản (Delete, Archive, Move, Pin, Flag, Read/Unread), xuất bản in an toàn, lưu trữ offline có phiên bản (append-only log + blob SHA-256), đồng bộ hai chiều có xử lý xung đột và truyền tải mã hóa bắt buộc.

## ADDED Requirements

### Requirement: Safe HTML Rendering Without WebView
`[MVP]` Hệ thống SHALL chuyển đổi nội dung HTML của email thành cây display blocks tĩnh độc lập giao diện (giới hạn kích thước đầu vào tối đa 2 MiB và độ sâu lồng nhau tối đa 32 cấp) và MUST NOT thực thi JavaScript hay tự động tải tài nguyên mạng từ xa mặc định.

#### Scenario: Mở thư HTML chứa script và ảnh theo dõi từ xa
- **GIVEN** một email HTML chứa thẻ `<script>`, thẻ `<img src="https://tracker.example/pixel.png">` và CSS `background-image: url(https://tracker.example/bg.png)`
- **WHEN** người dùng mở thư
- **THEN** hệ thống SHALL bỏ qua toàn bộ mã thực thi và quy tắc CSS tải từ xa
- **AND** hệ thống SHALL chặn tải ảnh từ xa mặc định, chỉ trả về placeholder và tùy chọn cho phép tải ảnh thủ công
- **AND** hệ thống MUST NOT phát sinh bất kỳ kết nối mạng nào khi mở thư

#### Scenario: Mở thư chứa ảnh nhúng inline CID hợp lệ và ảnh vượt ngưỡng
- **GIVEN** một email HTML tham chiếu `<img src="cid:logo@example">` đi kèm phần MIME ảnh PNG/JPEG/GIF/WebP hợp lệ (kích thước giải mã tối đa 16 MiB và không quá 4096×4096 pixel)
- **WHEN** hệ thống chuyển đổi thư sang display blocks
- **THEN** hệ thống SHALL giải mã ảnh inline hợp lệ để hiển thị trực tiếp
- **AND** ảnh SVG, ảnh sai magic bytes hoặc ảnh vượt giới hạn kích thước MUST NOT được giải mã trực tiếp

### Requirement: Compose, Reply, Reply All, Forward, Direct Replies To, and Read Receipt
`[MVP/GA]` Hệ thống SHALL hỗ trợ soạn thư mới (plain text hoặc rich text/HTML), trả lời (Reply/Reply All) và chuyển tiếp (Forward inline hoặc đính kèm `message/rfc822`) tuân thủ chuẩn RFC 5322 và MIME `[MVP]`; đồng thời hỗ trợ tùy chọn đặt địa chỉ nhận phản hồi trực tiếp (`Reply-To` / Direct replies to) và yêu cầu xác nhận đã đọc theo RFC 8098 (`Disposition-Notification-To` / Request read receipt) `[GA]`.

#### Scenario: Trả lời một email đã nhận
- **GIVEN** người dùng chọn một email có `Message-ID: <msg-1@example>` và `References: <msg-0@example>`
- **WHEN** người dùng thực hiện Reply ở chế độ rich text và gửi thư
- **THEN** thư gửi đi SHALL đặt header `In-Reply-To: <msg-1@example>` và `References: <msg-0@example> <msg-1@example>`
- **AND** thư gửi đi ở chế độ rich text SHALL chứa `multipart/alternative` gồm cả bản plain text và bản HTML (còn khi chọn thuần văn bản thì chỉ gửi `text/plain`)
- **AND** thư gốc SHALL được cập nhật cờ đã trả lời (`\Answered` / `$answered`)

#### Scenario: Reply All tôn trọng Reply-To và loại trừ địa chỉ của chính tài khoản
- **GIVEN** người dùng có tài khoản `me@company.example` nhận một email có `From: sender@partner.example`, `Reply-To: support@partner.example`, `To: me@company.example, peer@company.example` và `Cc: cc@partner.example`
- **WHEN** người dùng thực hiện Reply All
- **THEN** danh sách `To` SHALL chứa `support@partner.example` và `peer@company.example` (không lặp lại `me@company.example`)
- **AND** danh sách `Cc` SHALL giữ `cc@partner.example`

#### Scenario: Chuyển tiếp email dạng inline hoặc đính kèm message/rfc822
- **GIVEN** người dùng chọn một email có tệp đính kèm và thực hiện Forward
- **WHEN** người dùng chọn chuyển tiếp inline hoặc chuyển tiếp dạng đính kèm `message/rfc822` và gửi đi
- **THEN** với Forward inline, thư SHALL giữ nguyên các tệp đính kèm gốc và phần trích dẫn nội dung gốc; với Forward as Attachment, thư SHALL đính kèm nguyên bản thư gốc với kiểu `message/rfc822`
- **AND** thư gốc SHALL được cập nhật cờ đã chuyển tiếp (`$Forwarded` / `$forwarded`)

#### Scenario: Soạn thư kèm Direct replies to và Request read receipt [GA]
- **GIVEN** người dùng soạn một thư mới, bật tùy chọn `Direct replies to` với địa chỉ `team@company.example` và bật `Request read receipt`
- **WHEN** hệ thống tạo bản tin RFC 5322 để gửi
- **THEN** thư gửi đi SHALL gắn header `Reply-To: team@company.example` và `Disposition-Notification-To` trỏ tới địa chỉ tài khoản gửi
- **AND** khi nhận một thư từ người khác có chứa `Disposition-Notification-To`, hệ thống MUST NOT tự động gửi hồi âm MDN mà SHALL yêu cầu người dùng xác nhận rõ ràng trước khi gửi (tránh rò rỉ thông tin theo dõi)

### Requirement: Core Message Actions (Delete, Archive, Move, Pin, Flag, Read/Unread)
`[MVP]` Hệ thống SHALL hỗ trợ đầy đủ các thao tác quản lý thư cơ bản gồm đánh dấu Đã đọc/Chưa đọc (`$seen`), Gắn cờ/Sao (`$flagged`), Ghim lên đầu danh sách (`vm-pinned`), Lưu trữ (`Archive`), Di chuyển (`Move`) và Xóa (`Delete` vào `Trash` hoặc xóa vĩnh viễn khi đã ở `Trash`/`Junk`), đồng bộ hai chiều qua hàng đợi thao tác chờ.

#### Scenario: Lưu trữ và ghim một email trong Hộp thư đến
- **GIVEN** một email đang ở trong `Inbox`
- **WHEN** người dùng ghim email (`Pin`) rồi sau đó chuyển sang thao tác lưu trữ (`Archive`) cho một email khác
- **THEN** email được ghim SHALL nhận keyword ASCII `vm-pinned` và được ưu tiên hiển thị ở đầu danh sách khi bật chế độ ghim lên đầu
- **AND** email được lưu trữ SHALL được chuyển từ `Inbox` sang thư mục `Archive` (hoặc gỡ nhãn `Inbox` giữ lại `All Mail` trên Gmail) mà không bị xóa vào `Trash`

### Requirement: Safe Static Print Rendering
`[MVP]` Hệ thống SHALL hỗ trợ xuất và in email (Print) từ cây display blocks đã làm sạch kèm tiêu đề thư (`Subject`, `From`, `To`, `Cc`, thời gian gửi, danh sách tên tệp đính kèm) mà MUST NOT thực thi script hay phát sinh tải tài nguyên từ xa trái với chính sách an toàn của thư đó.

#### Scenario: In một email thông thường và một email có cờ cô lập bảo mật
- **GIVEN** một email HTML chứa thẻ `<script>` và ảnh từ xa chưa được cho phép, và một email khác đang nằm trong `Junk` hoặc đã giải mã EFAIL
- **WHEN** người dùng kích hoạt lệnh In (`Print`)
- **THEN** tài liệu in sinh ra SHALL chứa đầy đủ phần tiêu đề, nội dung văn bản/bảng đã làm sạch và tên tệp đính kèm, không chứa bất kỳ mã thực thi nào
- **AND** tài liệu in MUST NOT tải ảnh từ xa khi chưa được cho phép (và tuyệt đối chặn ảnh từ xa đối với thư trong `Junk` hoặc thư đã giải mã)

### Requirement: Local Storage with Versioned Append-Only Log and SHA-256 Blobs
`[MVP]` Hệ thống SHALL lưu trữ hộp thư cục bộ bằng định danh nội bộ ổn định, file log append-only có phiên bản định dạng (`format_version`) kèm bản ghi commit có checksum, và thư mục blob đặt tên theo mã băm SHA-256 cho phần thân thư và tệp đính kèm (> 1 KiB); kho cục bộ là bộ đệm cho đọc nhanh, tìm kiếm và chống mất dữ liệu khi crash.

#### Scenario: Ứng dụng tắt đột ngột giữa lúc ghi log
- **GIVEN** một giao dịch ghi log chưa hoàn tất bản ghi commit hoặc có checksum hỏng do mất điện/crash
- **WHEN** người dùng khởi động lại ứng dụng
- **THEN** hệ thống SHALL bỏ qua các bản ghi chưa được đóng commit hợp lệ
- **AND** trạng thái hộp thư trước giao dịch lỗi MUST được khôi phục nguyên vẹn không bị hỏng dữ liệu

### Requirement: Two-Way Synchronization, Sync Window, and Conflict Resolution
`[MVP]` Khi có mạng, hệ thống SHALL đồng bộ hai chiều dựa trên hàng đợi `pending-ops` idempotent, hỗ trợ cửa sổ đồng bộ cấu hình được (mặc định 90 ngày gần nhất tải đầy đủ nội dung, thư cũ hơn tải theo yêu cầu), nhận thông báo đẩy (IMAP IDLE / JMAP EventSource), tự lưu bản sao `Sent` cho máy chủ IMAP thông thường khi cần, và xử lý nhất quán mọi xung đột đồng bộ.

#### Scenario: Đồng bộ lại an toàn khi IMAP đổi UIDVALIDITY hoặc JMAP trả cannotCalculateChanges
- **GIVEN** máy chủ IMAP thay đổi `UIDVALIDITY` của một thư mục hoặc máy chủ JMAP trả về lỗi `cannotCalculateChanges` cho `state` cục bộ
- **WHEN** phiên đồng bộ chạy
- **THEN** hệ thống SHALL xóa ánh xạ trạng thái đồng bộ cũ của phạm vi bị ảnh hưởng và đồng bộ lại an toàn theo cửa sổ đồng bộ hiện tại mà MUST NOT làm trùng lặp thư hay crash

#### Scenario: Khử trùng lặp thư Gmail nằm ở nhiều nhãn
- **GIVEN** tài khoản Gmail có cùng một thư nằm ở nhiều nhãn/thư mục IMAP
- **WHEN** phiên đồng bộ chạy và người dùng di chuyển thư đó sang thư mục khác
- **THEN** hệ thống SHALL khử trùng lặp bản ghi thư theo `X-GM-MSGID` thành một thư cục bộ duy nhất
- **AND** hệ thống SHALL thực hiện thao tác di chuyển bằng cách cập nhật nhãn nguồn/đích

#### Scenario: Phát hiện xung đột khi bản nháp bị sửa đồng thời trên hai thiết bị
- **GIVEN** cùng một bản nháp có thay đổi cục bộ chưa kịp đẩy lên server trên máy này trong khi một thiết bị khác đã lưu phiên bản mới hơn lên server
- **WHEN** phiên đồng bộ đẩy bản nháp lên server
- **THEN** hệ thống MUST NOT âm thầm ghi đè mất nội dung của bên nào
- **AND** hệ thống SHALL giữ lại bản trên server, lưu bản cục bộ thành một bản nháp xung đột riêng và phát sự kiện cảnh báo xung đột cho lớp giao diện

### Requirement: Full Offline Operation
`[Beta]` Khi mất mạng, hệ thống SHALL cho người dùng đọc thư đã tải, soạn thư và thao tác trên thư; mọi thay đổi và thư đã bấm gửi SHALL được xếp hàng bền vững trong `pending-ops` / `outbox` và tự đồng bộ/gửi đi khi có mạng lại, mà MUST NOT hồi sinh thư đã bị xóa trên server.

#### Scenario: Đọc thư, soạn và gửi khi mất kết nối mạng
- **GIVEN** hộp thư đã được đồng bộ trước đó và máy tính hiện đang offline
- **WHEN** người dùng mở thư đã tải, đánh dấu đã đọc, soạn bản nháp mới và bấm gửi
- **THEN** hệ thống SHALL đọc nội dung từ blob SHA-256 cục bộ, ghi thay đổi vào file log kèm commit và đẩy thao tác vào hàng đợi `pending-ops` / `outbox` bền vững
- **AND** toàn bộ thao tác và thư trong `outbox` SHALL được đồng bộ và gửi đi khi kết nối mạng phục hồi

#### Scenario: Phát lại thao tác offline trên thư đã bị xóa ở server
- **GIVEN** người dùng đánh dấu đã đọc một thư khi offline nhưng thư đó đã bị xóa vĩnh viễn trên server
- **WHEN** phiên đồng bộ kết nối lại và phát lại hàng đợi thao tác
- **THEN** hệ thống SHALL hủy gọn thao tác trên thư đã bị xóa trên server mà không hồi sinh thư đó và không crash

### Requirement: Encrypted Transport Only
`[MVP]` Mọi kết nối mạng tới Stalwart (JMAP, IMAP, SMTP) hoặc máy chủ ngoài SHALL sử dụng TLS hoặc STARTTLS và MUST NOT âm thầm hạ cấp xuống kết nối không mã hóa.

#### Scenario: Máy chủ không hỗ trợ hoặc lỗi bắt tay TLS
- **GIVEN** một tài khoản cấu hình kết nối tới máy chủ email có chứng chỉ TLS không hợp lệ hoặc từ chối STARTTLS
- **WHEN** hệ thống thực hiện kết nối đồng bộ hoặc gửi thư
- **THEN** hệ thống SHALL hủy kết nối và trả về mã lỗi TLS có cấu trúc rõ ràng
- **AND** hệ thống MUST NOT gửi mật khẩu, token hoặc nội dung thư dưới dạng bản rõ
