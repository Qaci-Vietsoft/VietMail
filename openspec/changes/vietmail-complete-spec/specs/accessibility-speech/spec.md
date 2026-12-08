# Accessibility and OS Speech Specification

## Purpose

Đặc tả các tính năng trợ năng giọng nói sử dụng trực tiếp công cụ gốc của hệ điều hành (không phụ thuộc dịch vụ đám mây bên thứ ba): nhập liệu bằng giọng nói (`Dictate`) trong màn hình soạn thư và đọc to nội dung email kèm chế độ đọc tập trung (`Read Aloud` / `Immersive Reader`) ở giai đoạn Beta.

## ADDED Requirements

### Requirement: OS-Native Vietnamese Dictation in Compose
`[Beta]` Hệ thống SHALL hỗ trợ nhập văn bản bằng giọng nói (`Dictate`) vào trường tiêu đề hoặc nội dung bản nháp thông qua bộ nhận dạng giọng nói gốc của hệ điều hành (ưu tiên gói ngôn ngữ `vi-VN`), cho phép bắt đầu/tạm dừng/dừng đọc trực tiếp và báo trạng thái rõ ràng khi hệ điều hành chưa cài gói giọng nói hoặc bị từ chối quyền micro.

#### Scenario: Bật Dictate nhập tiếng Việt và xử lý khi thiếu gói ngôn ngữ hệ điều hành
- **GIVEN** người dùng đang ở khung soạn thư và kích hoạt chế độ `Dictate`
- **WHEN** hệ điều hành có sẵn bộ nhận dạng giọng nói `vi-VN` và trả về chuỗi văn bản nhận dạng (tạm thời và hoàn chỉnh)
- **THEN** hệ thống SHALL chèn văn bản nhận dạng vào đúng vị trí con trỏ trong bản nháp mà không ghi đè mất phần đã viết
- **AND** nếu hệ điều hành chưa cài gói ngôn ngữ hoặc bị từ chối quyền micro, hệ thống SHALL trả về lỗi `CapabilityMissing` / `PermissionDenied` có cấu trúc thay vì treo ứng dụng

### Requirement: OS-Native Read Aloud and Immersive Reader
`[Beta]` Hệ thống SHALL hỗ trợ chế độ đọc tập trung (`Immersive Reader` — hiển thị văn bản sạch, cỡ chữ và khoảng cách dòng tùy chỉnh, không yếu tố gây nhiễu) kết hợp đọc to nội dung email (`Read Aloud`) bằng bộ tổng hợp giọng nói gốc của hệ điều hành (hỗ trợ giọng tiếng Việt `vi-VN`, điều chỉnh tốc độ đọc 0.5x–2.0x, tạm dừng/tiếp tục/dừng), sử dụng cùng văn bản sạch trích xuất từ display blocks đã làm sạch.

#### Scenario: Đọc to email tiếng Việt ở chế độ đọc tập trung
- **GIVEN** người dùng mở một email HTML tiếng Việt (chứa cả script bị loại bỏ và đoạn văn bản sạch) và bật `Read Aloud` ở tốc độ `1.25x`
- **WHEN** bộ tổng hợp giọng nói của hệ điều hành bắt đầu đọc
- **THEN** hệ thống SHALL chỉ truyền văn bản sạch từ cây display blocks sang cổng `SpeechEngine` với tốc độ `1.25x` và hỗ trợ thao tác tạm dừng/dừng tức thì
- **AND** nội dung script/CSS ẩn trong HTML gốc MUST NOT bị đọc ra
