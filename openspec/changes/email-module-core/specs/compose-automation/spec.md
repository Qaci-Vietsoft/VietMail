# Compose Automation Specification

## Purpose

Đặc tả các tính năng hỗ trợ soạn và điều phối gửi thư bao gồm chữ ký email, mẫu thư tái sử dụng, hẹn giờ gửi và hoàn tác gửi an toàn không mất thư hay gửi trùng.

## ADDED Requirements

### Requirement: Email Signatures Synchronized via JMAP Identity
Hệ thống SHALL cho phép tạo và gán chữ ký email riêng cho từng tài khoản (phân biệt chữ ký cho thư mới và chữ ký cho trả lời/chuyển tiếp), lưu cục bộ dưới dạng rich text/HTML hoặc tệp tin và đồng bộ với server Stalwart thông qua trường `htmlSignature`/`textSignature` của `JMAP Identity`.

#### Scenario: Tự động chèn chữ ký theo tài khoản và loại thao tác
- **GIVEN** tài khoản `work@company.example` đã gán chữ ký A cho thư mới và chữ ký B cho trả lời/chuyển tiếp
- **WHEN** người dùng bấm Reply một email thuộc tài khoản đó
- **THEN** hệ thống SHALL tự động chèn chữ ký B vào khung soạn thảo
- **AND** nếu người dùng đổi địa chỉ gửi (From) sang tài khoản khác mà chưa sửa chữ ký, hệ thống SHALL tự động thay thế bằng chữ ký tương ứng của tài khoản mới

#### Scenario: Đồng bộ chữ ký lên Stalwart
- **GIVEN** người dùng chỉnh sửa chữ ký của tài khoản Stalwart
- **WHEN** người dùng lưu thay đổi
- **THEN** hệ thống SHALL cập nhật chữ ký trong kho cục bộ và đẩy lên server qua `Identity/set` (JMAP)

### Requirement: Reusable Email Templates
Hệ thống SHALL hỗ trợ lưu, chỉnh sửa và khởi tạo thư mới từ các mẫu thư (Templates) có tiêu đề, nội dung HTML và tệp đính kèm, đồng bộ giữa các thiết bị thông qua thư mục `Templates` trên JMAP/IMAP.

#### Scenario: Tạo thư mới từ một mẫu thư đã lưu
- **GIVEN** người dùng đã lưu mẫu thư `"Báo giá chuẩn"` trong thư mục `Templates`
- **WHEN** người dùng chọn tạo thư mới từ mẫu `"Báo giá chuẩn"`
- **THEN** hệ thống SHALL tạo một bản nháp mới sao chép tiêu đề, nội dung và đính kèm của mẫu đó mà MUST NOT làm thay đổi mẫu gốc

### Requirement: Unified Outbox Delayed Send and Undo Send
Hệ thống SHALL triển khai tính năng **Hoàn tác gửi (Undo Send)** (khoảng trễ cấu hình từ 5 đến 30 giây) và **Hẹn giờ gửi (Send Later)** trên cùng một cơ chế hàng đợi **Outbox kèm mốc `send_at`** ở client, bảo đảm ngữ nghĩa gửi tối đa một lần (*at-most-once*) và không mất thư khi ứng dụng thoát đột ngột.

#### Scenario: Hoàn tác gửi trong cửa sổ trễ ở client
- **GIVEN** người dùng bật cấu hình trì hoãn gửi 15 giây và bấm nút Gửi trên một thư mới
- **WHEN** người dùng bấm *"Hoàn tác gửi"* sau 5 giây (trước khi đến `send_at`)
- **THEN** hệ thống SHALL rút thư khỏi Outbox, chuyển lại thành Draft và mở lại khung soạn thảo
- **AND** thư đó MUST NOT được truyền đi tới bất kỳ máy chủ nào

#### Scenario: Ứng dụng tắt đột ngột trước khi hết thời gian chờ gửi
- **GIVEN** một thư đang chờ trong Outbox với mốc `send_at` chưa tới và ứng dụng bị đóng đột ngột
- **WHEN** người dùng mở lại ứng dụng
- **THEN** thư SHALL vẫn tồn tại an toàn trong Outbox và sẽ được gửi đi khi tới (hoặc vượt quá) `send_at`
- **AND** trước khi bắt đầu truyền mạng, hệ thống MUST ghi cờ đang gửi xuống đĩa để ngăn gửi trùng hoặc hoàn tác nửa chừng

### Requirement: Server-Side Scheduled Send on Stalwart
Đối với tài khoản Stalwart hỗ trợ `SMTP FUTURERELEASE` (RFC 4865) hoặc JMAP delayed submission, hệ thống SHALL ưu tiên gửi lệnh hẹn giờ lên máy chủ để thư được phát đúng thời điểm ngay cả khi máy tính người dùng đã tắt; với máy chủ ngoài không hỗ trợ, hệ thống SHALL fallback sang hàng đợi Outbox + `send_at` tại client và thông báo rõ trạng thái cho người dùng.

#### Scenario: Hẹn giờ gửi dài hạn trên tài khoản Stalwart
- **GIVEN** người dùng soạn thư từ tài khoản Stalwart và hẹn giờ gửi vào 08:00 ngày hôm sau
- **WHEN** người dùng xác nhận hẹn giờ gửi
- **THEN** hệ thống SHALL truyền yêu cầu hẹn giờ kèm mốc thời gian tới Stalwart thông qua `SMTP FUTURERELEASE` (RFC 4865) hoặc JMAP delayed submission
- **AND** Stalwart SHALL giữ và phát thư vào đúng 08:00 ngày hôm sau ngay cả khi ứng dụng client đang tắt
