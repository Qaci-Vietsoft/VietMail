# Spam and Phishing Defense Specification

## Purpose

Đặc tả cơ chế phối hợp giữa bộ lọc thư rác/lừa đảo trên máy chủ Stalwart (SPF, DKIM, DMARC, phân loại thống kê) và lớp xác minh, cảnh báo lừa đảo, kiểm soát tệp đính kèm độc hại phía client.

## ADDED Requirements

### Requirement: Server-Side Spam and Authentication Filtering
Máy chủ Stalwart SHALL thực hiện xác thực SPF, DKIM, DMARC và phân loại spam thống kê cho mọi thư đến, gắn header `Authentication-Results` chuẩn RFC 8601 ở đầu thư và chuyển các thư vượt ngưỡng rác vào thư mục `Junk`; đối với mọi thư trong `Junk`, client MUST vô hiệu hóa toàn bộ tải ảnh từ xa và tắt hiển thị ảnh inline cũng như ảnh xem trước (thumbnail) của tệp đính kèm.

#### Scenario: Thư rác bị Stalwart phân loại và cô lập hình ảnh tại client
- **GIVEN** một email có ảnh từ xa và tệp ảnh đính kèm bị Stalwart chấm điểm spam và đưa vào thư mục `Junk`
- **WHEN** người dùng mở thư đó từ thư mục `Junk`
- **THEN** hệ thống SHALL chặn hoàn toàn việc tải ảnh từ xa và chỉ hiển thị tên tệp đính kèm (không render ảnh inline hay thumbnail xem trước)

### Requirement: Tamper-Resistant Authentication-Results Verification
Client SHALL chỉ tin cậy header `Authentication-Results` nằm trên cùng có `authserv-id` khớp với cấu hình máy chủ nhận thư của chính tài khoản đó, và MUST trả về cảnh báo xác thực mức cao (`AuthWarning::DmarcFail` hoặc `AuthWarning::SpfFail` khi thiếu DMARC) khi phát hiện xác thực thất bại.

#### Scenario: Kẻ tấn công tự chèn header Authentication-Results giả
- **GIVEN** một email giả mạo có header bên dưới ghi `Authentication-Results: fake.mx; dmarc=pass` nhưng header trên cùng do máy chủ của tài khoản ghi có `dmarc=fail`
- **WHEN** hệ thống phân tích header xác thực của thư
- **THEN** client SHALL bỏ qua mọi header `Authentication-Results` bên dưới và chỉ đọc header trên cùng khớp `authserv-id` của tài khoản
- **AND** client SHALL phát sinh cảnh báo `AuthWarning::DmarcFail`

### Requirement: Phishing Link, Display Name, and Homograph Detection
Client SHALL phân tích tên hiển thị, tên miền người gửi và các đường dẫn trong thư để trả về cảnh báo lừa đảo có cấu trúc khi phát hiện: tên miền giả mạo theo bảng skeleton Unicode TR39 / Punycode (RFC 3492) so với tên miền tổ chức hoặc danh sách liên hệ đã biết (Contacts và các địa chỉ đã từng gửi trong `Sent`), tên hiển thị chứa địa chỉ email khác với địa chỉ gửi thực, hoặc liên kết có văn bản hiển thị dạng URL trỏ sang tên miền `href` khác.

#### Scenario: Phát hiện domain giả mạo bằng Punycode hoặc ký tự nhìn giống
- **GIVEN** người dùng đã từng liên hệ với đối tác tại `paypal.com` (có trong Contacts hoặc `Sent`) và nhận email từ tên miền chứa chữ `а` Cyrillic (`pаypal.com` → `xn--pypal-4ve.com`)
- **WHEN** hệ thống phân tích thư
- **THEN** client SHALL chuẩn hóa tên miền theo bảng skeleton Unicode TR39 và Punycode (RFC 3492)
- **AND** client SHALL trả về cảnh báo mức cao (`PhishingWarning::HomographDomain`) kèm rõ tên miền Punycode thực tế `xn--pypal-4ve.com`

#### Scenario: Phát hiện liên kết có văn bản hiển thị khác với URL đích
- **GIVEN** nội dung email chứa liên kết có văn bản hiển thị là `https://portal.company.example` nhưng thuộc tính `href` trỏ tới `https://login.evil.example`
- **WHEN** hệ thống phân tích display blocks của thư hoặc người dùng yêu cầu mở liên kết
- **THEN** client SHALL gắn cảnh báo `PhishingWarning::LinkDomainMismatch` nêu rõ tên miền hiển thị và tên miền đích thực tế trước khi cho phép mở trình duyệt

### Requirement: Dangerous Attachment Blocking by Extension and Magic Bytes
Client SHALL kiểm tra tên tệp (gồm double extension), magic bytes thực tế và tệp bên trong kho nén `.zip` theo danh sách đuôi nguy hiểm thống nhất (`.exe`, `.bat`, `.cmd`, `.ps1`, `.vbs`, `.js`, `.jse`, `.lnk`, `.iso`, `.scr`, `.html`, `.htm`, `.svg`, `.hta`, `.msi`, `.jar`, `.wsf`, `.cpl`, `.chm`, `.vhd`, `.vhdx`, `.img`, `.one`, `.xll`, `.reg`, `.docm`, `.xlsm`, `.pptm`), và MUST chặn mở trực tiếp các tệp nguy hiểm.

#### Scenario: Chặn tệp giả mạo đuôi PDF chứa mã thực thi
- **GIVEN** một email đính kèm tệp tên `hoa_don.pdf.exe` hoặc tệp `baocao.pdf` nhưng có magic bytes đầu tệp là `MZ` (Windows PE executable)
- **WHEN** người dùng kích hoạt lệnh mở trực tiếp tệp đính kèm đó
- **THEN** client SHALL từ chối mở trực tiếp với mã lỗi `DangerousAttachmentBlocked` kèm lý do phân loại

### Requirement: Hostile Filename Sanitization and Windows Mark-of-the-Web
Khi lưu tệp đính kèm ra đĩa, client SHALL làm sạch mọi ký tự/tên tệp hostile (RTLO `U+202E`, path traversal `../`, tên thiết bị dành riêng Windows, dấu `:` ADS, dấu chấm hoặc khoảng trắng ở cuối) và MUST ghi kèm Mark-of-the-Web (`Zone.Identifier`, `ZoneId=3`) trên Windows.

#### Scenario: Làm sạch tên tệp hostile và ghi Mark-of-the-Web khi lưu tệp đính kèm
- **GIVEN** một email đính kèm tệp có tên chứa ký tự đảo chiều RTLO (`U+202E`), chuỗi `..\`, tên thiết bị Windows (`CON.txt`) hoặc dấu `:` (NTFS ADS)
- **WHEN** người dùng lưu tệp đính kèm đó ra thư mục trên Windows
- **THEN** client SHALL làm sạch tên tệp (loại bỏ RTLO, path traversal, `:`, dấu chấm/khoảng trắng cuối và đổi tên an toàn cho tên thiết bị dành riêng) trước khi ghi xuống thư mục đích
- **AND** client SHALL ghi kèm luồng `Zone.Identifier` (`ZoneId=3`) cho tệp vừa lưu trên Windows
