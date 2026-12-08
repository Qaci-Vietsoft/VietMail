# Compose Automation Specification

## Purpose

Đặc tả các tính năng hỗ trợ soạn và điều phối gửi thư bao gồm chữ ký email, mẫu thư tái sử dụng, máy trạng thái Outbox an toàn cho hoàn tác gửi và hẹn giờ gửi (server/client), bảo đảm không mất thư và không âm thầm gửi trùng.

## ADDED Requirements

### Requirement: Email Signatures Synchronized via JMAP Identity
Hệ thống SHALL cho phép tạo và gán chữ ký email riêng cho từng tài khoản (phân biệt chữ ký cho thư mới và chữ ký cho trả lời/chuyển tiếp), đồng bộ cặp chữ ký mặc định lên Stalwart qua trường `htmlSignature`/`textSignature` của `JMAP Identity` và lưu cấu hình chữ ký riêng cho trả lời/chuyển tiếp cục bộ (do `JMAP Identity` chỉ có một cặp chữ ký chuẩn).

#### Scenario: Tự động chèn chữ ký theo tài khoản và loại thao tác
- **GIVEN** tài khoản `work@company.example` đã gán chữ ký A cho thư mới và chữ ký B cho trả lời/chuyển tiếp
- **WHEN** người dùng tạo bản nháp Reply một email thuộc tài khoản đó
- **THEN** hệ thống SHALL tự động chèn chữ ký B vào bản nháp
- **AND** nếu người dùng đổi địa chỉ gửi (`From`) sang tài khoản khác khi chưa chỉnh sửa phần chữ ký, hệ thống SHALL thay thế bằng chữ ký tương ứng của tài khoản mới

#### Scenario: Đồng bộ chữ ký mặc định lên Stalwart
- **GIVEN** người dùng chỉnh sửa chữ ký mặc định của tài khoản Stalwart
- **WHEN** người dùng lưu thay đổi
- **THEN** hệ thống SHALL cập nhật chữ ký trong cấu hình cục bộ và đẩy cặp `htmlSignature`/`textSignature` lên server qua `Identity/set` (JMAP)

### Requirement: Reusable Email Templates
Hệ thống SHALL hỗ trợ lưu, chỉnh sửa và khởi tạo thư mới từ các mẫu thư (Templates) có tiêu đề, nội dung HTML/plain text và tệp đính kèm, đồng bộ giữa các thiết bị thông qua thư mục `Templates` trên JMAP/IMAP.

#### Scenario: Tạo thư mới từ một mẫu thư đã lưu
- **GIVEN** người dùng đã lưu mẫu thư `"Báo giá chuẩn"` trong thư mục `Templates`
- **WHEN** người dùng chọn tạo thư mới từ mẫu `"Báo giá chuẩn"`
- **THEN** hệ thống SHALL tạo một bản nháp mới sao chép tiêu đề, nội dung và đính kèm của mẫu đó mà MUST NOT làm thay đổi mẫu gốc

### Requirement: Outbox State Machine for Undo Send and Local Scheduled Send
Hệ thống SHALL triển khai **Hoàn tác gửi (Undo Send)** (khoảng trễ cấu hình 5–30 giây) và **Hẹn giờ gửi cục bộ (Send Later fallback)** trên một máy trạng thái Outbox tường minh (`Pending { send_at }` → `Dispatching` → `Sent` | `FailedRetryable` | `UncertainNeedsReview`), bảo đảm vừa không âm thầm gửi trùng (*at-most-once*) vừa không bao giờ làm mất thư khi crash.

#### Scenario: Hoàn tác gửi trong cửa sổ trễ ở client
- **GIVEN** người dùng bật cấu hình trì hoãn gửi 15 giây và bấm gửi một thư mới (trạng thái `Pending`)
- **WHEN** người dùng kích hoạt lệnh *"Hoàn tác gửi"* sau 5 giây (trước `send_at`)
- **THEN** hệ thống SHALL rút thư khỏi Outbox, chuyển lại thành Draft
- **AND** thư đó MUST NOT được truyền đi tới bất kỳ máy chủ nào

#### Scenario: Ứng dụng tắt đột ngột khi thư đang ở trạng thái Pending
- **GIVEN** một thư đang ở trạng thái `Pending` với mốc `send_at` chưa tới và ứng dụng bị đóng đột ngột
- **WHEN** người dùng mở lại ứng dụng
- **THEN** thư SHALL vẫn tồn tại an toàn trong Outbox ở trạng thái `Pending` và được chuyển sang `Dispatching` khi tới (hoặc vượt quá) `send_at`

#### Scenario: Ứng dụng tắt đột ngột hoặc mất kết nối sau khi đã ghi trạng thái Dispatching
- **GIVEN** hệ thống đã ghi bền vững trạng thái `Dispatching` xuống đĩa và bắt đầu gửi dữ liệu lên server nhưng ứng dụng bị crash trước khi nhận phản hồi xác nhận từ server
- **WHEN** người dùng khởi động lại ứng dụng
- **THEN** hệ thống SHALL chuyển mục đó sang trạng thái `UncertainNeedsReview` và phát sự kiện yêu cầu người dùng kiểm tra
- **AND** hệ thống MUST NOT tự động gửi lại (tránh gửi trùng) và MUST NOT tự động xóa thư đó khỏi Outbox (tránh mất thư)

### Requirement: Server-Side Scheduled Send and Cancellation on Stalwart
Đối với tài khoản có năng lực hẹn giờ phía server (`capabilities.delayed_send`), hệ thống SHALL ưu tiên gửi lệnh hẹn giờ lên máy chủ (JMAP delayed submission hoặc `SMTP FUTURERELEASE` RFC 4865) trong giới hạn `max_seconds` của máy chủ và hỗ trợ hủy lịch gửi trước thời điểm phát; khi vượt giới hạn hoặc máy chủ không hỗ trợ, hệ thống SHALL fallback sang Outbox cục bộ kèm cờ `scheduled_locally = true`.

#### Scenario: Hẹn giờ gửi dài hạn và hủy lịch gửi trên tài khoản Stalwart
- **GIVEN** người dùng soạn thư từ tài khoản Stalwart và hẹn giờ gửi vào 08:00 ngày hôm sau (nằm trong giới hạn `max_seconds` của Stalwart)
- **WHEN** người dùng xác nhận hẹn giờ gửi
- **THEN** hệ thống SHALL truyền yêu cầu hẹn giờ kèm mốc thời gian tới Stalwart để máy chủ giữ và phát đúng giờ ngay cả khi ứng dụng client đang tắt
- **AND** nếu người dùng yêu cầu hủy lịch gửi trước 08:00, hệ thống SHALL gửi lệnh hủy lịch lên server (khi JMAP hỗ trợ `undoStatus = pending`) hoặc hủy mục `Pending` cục bộ và trả thư về `Draft`
