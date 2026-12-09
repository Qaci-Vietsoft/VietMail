# VietSoft Suite Integrations Specification

## Purpose

Đặc tả các tích hợp chặt chẽ giữa VietMail và hệ sinh thái VietSoft cùng nghiệp vụ Việt Nam: xử lý lời mời họp `.ics`/iMIP (RFC 6047) đồng bộ hai chiều sang `VietCalendar`, mở tệp Office đính kèm an toàn qua `VietWord`/`VietCell`/`VietSlide`/`VietPDF`, và nhận diện + kiểm tra hóa đơn điện tử XML chuẩn Thông tư 78 / Nghị định 123 ở giai đoạn GA.

## ADDED Requirements

### Requirement: Calendar Meeting Invitations (iMIP / .ics) and VietCalendar Synchronization
`[MVP]` Hệ thống SHALL phân tích an toàn `text/calendar` và tệp `.ics` theo RFC 5545 / iMIP RFC 6047 (tối đa 1 MiB, ≤ 50 sự kiện), cho phép phản hồi `Accept`/`Decline`/`Tentative` (gửi iMIP `METHOD:REPLY` và đồng bộ sang `VietCalendar`), và MUST đặt lời mời từ người lạ ở trạng thái chờ duyệt (không tự động thêm vào lịch).

#### Scenario: Nhận lời mời họp từ đồng nghiệp và chấp nhận đồng bộ sang VietCalendar
- **GIVEN** người dùng nhận một email chứa phần `text/calendar; method=REQUEST` hợp lệ mời họp `"Họp Sprint 12"` lúc `14:00–15:00 ICT` từ đồng nghiệp đã biết
- **WHEN** người dùng mở thư và bấm `Accept`
- **THEN** hệ thống SHALL trích xuất đầy đủ thông tin cuộc họp, gửi thư phản hồi iMIP `METHOD:REPLY` (`PARTSTAT=ACCEPTED`) tới người tổ chức qua Outbox
- **AND** hệ thống SHALL chuyển sự kiện đã chấp nhận sang `VietCalendar` qua cổng `CalendarBridge` để hiển thị trên lịch người dùng

#### Scenario: Chặn tự động thêm vào lịch đối với lời mời từ người lạ hoặc tệp .ics độc hại
- **GIVEN** một email từ người gửi chưa từng liên hệ chứa lời mời họp `.ics` (hoặc tệp `.ics` vượt quá 1 MiB / sai cú pháp)
- **WHEN** hệ thống xử lý email đến
- **THEN** đối với lời mời hợp lệ từ người lạ, hệ thống MUST giữ trạng thái `PendingApproval` và MUST NOT tự động chèn sự kiện vào `VietCalendar` khi chưa có thao tác chấp nhận của người dùng
- **AND** đối với tệp `.ics` vượt ngưỡng hoặc hỏng định dạng, hệ thống SHALL bỏ qua an toàn mà không panic hay làm lỗi hiển thị email

### Requirement: Safe Office Attachment Hand-Off to VietSoft Suite Applications
`[MVP]` Hệ thống SHALL cho phép mở trực tiếp các tệp văn phòng an toàn đính kèm trong email bằng các ứng dụng tương ứng trong bộ VietSoft (`.docx`/`.odt` → `VietWord`, `.xlsx`/`.ods` → `VietCell`, `.pptx`/`.odp` → `VietSlide`, `.pdf` → `VietPDF`) sau khi vượt qua bước kiểm tra tệp nguy hiểm (chặn macro `.docm`/`.xlsm`/`.pptm` và sai magic bytes) và MUST ghi kèm dấu nguồn tải xuống của hệ điều hành (chi tiết ở `spam-phishing-defense`) vào bản sao trên đĩa trước khi chuyển sang ứng dụng đích.

#### Scenario: Mở tệp báo cáo PDF và DOCX bằng VietPDF và VietWord kèm dấu nguồn tải xuống
- **GIVEN** một email đính kèm tệp `hop_dong.docx` (magic bytes ZIP hợp lệ, không chứa macro) và tệp `huong_dan.pdf` (magic bytes `%PDF-`)
- **WHEN** người dùng chọn mở tệp từ giao diện email
- **THEN** hệ thống SHALL xác minh tệp vượt qua bộ lọc an toàn, ghi tệp ra thư mục tạm cách ly với tên đã làm sạch và dấu nguồn tải xuống của hệ điều hành (`Zone.Identifier` `ZoneId=3` trên Windows, `com.apple.quarantine` trên macOS), rồi bàn giao tới `VietWord` / `VietPDF` qua cổng `SuiteAppLauncher`
- **AND** nếu ứng dụng VietSoft đích chưa được cài đặt, hệ thống SHALL trả về trạng thái `CapabilityMissing` có cấu trúc thay vì thực thi tệp tùy tiện qua shell

### Requirement: Vietnamese Electronic Invoice (XML) Detection and Structured Preview
`[GA]` Hệ thống SHALL nhận diện tệp hóa đơn điện tử XML chuẩn Việt Nam (Thông tư 78 / Nghị định 123, ≤ 2 MiB, parser tắt hoàn toàn DTD/external entity chống XXE), trích xuất thông tin nghiệp vụ chính (ký hiệu, số hóa đơn, ngày lập, MST người bán/mua, tổng tiền, mã CQT, trạng thái chữ ký số `<DSCKS>`) và hỗ trợ xuất bảng kê tổng hợp.

#### Scenario: Phân tích hóa đơn điện tử XML hợp lệ và chống tấn công XXE
- **GIVEN** một email đính kèm tệp `HD_0001234.xml` đúng chuẩn `<HDon><DLHDon>` theo Thông tư 78 và một email khác đính kèm tệp XML có khai báo `<!DOCTYPE foo [<!ENTITY xxe SYSTEM "file:///C:/Windows/win.ini">]>`
- **WHEN** hệ thống phân tích tệp XML đính kèm
- **THEN** với hóa đơn hợp lệ, hệ thống SHALL trả về `EInvoiceSummary` chứa chính xác số hóa đơn, ngày lập, MST người bán/mua, tổng tiền và cờ hiện diện chữ ký số XML
- **AND** với tệp chứa `DOCTYPE`/`ENTITY`, hệ thống MUST từ chối xử lý DTD/external entity và MUST NOT đọc bất kỳ tệp cục bộ hay mở kết nối mạng nào
