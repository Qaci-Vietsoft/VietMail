# Email Search Specification

## Purpose

Đặc tả cơ chế tìm kiếm email tốc độ cao khi offline bằng inverted word index hỗ trợ tiếng Việt không dấu (trên cả tiêu đề, địa chỉ, thân thư plain/HTML và tên tệp đính kèm), cú pháp truy vấn có cấu trúc, mở rộng tìm kiếm trên máy chủ, và tìm kiếm toàn văn bên trong nội dung tệp đính kèm ở giai đoạn GA.

## ADDED Requirements

### Requirement: Offline Vietnamese Accent-Insensitive Word Index
`[MVP]` Hệ thống SHALL duy trì một inverted word index cục bộ sử dụng tokenizer chuẩn hóa chữ thường, bỏ dấu Unicode (NFD) và chuyển đổi `đ`/`Đ` thành `d` cho các trường `subject`, `from`, `to`, `cc`, `body` (bao gồm cả văn bản sạch trích xuất từ email chỉ có HTML) và tên `attachment` của các thư không mã hóa để tìm kiếm không dấu tiếng Việt chính xác.

#### Scenario: Tìm kiếm không dấu khớp từ có chứa chữ đ/Đ trên cả thư chỉ có HTML
- **GIVEN** hộp thư cục bộ có email chỉ chứa phần `text/html` với tiêu đề `"Đơn hàng tháng 12 đã duyệt"` và nội dung `<p>Địa điểm giao tại Đà Nẵng</p>`
- **WHEN** người dùng tìm kiếm cụm từ `"don hang da nang"` trên chỉ mục cục bộ
- **THEN** hệ thống SHALL trả về email đó trong kết quả tìm kiếm cục bộ mà không phát sinh kết nối mạng
- **AND** nội dung đã giải mã của các email mã hóa S/MIME hoặc OpenPGP MUST NOT bị lập chỉ mục dạng bản rõ vào chỉ mục tìm kiếm trên đĩa

#### Scenario: Tìm kiếm khớp theo tiền tố từ
- **GIVEN** một email có nội dung chứa từ `"hợp đồng"`
- **WHEN** người dùng nhập `"hop d"` vào ô tìm kiếm
- **THEN** tokenizer và inverted index SHALL khớp theo tiền tố từ và trả về email tương ứng

### Requirement: Structured Search Query Language
`[MVP]` Hệ thống SHALL hỗ trợ cú pháp lọc có cấu trúc kết hợp tìm kiếm toàn văn trên các trường `from:`, `to:`, `cc:`, `subject:`, `body:`, `filename:`, `has:attachment`, `is:unread`, `is:read`, `is:pinned`, `is:flagged`, `after:`, `before:` trong phạm vi thư mục hiện tại hoặc toàn bộ tài khoản, xử lý ngày theo múi giờ người dùng cấu hình (mặc định UTC+7 cho Việt Nam).

#### Scenario: Kết hợp nhiều toán tử lọc trong cùng một truy vấn
- **GIVEN** hộp thư có nhiều email từ `ketoan@company.example`, trong đó chỉ có 1 email chưa đọc có đính kèm và được gắn cờ với tiêu đề chứa `"báo cáo"` nhận trong khoảng `2026-11-01` đến `2026-11-30` (giờ Việt Nam)
- **WHEN** người dùng nhập `subject:"bao cao" from:ketoan@company.example has:attachment is:unread is:flagged after:2026-11-01 before:2026-12-01`
- **THEN** hệ thống SHALL chỉ trả về đúng email thỏa mãn toàn bộ điều kiện lọc

### Requirement: Server-Side Search Expansion
`[MVP]` Hệ thống SHALL cho phép người dùng mở rộng truy vấn tìm kiếm lên máy chủ qua `JMAP Email/query` hoặc `IMAP SEARCH` để tìm các email cũ nằm ngoài cửa sổ đồng bộ cục bộ (mặc định 90 ngày), đồng thời loại bỏ trùng lặp với kết quả cục bộ.

#### Scenario: Tìm kiếm thêm kết quả ngoài cửa sổ đồng bộ trên máy chủ Stalwart
- **GIVEN** cửa sổ đồng bộ cục bộ mặc định là 90 ngày gần nhất và người dùng kích hoạt lệnh tìm kiếm mở rộng trên máy chủ
- **WHEN** hệ thống gửi yêu cầu `JMAP Email/query` (hoặc `IMAP SEARCH` đối với tài khoản IMAP)
- **THEN** hệ thống SHALL trả về kết quả từ server theo từng trang và loại bỏ các thư đã tồn tại trong danh sách kết quả cục bộ
- **AND** khi người dùng mở một kết quả từ server, hệ thống SHALL tải đầy đủ nội dung thư đó về kho cục bộ theo yêu cầu

### Requirement: Full-Text Search Inside Attachments
`[GA]` Hệ thống SHALL hỗ trợ lập chỉ mục và tìm kiếm không dấu tiếng Việt bên trong nội dung văn bản của các tệp đính kèm an toàn (`TXT`, `PDF`, `DOCX`, `XLSX`) với giới hạn dung lượng tệp (tối đa 10 MiB/tệp) và giới hạn thời gian trích xuất (tối đa 500 ms/tệp) cho các email không mã hóa, đồng thời bỏ qua hoàn toàn các tệp nguy hiểm, tệp nén có mật khẩu và đính kèm của thư mã hóa S/MIME/OpenPGP.

#### Scenario: Tìm kiếm từ khóa nằm bên trong tệp PDF đính kèm
- **GIVEN** một email không mã hóa có đính kèm tệp `quyet_dinh.pdf` (dung lượng 500 KiB) chứa đoạn chữ `"Quyết định cấp học bổng học kỳ 2"`
- **WHEN** người dùng tìm kiếm cụm từ `"hoc bong"` trên chỉ mục cục bộ
- **THEN** hệ thống SHALL trả về email tương ứng kèm đánh dấu khớp trong tệp đính kèm `quyet_dinh.pdf`
- **AND** nếu một tệp đính kèm là tệp hỏng, vượt quá 10 MiB hoặc nằm trong thư đã mã hóa, hệ thống SHALL bỏ qua trích xuất an toàn mà MUST NOT treo hay rò rỉ bản rõ ra đĩa
