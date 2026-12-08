# Email Threading Specification

## Purpose

Đặc tả thuật toán gom email thành các cuộc hội thoại nhất quán, ưu tiên định danh hội thoại từ phía máy chủ và sử dụng fallback Union-Find tuyến tính theo header RFC 5322 để chống gom nhầm các thư không liên quan.

## ADDED Requirements

### Requirement: Server-Provided Thread Identifier Priority
Khi máy chủ cung cấp định danh hội thoại (`JMAP threadId`, Gmail `X-GM-THRID`, hoặc Microsoft Graph `conversationId`), hệ thống SHALL ưu tiên sử dụng định danh đó để gom các thư thuộc cùng một tài khoản thành một cuộc hội thoại.

#### Scenario: Gom hội thoại theo JMAP threadId trên Stalwart
- **GIVEN** hai email trong cùng một tài khoản Stalwart có cùng giá trị `threadId` trả về từ JMAP
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** hai email SHALL được gom chung vào một cuộc hội thoại và sắp xếp theo thời gian tăng dần

### Requirement: Linear Union-Find Header Threading Fallback
Khi máy chủ không cung cấp định danh hội thoại (như IMAP tiêu chuẩn), hệ thống SHALL sử dụng thuật toán Union-Find tuyến tính gom các thư trong cùng tài khoản khi và chỉ khi chúng có cùng chủ đề đã chuẩn hóa (đã loại bỏ tiền tố `Re:`, `Fwd:`, `Fw:`) VÀ có liên kết qua `Message-ID`, `In-Reply-To` hoặc `References`.

#### Scenario: Gom chuỗi trả lời dù thiếu thư trung gian
- **GIVEN** email A (`Message-ID: <a@ex>`) và email C (`References: <a@ex> <b@ex>`) có cùng chủ đề `"Kế hoạch Q4"` nhưng email B chưa có trong hộp thư cục bộ
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** email A và email C SHALL vẫn được gom vào cùng một cuộc hội thoại thông qua tham chiếu chung `<a@ex>`

#### Scenario: Không gom nhầm hai thư tự động chỉ trùng tiêu đề
- **GIVEN** hai email thông báo hóa đơn từ hệ thống tự động đều có tiêu đề `"Hóa đơn thanh toán"` nhưng có `Message-ID` khác nhau và không có `In-Reply-To`/`References` liên kết nhau
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** hệ thống MUST giữ hai email là hai cuộc hội thoại tách biệt

### Requirement: Hostile Header Bounds Protection
Hệ thống SHALL áp đặt giới hạn cứng khi đọc header hội thoại nhằm ngăn chặn tấn công từ chối dịch vụ (DoS) hoặc vòng lặp vô hạn từ header độc hại.

#### Scenario: Email chứa chuỗi References cực dài hoặc tự tham chiếu vòng lặp
- **GIVEN** một email có 500 mục trong `References` và chứa chính `Message-ID` của nó trong `In-Reply-To`
- **WHEN** hệ thống lập chỉ mục hội thoại
- **THEN** hệ thống SHALL chỉ đọc tối đa 32 giá trị `References` gần nhất với độ dài mỗi ID không quá 998 byte
- **AND** hệ thống SHALL xử lý an toàn vòng lặp tự tham chiếu mà không bị treo hoặc panic
