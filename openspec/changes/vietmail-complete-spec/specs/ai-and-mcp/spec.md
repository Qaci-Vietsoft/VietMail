# AI Assistant and MCP Gateway Specification

## Purpose

Đặc tả cổng Model Context Protocol (MCP) cho agent bên ngoài ở MVP và kiến trúc Plug-in AI (BYOK API key + mô hình chạy cục bộ Ollama/LM Studio, tuân thủ ADR-0012 không đăng nhập OAuth bằng tài khoản AI) phục vụ tóm tắt chuỗi thư, dịch, viết lại theo giọng/người nhận (Beta) và gợi ý trả lời nhanh (GA), kèm nguyên tắc bảo mật tối thượng: **AI không bao giờ tự động gửi thư**.

## ADDED Requirements

### Requirement: Model Context Protocol (MCP) Gateway with Human-in-the-Loop Send Guard
`[MVP]` Hệ thống SHALL cung cấp một cổng MCP tiêu chuẩn (JSON-RPC) cho phép các agent bên ngoài (như Claude Desktop, Cursor hoặc công cụ dòng lệnh) đọc hộp thư, tìm kiếm, tóm tắt hội thoại và tạo/cập nhật bản nháp (`Draft`) trong phạm vi quyền người dùng cho phép; cổng MCP MUST NOT cung cấp công cụ gửi thư (`Send`) hoặc xóa vĩnh viễn thư và mọi bản nháp do agent tạo SHALL được gắn cờ nhận diện (`created_by_agent = true`) để người dùng tự kiểm tra và bấm gửi thủ công.

#### Scenario: Agent bên ngoài tạo bản nháp trả lời qua MCP nhưng không thể tự gửi
- **GIVEN** cổng MCP đang kết nối vào `EngineFacade` và một agent bên ngoài gọi công cụ `search_emails` rồi gọi `create_draft` để soạn thư trả lời
- **WHEN** agent hoàn tất tạo bản nháp và cố gắng gọi một thao tác gửi thư trực tiếp
- **THEN** bản nháp SHALL được lưu trong `Drafts` kèm cờ `created_by_agent = true` để người dùng xem lại trên giao diện
- **AND** hệ thống MUST từ chối mọi yêu cầu gửi thư tự động từ phía MCP (không tồn tại tool gửi và tầng kiểm soát chặn tuyệt đối)

### Requirement: Pluggable AI Provider Architecture (BYOK and Local Models Only)
`[Beta]` Hệ thống SHALL hỗ trợ cấu hình Plug-in AI thông qua 2 hình thức: (1) người dùng tự cung cấp API key (**BYOK** cho các nhà cung cấp như Claude, OpenAI, Gemini, với API key lưu an toàn trong kho bí mật hệ điều hành), hoặc (2) kết nối mô hình chạy cục bộ trên máy (`127.0.0.1` như Ollama, LM Studio); hệ thống MUST NOT cung cấp luồng đăng nhập OAuth bằng tài khoản dịch vụ AI (ADR-0012).

#### Scenario: Cấu hình mô hình cục bộ Ollama hoặc API key BYOK an toàn
- **GIVEN** người dùng chọn cấu hình Plug-in AI bằng API key cá nhân hoặc endpoint Ollama tại `http://127.0.0.1:11434`
- **WHEN** người dùng lưu cấu hình AI
- **THEN** API key BYOK SHALL được lưu trong kho bí mật hệ điều hành (không ghi bản rõ ra file cấu hình hay log) và mọi gọi API cloud MUST dùng HTTPS
- **AND** nếu cấu hình endpoint cục bộ không phải địa chỉ loopback (`127.0.0.1`/`::1`) dưới HTTP không mã hóa, hệ thống MUST từ chối kết nối

### Requirement: AI Thread Summarization, Translation, and Tone-Aware Rewriting
`[Beta]` Khi Plug-in AI được bật, hệ thống SHALL hỗ trợ (1) tóm tắt chuỗi hội thoại dài thành các ý chính/hành động cần làm, (2) dịch nội dung email sang ngôn ngữ đích (mặc định tiếng Việt/Anh), và (3) viết lại bản nháp theo giọng điệu và đối tượng người nhận (ví dụ: trang trọng gửi giảng viên/khách hàng, ngắn gọn nội bộ); hệ thống MUST NOT gửi nội dung bản rõ của email đã giải mã S/MIME hoặc OpenPGP ra nhà cung cấp AI cloud, và kết quả viết lại chỉ được đưa vào bản nháp để người dùng duyệt.

#### Scenario: Tóm tắt hội thoại thông thường và chặn rò rỉ email mã hóa ra AI cloud
- **GIVEN** người dùng bật Plug-in AI dùng BYOK cloud, mở một hội thoại thông thường gồm 6 thư và một email khác đã được giải mã S/MIME
- **WHEN** người dùng bấm tóm tắt trên từng thư
- **THEN** với hội thoại thông thường, hệ thống SHALL chỉ truyền văn bản sạch (đã loại bỏ HTML/script) trong ranh giới dữ liệu không tin cậy và trả về bản tóm tắt tiếng Việt
- **AND** với email đã giải mã S/MIME, hệ thống MUST chặn gửi nội dung ra BYOK cloud và trả mã lỗi `EncryptedContentBlockedForCloudAi`

### Requirement: AI Smart Reply Suggestions
`[GA]` Khi Plug-in AI được bật, hệ thống SHALL tạo tối đa 3 gợi ý câu trả lời ngắn phù hợp với ngữ cảnh email đang đọc (tôn trọng xưng hô tiếng Việt); khi người dùng chọn một gợi ý, hệ thống SHALL chỉ mở bản nháp (`Draft`) điền sẵn nội dung gợi ý và MUST NOT tự động gửi thư.

#### Scenario: Chọn một gợi ý trả lời nhanh mở ra bản nháp để người dùng kiểm tra
- **GIVEN** người dùng mở một email hỏi lịch họp vào thứ Năm và Plug-in AI trả về 3 gợi ý trả lời nhanh
- **WHEN** người dùng chọn gợi ý *"Dạ vâng, em xác nhận tham gia lúc 14h thứ Năm ạ."*
- **THEN** hệ thống SHALL tạo một bản nháp `Reply` với nội dung đó ở trạng thái chỉnh sửa
- **AND** thư MUST NOT được đưa vào Outbox cho tới khi người dùng chủ động kích hoạt lệnh Gửi
