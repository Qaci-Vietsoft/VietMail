# Email Search Specification

## Purpose

Đặc tả cơ chế tìm kiếm email tốc độ cao khi offline thông qua inverted word index kết hợp tokenizer hỗ trợ tiếng Việt không dấu, cùng khả năng tìm kiếm mở rộng trên máy chủ đối với các thư chưa tải về cục bộ.

## ADDED Requirements

### Requirement: Offline Vietnamese Accent-Insensitive Word Index
Hệ thống SHALL duy trì một inverted word index pure Rust cho dữ liệu hộp thư cục bộ sử dụng tokenizer chuẩn hóa chữ thường, bỏ dấu Unicode và chuyển đổi `đ`/`Đ` thành `d` để tìm kiếm không dấu tiếng Việt chính xác.

#### Scenario: Tìm kiếm không dấu khớp từ có chứa chữ đ/Đ và dấu tiếng Việt
- **GIVEN** hộp thư cục bộ có email với tiêu đề `"Đơn hàng tháng 12 đã duyệt"`
- **WHEN** người dùng tìm kiếm cụm từ `"don hang da duyet"` ở chế độ offline
- **THEN** hệ thống SHALL trả về email đó trong kết quả tìm kiếm
- **AND** thời gian phản hồi tìm kiếm cục bộ không phụ thuộc vào kết nối mạng

#### Scenario: Tìm kiếm khớp theo tiền tố từ
- **GIVEN** một email có nội dung chứa từ `"hợp đồng"`
- **WHEN** người dùng nhập `"hop d"` vào ô tìm kiếm
- **THEN** tokenizer và inverted index SHALL khớp theo tiền tố từ và trả về email tương ứng

### Requirement: Structured Search Query Language
Hệ thống SHALL hỗ trợ cú pháp lọc có cấu trúc kết hợp tìm kiếm toàn văn trên các trường `from:`, `to:`, `subject:`, `has:attachment`, `is:unread`, `after:`, `before:` trong phạm vi thư mục hiện tại hoặc toàn bộ tài khoản.

#### Scenario: Kết hợp nhiều toán tử lọc trong cùng một truy vấn
- **GIVEN** hộp thư có nhiều email từ `ketoan@company.example`, trong đó chỉ có 1 email chưa đọc có đính kèm nhận sau ngày `2026-11-01`
- **WHEN** người dùng nhập `bao cao from:ketoan@company.example has:attachment is:unread after:2026-11-01`
- **THEN** hệ thống SHALL chỉ trả về đúng email thỏa mãn toàn bộ điều kiện lọc và khớp từ khóa `"bao cao"`

### Requirement: Server-Side Search Expansion
Hệ thống SHALL cho phép người dùng mở rộng truy vấn tìm kiếm lên máy chủ qua `JMAP Email/query` hoặc `IMAP SEARCH` để tìm các email cũ chưa nằm trong bộ đệm offline, đồng thời loại bỏ trùng lặp với kết quả cục bộ.

#### Scenario: Tìm kiếm thêm kết quả trên máy chủ Stalwart
- **GIVEN** kết quả tìm kiếm cục bộ chỉ hiển thị các email trong 90 ngày gần nhất và người dùng bấm *"Tìm thêm trên máy chủ"*
- **WHEN** hệ thống gửi yêu cầu `JMAP Email/query` (hoặc `IMAP SEARCH` đối với tài khoản IMAP)
- **THEN** hệ thống SHALL hiển thị các kết quả từ server theo từng trang và loại bỏ các thư đã tồn tại trong danh sách kết quả cục bộ
- **AND** khi người dùng mở một kết quả từ server, hệ thống SHALL tải đầy đủ nội dung thư đó về hộp thư cục bộ
