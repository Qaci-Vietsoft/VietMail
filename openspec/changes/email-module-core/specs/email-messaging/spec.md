# Email Messaging Specification

## Purpose

Đặc tả các thao tác email cốt lõi bao gồm đọc thư trong hộp thư đến, soạn thư mới, trả lời, chuyển tiếp, hiển thị nội dung HTML an toàn không dùng WebView, và lưu trữ dữ liệu offline bằng log kết hợp blob SHA-256.

## ADDED Requirements

### Requirement: Safe HTML Rendering Without WebView
Hệ thống SHALL chuyển đổi nội dung HTML của email thành cấu trúc display blocks tĩnh để render trên `egui`/`eframe` + `wgpu` và MUST NOT thực thi JavaScript hay tải tài nguyên mạng từ xa mặc định.

#### Scenario: Mở thư HTML chứa script và ảnh theo dõi từ xa
- **GIVEN** một email HTML chứa thẻ `<script>`, thẻ `<img src="https://tracker.example/pixel.png">` và CSS `background-image: url(https://tracker.example/bg.png)`
- **WHEN** người dùng mở thư trong khung đọc
- **THEN** hệ thống SHALL bỏ qua toàn bộ mã thực thi và quy tắc CSS tải từ xa
- **AND** hệ thống SHALL chặn tải ảnh từ xa mặc định, chỉ hiển thị placeholder và tùy chọn cho phép tải ảnh thủ công
- **AND** hệ thống MUST NOT phát sinh bất kỳ kết nối mạng nào khi mở thư

#### Scenario: Mở thư chứa ảnh nhúng inline CID hợp lệ
- **GIVEN** một email HTML tham chiếu `<img src="cid:logo@example">` đi kèm phần MIME ảnh PNG/JPEG/GIF/WebP hợp lệ
- **WHEN** người dùng mở thư trong khung đọc
- **THEN** hệ thống SHALL giải mã ảnh trong giới hạn kích thước an toàn và hiển thị trực tiếp trong bài đọc
- **AND** ảnh SVG hoặc định dạng không hợp lệ theo magic bytes MUST NOT được render trực tiếp

### Requirement: Compose, Reply, and Forward Semantics
Hệ thống SHALL hỗ trợ soạn thư mới, trả lời (Reply/Reply All) và chuyển tiếp (Forward) tuân thủ chuẩn RFC 5322 và MIME thông qua `mail-parser` và `mail-builder`.

#### Scenario: Trả lời một email đã nhận
- **GIVEN** người dùng chọn một email có `Message-ID: <msg-1@example>` và `References: <msg-0@example>`
- **WHEN** người dùng bấm Reply và gửi thư
- **THEN** thư gửi đi SHALL đặt header `In-Reply-To: <msg-1@example>` và `References: <msg-0@example> <msg-1@example>`
- **AND** thư gửi đi SHALL chứa `multipart/alternative` gồm cả bản plain text và bản HTML
- **AND** thư gốc SHALL được cập nhật cờ đã trả lời (`\Answered` / `$answered`)

#### Scenario: Chuyển tiếp một email kèm tệp đính kèm
- **GIVEN** người dùng chọn một email có tệp đính kèm và bấm Forward
- **WHEN** người dùng nhập người nhận mới và bấm gửi
- **THEN** thư chuyển tiếp SHALL giữ nguyên các tệp đính kèm gốc và phần trích dẫn nội dung gốc
- **AND** thư gốc SHALL được cập nhật cờ đã chuyển tiếp (`$Forwarded` / `$forwarded`)

### Requirement: Offline Storage with Append-Only Log and SHA-256 Blobs
Hệ thống SHALL lưu trữ hộp thư cục bộ dạng file log append-only kèm thư mục blob đặt tên theo mã băm SHA-256 cho phần thân thư và tệp đính kèm, bảo đảm hoạt động đọc/soạn khi mất mạng và an toàn khi gặp sự cố dừng đột ngột.

#### Scenario: Đọc thư và soạn nháp khi mất kết nối mạng
- **GIVEN** hộp thư đã được đồng bộ trước đó và máy tính hiện đang offline
- **WHEN** người dùng mở thư đã tải, đánh dấu đã đọc và soạn bản nháp mới
- **THEN** hệ thống SHALL đọc nội dung từ blob SHA-256 cục bộ và ghi thay đổi vào cuối file log kèm bản ghi commit
- **AND** các thay đổi SHALL được đồng bộ lên server khi kết nối mạng phục hồi

#### Scenario: Ứng dụng tắt đột ngột giữa lúc ghi log
- **GIVEN** một giao dịch ghi log chưa hoàn tất bản ghi commit do mất điện hoặc crash
- **WHEN** người dùng khởi động lại ứng dụng
- **THEN** hệ thống SHALL bỏ qua các bản ghi chưa được đóng commit
- **AND** trạng thái hộp thư trước giao dịch lỗi MUST được khôi phục nguyên vẹn không bị hỏng dữ liệu

### Requirement: Encrypted Transport via Rustls
Mọi kết nối mạng tới Stalwart (JMAP, IMAP, SMTP) hoặc máy chủ ngoài SHALL sử dụng TLS hoặc STARTTLS thông qua `rustls` và MUST NOT âm thầm hạ cấp xuống kết nối không mã hóa.

#### Scenario: Máy chủ không hỗ trợ hoặc lỗi bắt tay TLS
- **GIVEN** một tài khoản cấu hình kết nối tới máy chủ email có chứng chỉ TLS không hợp lệ hoặc từ chối STARTTLS
- **WHEN** hệ thống thực hiện kết nối đồng bộ hoặc gửi thư
- **THEN** hệ thống SHALL hủy kết nối và thông báo lỗi TLS rõ ràng cho người dùng
- **AND** hệ thống MUST NOT gửi mật khẩu, token hoặc nội dung thư dưới dạng bản rõ
