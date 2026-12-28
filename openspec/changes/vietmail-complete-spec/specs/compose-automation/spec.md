# Compose Automation Specification

## Purpose

Đặc tả đầy đủ các tính năng hỗ trợ soạn thảo và điều phối gửi thư bao gồm chữ ký theo tài khoản đồng bộ qua JMAP Identity, mẫu thư & bộ mẫu sinh viên dựng sẵn, nhắc quên đính kèm, tích hợp kiểm tra chính tả tiếng Việt 3 tầng (`vs-proof-vi`), chuyển tệp đính kèm lớn thành link cloud, máy trạng thái Outbox an toàn cho Hoàn tác gửi (5–30s) & Hẹn giờ gửi fallback, và hẹn giờ gửi phía server Stalwart kèm hủy lịch gửi.

## ADDED Requirements

### Requirement: Email Signatures Synchronized via JMAP Identity
`[MVP]` Hệ thống SHALL cho phép tạo và gán chữ ký email riêng cho từng tài khoản (phân biệt chữ ký cho thư mới và chữ ký cho trả lời/chuyển tiếp), đồng bộ cặp chữ ký mặc định lên Stalwart qua trường `htmlSignature`/`textSignature` của `JMAP Identity` và lưu cấu hình chữ ký riêng cho trả lời/chuyển tiếp cục bộ.

#### Scenario: Tự động chèn chữ ký theo tài khoản và loại thao tác
- **GIVEN** tài khoản `work@company.example` đã gán chữ ký A cho thư mới và chữ ký B cho trả lời/chuyển tiếp
- **WHEN** người dùng tạo bản nháp Reply một email thuộc tài khoản đó
- **THEN** hệ thống SHALL tự động chèn chữ ký B vào bản nháp
- **AND** nếu người dùng đổi địa chỉ gửi (`From`) sang tài khoản khác khi chưa chỉnh sửa phần chữ ký, hệ thống SHALL thay thế bằng chữ ký tương ứng của tài khoản mới

#### Scenario: Đồng bộ chữ ký mặc định lên Stalwart
- **GIVEN** người dùng chỉnh sửa chữ ký mặc định của tài khoản Stalwart
- **WHEN** người dùng lưu thay đổi
- **THEN** hệ thống SHALL cập nhật chữ ký trong cấu hình cục bộ và đẩy cặp `htmlSignature`/`textSignature` lên server qua `Identity/set` (JMAP)

### Requirement: Reusable Email Templates and Built-In Vietnamese Student Pack
`[MVP]` Hệ thống SHALL hỗ trợ lưu, chỉnh sửa và khởi tạo thư mới từ các mẫu thư (`Templates`) có tiêu đề, nội dung HTML/plain text và tệp đính kèm đồng bộ qua thư mục `Templates` trên JMAP/IMAP, đồng thời cung cấp sẵn bộ mẫu dựng sẵn cho sinh viên Việt Nam (xin phép nghỉ học, hỏi điểm/phúc khảo, xin giấy xác nhận, nộp bài/gửi tài liệu) kèm gợi ý cấu trúc xưng hô chuẩn tiếng Việt.

#### Scenario: Tạo thư mới từ mẫu dựng sẵn cho sinh viên và mẫu tùy chỉnh
- **GIVEN** người dùng mở danh sách mẫu thư tích hợp sẵn và chọn mẫu `"Xin phép nghỉ học"` (hoặc mẫu `"Báo giá chuẩn"` đã lưu trong thư mục `Templates`)
- **WHEN** người dùng chọn khởi tạo bản nháp từ mẫu đó
- **THEN** hệ thống SHALL tạo một bản nháp mới điền sẵn tiêu đề, cấu trúc lời chào/xưng hô chuẩn (`Kính gửi Thầy/Cô...`, `Em là...`, `Trân trọng`) và các trường điền nhanh mà MUST NOT làm thay đổi mẫu gốc

### Requirement: Forgotten Attachment Reminder
`[MVP]` Trước khi đưa một bản nháp không có tệp đính kèm vào Outbox để gửi, hệ thống SHALL kiểm tra tiêu đề và phần nội dung mới soạn (loại trừ phần trích dẫn lịch sử trả lời/chuyển tiếp) để phát hiện cụm từ thể hiện ý định gửi kèm tệp bằng tiếng Việt hoặc tiếng Anh (ví dụ: `"đính kèm"`, `"tệp kèm theo"`, `"gửi kèm"`, `"file kèm"`, `"attached"`, `"attachment"`) và MUST yêu cầu xác nhận từ người dùng khi thiếu tệp đính kèm.

#### Scenario: Cảnh báo khi nội dung nhắc tới tệp đính kèm nhưng chưa đính tệp nào
- **GIVEN** người dùng soạn một email có nội dung `"Em gửi kèm báo cáo thực tập trong file đính kèm ạ"` nhưng danh sách đính kèm đang rỗng và chưa đánh dấu xác nhận gửi không tệp
- **WHEN** người dùng kích hoạt lệnh gửi thư
- **THEN** hệ thống SHALL chặn đưa thư vào Outbox và trả về lỗi có cấu trúc `PossibleMissingAttachment` kèm cụm từ khớp (`"gửi kèm"` / `"file đính kèm"`)
- **AND** nếu người dùng gửi lại lệnh kèm cờ xác nhận bỏ qua cảnh báo (hoặc đã đính tệp), hệ thống SHALL tiếp tục gửi bình thường
- **AND** các cụm từ xuất hiện bên trong phần trích dẫn lịch sử trả lời (bắt đầu bằng `>` hoặc khối quote) MUST NOT kích hoạt cảnh báo giả

### Requirement: Vietnamese Spell and Grammar Checking Integration
`[MVP]` Hệ thống SHALL cung cấp giao diện kiểm tra chính tả và ngữ pháp tiếng Việt 3 tầng (tích hợp mô-đun `vs-proof-vi`: lỗi chính tả/gõ, lỗi thanh điệu/dấu, lỗi ngữ pháp/văn phong) cho tiêu đề và nội dung bản nháp theo thời gian thực hoặc theo yêu cầu, đồng thời hoạt động suy giảm an toàn nếu mô-đun chính tả chưa khả dụng.

#### Scenario: Kiểm tra chính tả tiếng Việt 3 tầng trên bản nháp đang soạn
- **GIVEN** bản nháp chứa câu tiếng Việt có lỗi gõ ký tự, lỗi đặt dấu thanh và đề xuất diễn đạt lịch sự hơn
- **WHEN** lớp giao diện gửi yêu cầu kiểm tra chính tả cho bản nháp
- **THEN** hệ thống SHALL trả về danh sách chẩn đoán có tọa độ vị trí (`span`), cấp độ tầng (`Typo` / `ToneDiacritic` / `GrammarStyle`) và danh sách gợi ý sửa
- **AND** nếu mô-đun kiểm tra chính tả không khả dụng, hệ thống SHALL trả về kết quả rỗng hoặc `CapabilityMissing` mà MUST NOT cản trở thao tác lưu hay gửi thư

#### Scenario: Từ có thật nhưng dùng nhầm
- **GIVEN** bản nháp chứa "bao cáo", "sữa chữa" và bộ kiểm tra từng âm tiết không coi các âm tiết đó là lỗi
- **WHEN** lớp giao diện gửi yêu cầu kiểm tra chính tả cho bản nháp
- **THEN** hệ thống SHALL trả thêm chẩn đoán cho cả cụm với gợi ý "báo cáo", "sửa chữa"
- **AND** một cụm viết đúng theo nghĩa khác ("báo cao", "sửa chưa") MUST NOT bị báo lỗi

### Requirement: Large Attachment Cloud Link Offloading
`[MVP]` Khi tổng kích thước tệp đính kèm trong bản nháp vượt ngưỡng cấu hình (mặc định 20 MiB) trên tài khoản có năng lực lưu trữ cloud (`capabilities.cloud_upload_limit`), hệ thống SHALL hỗ trợ tải tệp lớn lên máy chủ lưu trữ tổ chức/VietSoft và chèn liên kết tải về có thời hạn vào nội dung thư thay vì nhúng trực tiếp vào MIME; nếu máy chủ không hỗ trợ upload cloud, hệ thống SHALL báo lỗi vượt giới hạn kích thước rõ ràng.

#### Scenario: Chuyển tệp đính kèm 45 MiB thành liên kết cloud trên tài khoản VietSoft
- **GIVEN** tài khoản VietSoft hỗ trợ upload cloud tới 500 MiB với ngưỡng chuyển đổi 20 MiB và người dùng đính kèm tệp `tai_lieu_du_an.pdf` dung lượng 45 MiB
- **WHEN** người dùng chọn chế độ chuyển thành link cloud để gửi
- **THEN** hệ thống SHALL tải tệp qua kết nối HTTPS có xác thực, nhận liên kết chia sẻ kèm ngày hết hạn và chèn khối liên kết rõ ràng vào cả phần plain text lẫn HTML của thư
- **AND** tệp 45 MiB gốc MUST NOT bị nhúng nguyên khối vào gói MIME gửi qua SMTP/JMAP

#### Scenario: Thay tệp quá lớn bằng liên kết người dùng dán
- **GIVEN** tài khoản Gmail không có lưu trữ cloud và bản nháp có tệp 45 MiB, vượt mức máy chủ công bố (`SIZE`, hoặc 25 MiB sau mã hóa khi máy chủ không công bố)
- **WHEN** người dùng dán liên kết chia sẻ `https://` của tệp
- **THEN** hệ thống SHALL bỏ tệp khỏi thư và chèn tên tệp, liên kết, dung lượng vào nội dung, không ghi ngày hết hạn
- **AND** liên kết không phải `https://` MUST bị từ chối và tệp vẫn còn trong bản nháp

### Requirement: Outbox State Machine for Undo Send and Local Scheduled Send
`[MVP]` Hệ thống SHALL triển khai **Hoàn tác gửi (Undo Send)** (khoảng trễ cấu hình 5–30 giây) và **Hẹn giờ gửi cục bộ (Send Later fallback)** trên một máy trạng thái Outbox tường minh (`Pending { send_at }` → `Dispatching` → `Sent` | `FailedRetryable` | `UncertainNeedsReview`), bảo đảm vừa không âm thầm gửi trùng (*at-most-once*) vừa không bao giờ làm mất thư khi crash.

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
`[MVP]` Đối với tài khoản có năng lực hẹn giờ phía server (`capabilities.delayed_send`), hệ thống SHALL ưu tiên gửi lệnh hẹn giờ lên máy chủ (JMAP delayed submission hoặc `SMTP FUTURERELEASE` RFC 4865) trong giới hạn `max_seconds` của máy chủ và hỗ trợ hủy lịch gửi trước thời điểm phát; khi vượt giới hạn hoặc máy chủ không hỗ trợ (như Gmail/mail trường qua IMAP), hệ thống SHALL fallback sang Outbox cục bộ kèm cờ `scheduled_locally = true` (gửi khi ứng dụng đang mở).

#### Scenario: Hẹn giờ gửi dài hạn và hủy lịch gửi trên tài khoản Stalwart
- **GIVEN** người dùng soạn thư từ tài khoản Stalwart và hẹn giờ gửi vào 08:00 ngày hôm sau (nằm trong giới hạn `max_seconds` của Stalwart)
- **WHEN** người dùng xác nhận hẹn giờ gửi
- **THEN** hệ thống SHALL truyền yêu cầu hẹn giờ kèm mốc thời gian tới Stalwart để máy chủ giữ và phát đúng giờ ngay cả khi ứng dụng client đang tắt
- **AND** nếu người dùng yêu cầu hủy lịch gửi trước 08:00, hệ thống SHALL gửi lệnh hủy lịch lên server (khi JMAP hỗ trợ `undoStatus = pending`) hoặc hủy mục `Pending` cục bộ và trả thư về `Draft`
