# Spam and Phishing Defense Specification

## Purpose

Đặc tả cơ chế phối hợp giữa bộ lọc thư rác/lừa đảo trên máy chủ Stalwart (SPF, DKIM, DMARC, phân loại thống kê) và lớp xác minh, cảnh báo lừa đảo phía client nhằm bảo vệ người dùng khỏi email giả mạo và tệp đính kèm độc hại.

## ADDED Requirements

### Requirement: Server-Side Spam and Authentication Filtering
Máy chủ Stalwart SHALL thực hiện xác thực SPF, DKIM, DMARC và phân loại spam thống kê cho mọi thư đến, gắn header `Authentication-Results` chuẩn RFC 8601 và chuyển các thư vượt ngưỡng rác vào thư mục `Junk`.

#### Scenario: Thư rác bị Stalwart phân loại và gắn nhãn
- **GIVEN** một email từ nguồn gửi rác đi tới máy chủ Stalwart
- **WHEN** Stalwart hoàn tất kiểm tra SPF/DKIM/DMARC và chấm điểm spam thống kê
- **THEN** Stalwart SHALL chèn header `Authentication-Results` ở đầu thư và chuyển thư vào thư mục `Junk`
- **AND** client SHALL tự động ẩn ảnh đính kèm và vô hiệu hóa mọi tự động tải ảnh đối với mọi thư trong `Junk`

### Requirement: Tamper-Resistant Authentication-Results Verification
Client SHALL chỉ tin cậy header `Authentication-Results` nằm trên cùng có `authserv-id` khớp với máy chủ nhận thư của chính tài khoản đó, và MUST hiển thị banner cảnh báo khi phát hiện `dmarc=fail` (hoặc `spf=fail` khi không có kết quả DMARC).

#### Scenario: Kẻ tấn công tự chèn header Authentication-Results giả
- **GIVEN** một email giả mạo có header bên dưới ghi `Authentication-Results: fake.mx; dmarc=pass` nhưng header trên cùng do Stalwart ghi có `dmarc=fail`
- **WHEN** người dùng mở thư trên client
- **THEN** client SHALL bỏ qua mọi header `Authentication-Results` bên dưới và chỉ đọc header trên cùng của máy chủ sở hữu tài khoản
- **AND** client SHALL hiển thị banner cảnh báo đỏ báo lỗi xác thực người gửi

### Requirement: Phishing Link, Display Name, and Homograph Detection
Client SHALL phân tích tên hiển thị, tên miền người gửi và các đường dẫn trong thư để cảnh báo người dùng trước các dấu hiệu giả mạo bằng Unicode confusables (TR39), Punycode (`xn--`), giả mạo tên liên hệ hoặc lệch giữa văn bản hiển thị và đích `href`.

#### Scenario: Phát hiện domain giả mạo bằng Punycode hoặc ký tự nhìn giống
- **GIVEN** người dùng nhận được email từ tên miền chứa ký tự Cyrillic nhìn giống tên miền của tổ chức hoặc đối tác quen thuộc (ví dụ `pаypal.com` với chữ `а` Cyrillic)
- **WHEN** người dùng mở thư
- **THEN** client SHALL chuẩn hóa tên miền theo bảng skeleton Unicode TR39 và Punycode (RFC 3492)
- **AND** client SHALL hiển thị cảnh báo lừa đảo nổi bật nêu rõ tên miền thực tế ở dạng Punycode

#### Scenario: Phát hiện liên kết có văn bản hiển thị khác với URL đích
- **GIVEN** nội dung email chứa liên kết hiển thị là `https://portal.company.example` nhưng thuộc tính `href` trỏ tới `https://login.evil.example`
- **WHEN** người dùng xem hoặc di chuột vào liên kết đó
- **THEN** client SHALL cảnh báo sự sai lệch giữa văn bản hiển thị và tên miền đích thực tế trước khi cho phép mở trình duyệt

### Requirement: Dangerous Attachment Blocking by Extension and Magic Bytes
Client SHALL kiểm tra cả tên tệp (bao gồm double extension) và magic bytes thực tế của mọi tệp đính kèm, chặn mở trực tiếp các định dạng có nguy cơ thực thi cao (`.exe`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.lnk`, `.iso`, `.scr`, `.html`, `.svg`).

#### Scenario: Chặn tệp giả mạo đuôi PDF chứa mã thực thi
- **GIVEN** một email đính kèm tệp tên `hoa_don.pdf.exe` hoặc tệp `baocao.pdf` nhưng có magic bytes đầu tệp là `MZ` (Windows PE executable)
- **WHEN** người dùng bấm mở tệp đính kèm đó
- **THEN** client SHALL chặn hành động mở trực tiếp và hiển thị cảnh báo tệp đính kèm nguy hiểm
