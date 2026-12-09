# Spam and Phishing Defense Specification

## Purpose

Đặc tả cơ chế phòng vệ toàn diện chống thư rác, lừa đảo và mã độc email: lọc spam/auth trên Stalwart, báo cáo Spam/Phishing một nút, xác minh `Authentication-Results` chống giả mạo, cảnh báo người gửi bên ngoài, chống giả mạo tên hiển thị/Punycode/TR39/lệch link, chặn tệp đính kèm nguy hiểm & tệp nén có mật khẩu, làm sạch tên tệp hostile kèm Mark-of-the-Web, và nút `Unsubscribe` một chạm an toàn.

## ADDED Requirements

### Requirement: Server-Side Spam Filtering and One-Click Report Spam/Phishing
`[MVP]` Stalwart SHALL xác thực SPF/DKIM/DMARC, gắn `Authentication-Results` (RFC 8601) ở đầu thư và chuyển thư rác vào `Junk`; với mọi thư trong `Junk`, client MUST chặn toàn bộ ảnh từ xa, ảnh inline và thumbnail. Client SHALL hỗ trợ nút `ReportSpam`/`ReportPhishing` gắn `$junk`, chuyển vào `Junk`, cô lập ảnh tức thì và đồng bộ tín hiệu về máy chủ.

#### Scenario: Thư rác bị Stalwart phân loại và cô lập hình ảnh tại client
- **GIVEN** một email có ảnh từ xa và tệp ảnh đính kèm bị Stalwart chấm điểm spam và đưa vào thư mục `Junk`
- **WHEN** người dùng mở thư đó từ thư mục `Junk`
- **THEN** hệ thống SHALL chặn hoàn toàn việc tải ảnh từ xa và chỉ hiển thị tên tệp đính kèm (không render ảnh inline hay thumbnail xem trước)

#### Scenario: Người dùng bấm báo cáo lừa đảo một nút từ Hộp thư đến
- **GIVEN** một email đáng ngờ đang nằm trong `Inbox`
- **WHEN** người dùng kích hoạt lệnh `ReportPhishing` (hoặc `ReportSpam`)
- **THEN** hệ thống SHALL gắn keyword `$junk` (gỡ `$notjunk` nếu có), di chuyển thư sang thư mục `Junk` qua `pending-ops`, chặn tức thì mọi hiển thị ảnh của thư đó và phát sự kiện bảo mật để ghi nhận báo cáo

### Requirement: Tamper-Resistant Authentication-Results Verification
`[MVP]` Client SHALL chỉ tin cậy header `Authentication-Results` nằm trên cùng có `authserv-id` khớp với cấu hình máy chủ nhận thư của chính tài khoản đó, và MUST trả về cảnh báo xác thực mức cao (`AuthWarning::DmarcFail` hoặc `AuthWarning::SpfFail` khi thiếu DMARC) khi phát hiện xác thực thất bại.

#### Scenario: Kẻ tấn công tự chèn header Authentication-Results giả
- **GIVEN** một email giả mạo có header bên dưới ghi `Authentication-Results: fake.mx; dmarc=pass` nhưng header trên cùng do máy chủ của tài khoản ghi có `dmarc=fail`
- **WHEN** hệ thống phân tích header xác thực của thư
- **THEN** client SHALL bỏ qua mọi header `Authentication-Results` bên dưới và chỉ đọc header trên cùng khớp `authserv-id` của tài khoản
- **AND** client SHALL phát sinh cảnh báo `AuthWarning::DmarcFail`

### Requirement: External Sender Warning and Phishing Link, Display Name, and Homograph Detection
`[MVP]` Client SHALL phân tích người gửi và liên kết để trả về cảnh báo có cấu trúc khi phát hiện: tên miền ngoài tổ chức (`ExternalSender`), tên miền giả mạo theo Unicode TR39/Punycode so với tổ chức hoặc liên hệ đã biết (`HomographDomain`), tên hiển thị chứa địa chỉ khác địa chỉ thực (`DisplayNameAddressMismatch`), hoặc liên kết lệch tên miền giữa văn bản hiển thị và `href` (`LinkDomainMismatch`).

#### Scenario: Cảnh báo người gửi bên ngoài tổ chức
- **GIVEN** tài khoản `an@company.edu.vn` có tên miền tổ chức `company.edu.vn` và nhận một email từ `partner@gmail.com`
- **WHEN** hệ thống phân tích thư
- **THEN** client SHALL gắn cảnh báo `PhishingWarning::ExternalSender { sender_domain: "gmail.com" }` để lớp giao diện hiển thị dải cảnh báo người gửi bên ngoài

#### Scenario: Phát hiện domain giả mạo bằng Punycode hoặc ký tự nhìn giống
- **GIVEN** người dùng đã từng liên hệ với đối tác tại `paypal.com` (có trong Contacts hoặc `Sent`) và nhận email từ tên miền chứa chữ `а` Cyrillic (`pаypal.com` → `xn--pypal-4ve.com`)
- **WHEN** hệ thống phân tích thư
- **THEN** client SHALL chuẩn hóa tên miền theo bảng skeleton Unicode TR39 và Punycode (RFC 3492)
- **AND** client SHALL trả về cảnh báo mức cao (`PhishingWarning::HomographDomain`) kèm rõ tên miền Punycode thực tế `xn--pypal-4ve.com`

#### Scenario: Phát hiện liên kết có văn bản hiển thị khác với URL đích
- **GIVEN** nội dung email chứa liên kết có văn bản hiển thị là `https://portal.company.example` nhưng thuộc tính `href` trỏ tới `https://login.evil.example`
- **WHEN** hệ thống phân tích display blocks của thư hoặc người dùng yêu cầu mở liên kết
- **THEN** client SHALL gắn cảnh báo `PhishingWarning::LinkDomainMismatch` nêu rõ tên miền hiển thị và tên miền đích thực tế trước khi cho phép mở trình duyệt

### Requirement: Dangerous Attachment Blocking Including Macro Files and Password-Protected Archives
`[MVP]` Client SHALL kiểm tra tên tệp (gồm double extension), magic bytes, danh sách mục trong `.zip` và cờ mã hóa mật khẩu trên kho nén (`ZIP`/`RAR`/`7z`) theo danh sách đuôi nguy hiểm thống nhất (gồm thực thi, script, `.lnk`, `.html`, `.svg` và Office macro `.docm`/`.xlsm`/`.pptm`), và MUST chặn mở trực tiếp mọi tệp nguy hiểm hoặc tệp nén có mật khẩu.

#### Scenario: Chặn tệp giả mạo đuôi PDF chứa mã thực thi hoặc tệp Office có macro
- **GIVEN** một email đính kèm tệp tên `hoa_don.pdf.exe`, tệp `baocao.pdf` có magic bytes `MZ`, hoặc tệp `bang_luong.xlsm` chứa macro
- **WHEN** người dùng kích hoạt lệnh mở trực tiếp tệp đính kèm đó
- **THEN** client SHALL từ chối mở trực tiếp với mã lỗi `DangerousAttachmentBlocked` kèm lý do phân loại rõ ràng

#### Scenario: Cảnh báo và chặn mở trực tiếp tệp nén có đặt mật khẩu
- **GIVEN** một email đính kèm tệp `tai_lieu.zip` có bật cờ mã hóa (encrypted flag bit 0 hoặc WinZip AES method 99) hoặc tệp `.7z`/`.rar` có header mã hóa
- **WHEN** hệ thống phân loại tệp đính kèm hoặc người dùng kích hoạt mở trực tiếp
- **THEN** client SHALL gắn phân loại `AttachmentBlockReason::PasswordProtectedArchive` và chặn mở trực tiếp nhằm ngăn mã độc né quét antivirus

### Requirement: Hostile Filename Sanitization and OS Download-Origin Marking
`[MVP]` Khi lưu tệp đính kèm ra đĩa, client SHALL làm sạch mọi ký tự/tên tệp hostile (RTLO `U+202E`, path traversal `../`, tên thiết bị dành riêng Windows, dấu `:` ADS, dấu chấm hoặc khoảng trắng ở cuối) và MUST ghi kèm dấu nguồn tải xuống của hệ điều hành: Mark-of-the-Web (`Zone.Identifier`, `ZoneId=3`) trên Windows, thuộc tính mở rộng `com.apple.quarantine` trên macOS (fail-closed: nếu không ghi được dấu này thì phải từ chối lưu an toàn).

#### Scenario: Làm sạch tên tệp hostile và ghi dấu nguồn tải xuống khi lưu tệp đính kèm
- **GIVEN** một email đính kèm tệp có tên chứa ký tự đảo chiều RTLO (`U+202E`), chuỗi `..\`, tên thiết bị Windows (`CON.txt`) hoặc dấu `:` (NTFS ADS)
- **WHEN** người dùng lưu tệp đính kèm đó ra thư mục trên Windows hoặc macOS
- **THEN** client SHALL làm sạch tên tệp trước khi ghi xuống thư mục đích
- **AND** client SHALL ghi kèm luồng `Zone.Identifier` (`ZoneId=3`) cho tệp vừa lưu trên Windows, hoặc thuộc tính `com.apple.quarantine` trên macOS

### Requirement: Safe One-Click Unsubscribe
`[MVP]` Hệ thống SHALL phân tích header `List-Unsubscribe` (RFC 2369) và `List-Unsubscribe-Post` (RFC 8058) để cung cấp tùy chọn hủy đăng ký bản tin an toàn, chỉ hiển thị trên các thư KHÔNG nằm trong `Junk` và không thất bại DMARC, và MUST chỉ thực thi khi có thao tác xác nhận tường minh từ người dùng (ưu tiên HTTPS POST `List-Unsubscribe=One-Click` không gửi cookie/credential, hoặc tạo bản nháp `mailto:` khi không hỗ trợ One-Click).

#### Scenario: Hủy đăng ký bản tin bằng RFC 8058 One-Click và vô hiệu hóa trên thư Junk
- **GIVEN** một bản tin hợp lệ trong `Inbox` có `List-Unsubscribe: <https://lists.example/unsub/123>` và `List-Unsubscribe-Post: List-Unsubscribe=One-Click`, và một thư spam trong `Junk` cũng chứa header tương tự
- **WHEN** người dùng mở từng thư và bấm xác nhận hủy đăng ký trên bản tin hợp lệ
- **THEN** với thư trong `Junk`, hệ thống MUST NOT kích hoạt tùy chọn One-Click Unsubscribe
- **AND** với bản tin hợp lệ trong `Inbox`, sau khi người dùng xác nhận, hệ thống SHALL gửi đúng một yêu cầu HTTPS `POST` với thân `List-Unsubscribe=One-Click` (không gửi cookie, không hạ cấp sang HTTP) và không tự động gọi khi mới mở thư
