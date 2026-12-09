# Email Threading Specification

## Purpose

Đặc tả thuật toán gom email thành cuộc hội thoại nhất quán, cơ chế bảo vệ chống header độc hại, giao diện truy vấn và sắp xếp danh sách hội thoại, cùng phân loại Hộp thư Ưu tiên / Khác (`Focused Inbox`) ở giai đoạn GA.

## ADDED Requirements

### Requirement: Server-Provided Thread Identifier Priority
`[MVP]` Khi máy chủ cung cấp định danh hội thoại (`JMAP threadId` hoặc Gmail `X-GM-THRID`), hệ thống SHALL ưu tiên sử dụng định danh đó để gom các thư thuộc cùng một tài khoản thành một cuộc hội thoại.

#### Scenario: Gom hội thoại theo JMAP threadId trên Stalwart
- **GIVEN** hai email trong cùng một tài khoản Stalwart có cùng giá trị `threadId` trả về từ JMAP
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** hai email SHALL được gom chung vào một cuộc hội thoại và sắp xếp theo thời gian tăng dần

### Requirement: Linear Union-Find Header Threading Fallback
`[MVP]` Khi máy chủ không cung cấp định danh hội thoại (như IMAP tiêu chuẩn), hệ thống SHALL sử dụng thuật toán Union-Find tuyến tính gom các thư trong cùng tài khoản khi và chỉ khi chúng có cùng chủ đề đã chuẩn hóa (đã loại bỏ tiền tố `Re:`, `Fwd:`, `Fw:`) VÀ có liên kết qua `Message-ID`, `In-Reply-To` hoặc `References`.

#### Scenario: Gom chuỗi trả lời dù thiếu thư trung gian
- **GIVEN** email A (`Message-ID: <a@ex>`) và email C (`References: <a@ex> <b@ex>`) có cùng chủ đề `"Kế hoạch Q4"` nhưng email B chưa có trong hộp thư cục bộ
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** email A và email C SHALL vẫn được gom vào cùng một cuộc hội thoại thông qua tham chiếu chung `<a@ex>`

#### Scenario: Không gom nhầm hai thư tự động chỉ trùng tiêu đề
- **GIVEN** hai email thông báo hóa đơn từ hệ thống tự động đều có tiêu đề `"Hóa đơn thanh toán"` nhưng có `Message-ID` khác nhau và không có `In-Reply-To`/`References` liên kết nhau
- **WHEN** hệ thống xây dựng chỉ mục hội thoại
- **THEN** hệ thống MUST giữ hai email là hai cuộc hội thoại tách biệt

### Requirement: Hostile Header Bounds Protection
`[MVP]` Hệ thống SHALL áp đặt giới hạn cứng khi đọc header hội thoại nhằm ngăn chặn tấn công từ chối dịch vụ (DoS) hoặc vòng lặp vô hạn từ header độc hại.

#### Scenario: Email chứa chuỗi References cực dài hoặc tự tham chiếu vòng lặp
- **GIVEN** một email có 500 mục trong `References` và chứa chính `Message-ID` của nó trong `In-Reply-To`
- **WHEN** hệ thống lập chỉ mục hội thoại
- **THEN** hệ thống SHALL chỉ đọc tối đa 32 giá trị `References` gần nhất với độ dài mỗi ID không quá 998 byte
- **AND** hệ thống SHALL xử lý an toàn vòng lặp tự tham chiếu mà không bị treo hoặc panic

### Requirement: Conversation Querying, Sorting, and Focused Inbox Classification
`[MVP/GA]` Hệ thống SHALL cung cấp truy vấn danh sách thư mục theo chế độ hội thoại (trả về số lượng thư trong chuỗi, danh sách người tham gia, số thư chưa đọc, trạng thái ghim/cờ, trích đoạn mới nhất) kèm tùy chọn sắp xếp theo thời gian (mới nhất/cũ nhất), người gửi, tiêu đề và ưu tiên thư đã ghim lên đầu `[MVP]`; ở giai đoạn GA, hệ thống SHALL hỗ trợ phân loại cục bộ **Ưu tiên (`Focused`) / Khác (`Other`)** cho `Inbox` kèm khả năng người dùng ghi đè theo người gửi `[GA]`.

#### Scenario: Truy vấn hộp thư đến ở chế độ hội thoại với thư đã ghim
- **GIVEN** thư mục `Inbox` có 1 hội thoại gồm 3 thư nhận hôm nay và 1 hội thoại nhận từ tuần trước nhưng có thư được gắn cờ `vm-pinned`
- **WHEN** lớp giao diện truy vấn danh sách hội thoại với `pinned_first = true` và `sort = DateDesc`
- **THEN** hệ thống SHALL trả về hội thoại được ghim ở vị trí đầu tiên, tiếp theo là hội thoại mới nhất, kèm tổng số thư và số thư chưa đọc chính xác cho từng hội thoại

#### Scenario: Phân loại hộp thư Ưu tiên và Khác kèm ghi đè người gửi [GA]
- **GIVEN** `Inbox` có một email trao đổi trực tiếp từ đồng nghiệp từng nhận phản hồi từ người dùng và một bản tin quảng cáo chứa header `List-Unsubscribe` và `Precedence: bulk`
- **WHEN** hệ thống phân loại `Focused / Other`
- **THEN** email từ đồng nghiệp SHALL được xếp vào `Focused` và bản tin quảng cáo SHALL được xếp vào `Other`
- **AND** khi người dùng chọn *"Luôn chuyển người gửi này sang Ưu tiên"*, mọi thư hiện tại và tương lai từ người gửi đó SHALL nằm ở `Focused`
