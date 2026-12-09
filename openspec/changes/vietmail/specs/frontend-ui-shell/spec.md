# Frontend, CLI, and Desktop UI Shell Specification

## Purpose

Đặc tả hợp đồng giao tiếp giữa lõi Core (`EngineFacade`) và các lớp tiêu thụ ở L6/Apps gồm `vietmail-cli` headless (phục vụ kiểm thử tự động toàn tuyến không cần UI), tài liệu hợp đồng `Engine API`, và các yêu cầu trình bày tối thiểu của giao diện Desktop MVP (Reading Pane, Density, Sort, Conversation View, Rich Compose Editor với Link/Table/Pictures/Emoji, và tương thích bộ gõ tiếng Việt IME).

## ADDED Requirements

### Requirement: Headless Engine API Contract and Reference CLI
`[MVP]` Toàn bộ Core (L0–L5) SHALL phơi bày một hợp đồng bất đồng bộ duy nhất (`EngineFacade`) gồm các lệnh thay đổi trạng thái (`Command`), truy vấn chỉ đọc (`Query`), luồng sự kiện (`DomainEvent`), bảng năng lực tài khoản (`AccountCapabilities`) và mã lỗi chuẩn hóa không phụ thuộc ngôn ngữ (`ErrorCode`), đi kèm ứng dụng dòng lệnh headless (`vietmail-cli`) có thể thực thi và kiểm chứng toàn bộ luồng nghiệp vụ end-to-end mà không cần giao diện đồ họa.

#### Scenario: Chạy toàn bộ vòng đời email qua giao diện dòng lệnh headless
- **GIVEN** ứng dụng `vietmail-cli` nối đầy đủ Core (lõi điều phối, lưu trữ cục bộ, truyền tải mạng và adapter hệ điều hành) tới một máy chủ Stalwart hoặc stand-in server
- **WHEN** kỹ sư thực thi lần lượt các lệnh: thêm tài khoản, đồng bộ hộp thư, tìm kiếm không dấu, tạo bản nháp, gửi kèm hẹn giờ/hoàn tác, tạo bộ lọc Sieve và gắn hộp thư dùng chung
- **THEN** mọi thao tác SHALL hoàn tất thành công qua `EngineFacade` và trả kết quả JSON có cấu trúc chuẩn hóa
- **AND** mọi thao tác chỉ-Core MUST biên dịch và chạy kiểm thử thành công mà không kéo theo bất kỳ thư viện đồ họa nào

### Requirement: Desktop Presentation Layer Contract (Reading Pane, Density, Sort, Rich Editor, Vietnamese IME)
`[MVP]` Lớp giao diện Desktop SHALL giao tiếp duy nhất với Core qua `EngineFacade` và `DomainEvent`, hỗ trợ chuyển vị trí Reading Pane (Phải/Dưới/Tắt), mật độ hiển thị (Density), Conversation View, Sort (gồm ghim lên đầu), trình soạn thảo Rich Editor (Format/Attach/Link/Table/Pictures/Emoji/Signature/Templates/Spellcheck), bộ gõ tiếng Việt IME kèm fallback đồ họa cho VM/RDP, và hiển thị bắt buộc mọi cảnh báo bảo mật từ Core.

#### Scenario: Chuyển đổi bố cục hiển thị và soạn thư tiếng Việt có bảng và liên kết
- **GIVEN** người dùng mở ứng dụng Desktop ở chế độ `Reading Pane = Right` và `Density = Compact`
- **WHEN** người dùng chuyển sang `Reading Pane = Bottom`, mở khung soạn thư, gõ tiếng Việt bằng Telex/Unikey, chèn một bảng 2×2, một liên kết và một biểu tượng cảm xúc (Emoji)
- **THEN** khung soạn thảo SHALL nhận trọn vẹn ký tự tiếng Việt có dấu không mất chữ hoặc lặp dấu khi tổ hợp IME
- **AND** khi gửi ở chế độ rich text, nội dung bảng, liên kết và Emoji SHALL được chuyển thành `DraftContent` hợp lệ qua `EngineFacade`
- **AND** nếu máy tính chạy trong môi trường VM/RDP không có GPU tăng tốc, giao diện SHALL tự động rơi về backend kết xuất dự phòng mà không crash khi khởi động
