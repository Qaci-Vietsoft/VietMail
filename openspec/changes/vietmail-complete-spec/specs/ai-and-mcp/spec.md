# AI Assistant and MCP Gateway Specification

## Purpose

Đặc tả cổng Model Context Protocol (MCP) cho agent bên ngoài ở MVP và kiến trúc Plug-in AI (ở tầng engine hỗ trợ BYOK API key + mô hình chạy cục bộ Ollama/LM Studio; riêng Desktop Preview chỉ dùng điểm cuối chính thức theo từng tài khoản thư với luồng chính Gemini OAuth qua trình duyệt dùng dự án Google Cloud và tùy chọn BYOK cho OpenAI, Claude, Gemini) phục vụ tóm tắt chuỗi thư, dịch, viết lại theo giọng/người nhận (Beta) và gợi ý trả lời nhanh (GA), kèm nguyên tắc bảo mật tối thượng: **AI không bao giờ tự động gửi thư**.

## ADDED Requirements

### Requirement: Model Context Protocol (MCP) Gateway with Human-in-the-Loop Send Guard
`[MVP]` Hệ thống SHALL cung cấp một cổng MCP tiêu chuẩn (JSON-RPC) cho phép các agent bên ngoài (như Claude Desktop, Cursor hoặc công cụ dòng lệnh) đọc hộp thư, tìm kiếm, tóm tắt hội thoại và tạo/cập nhật bản nháp (`Draft`) trong phạm vi quyền người dùng cho phép; cổng MCP MUST NOT cung cấp công cụ gửi thư (`Send`) hoặc xóa vĩnh viễn thư và mọi bản nháp do agent tạo SHALL được gắn cờ nhận diện (`created_by_agent = true`) để người dùng tự kiểm tra và bấm gửi thủ công.

#### Scenario: Agent bên ngoài tạo bản nháp trả lời qua MCP nhưng không thể tự gửi
- **GIVEN** cổng MCP đang kết nối vào `EngineFacade` và một agent bên ngoài gọi công cụ `search_emails` rồi gọi `create_draft` để soạn thư trả lời
- **WHEN** agent hoàn tất tạo bản nháp và cố gắng gọi một thao tác gửi thư trực tiếp
- **THEN** bản nháp SHALL được lưu trong `Drafts` kèm cờ `created_by_agent = true` để người dùng xem lại trên giao diện
- **AND** hệ thống MUST từ chối mọi yêu cầu gửi thư tự động từ phía MCP (không tồn tại tool gửi và tầng kiểm soát chặn tuyệt đối)

### Requirement: Windows Preview AI availability
VietMail Desktop Preview SHALL quản lý độc lập một cấu hình AI cho từng tài khoản thư và tách đăng nhập Gmail khỏi liên kết tài khoản AI. Trong phạm vi Desktop Preview, ứng dụng SHALL chỉ kết nối tới điểm cuối chính thức của nhà cung cấp; ứng dụng MUST NOT gọi mô hình cục bộ (như Ollama/LM Studio) và MUST NOT gọi điểm cuối tùy chỉnh, kể cả khi hồ sơ cũ đã lưu cấu hình cục bộ hoặc điểm cuối tùy chỉnh kèm khóa API. Luồng liên kết chính SHALL là đăng nhập **Gemini** qua OAuth trình duyệt sử dụng bộ biến môi trường riêng `VIETMAIL_GEMINI_CLIENT_ID`, `VIETMAIL_GEMINI_CLIENT_SECRET` và `VIETMAIL_GEMINI_PROJECT`, yêu cầu một dự án **Google Cloud** đã bật **Generative Language API** cùng quyền hạn mức sử dụng (MUST NOT coi gói Gemini người tiêu dùng là đủ điều kiện). Khi liên kết, ứng dụng SHALL gửi một yêu cầu nhỏ để kiểm tra mô hình (không kèm nội dung thư) và cảnh báo rõ rằng yêu cầu kiểm tra cùng các lần gọi sau có thể phát sinh chi phí. Refresh token OAuth (và mọi API key BYOK) SHALL được lưu trong kho bí mật hệ điều hành; thao tác xóa/gỡ liên kết SHALL xóa thông tin xác thực này cục bộ trên máy. Do đăng nhập tài khoản ChatGPT cần phê duyệt đối tác (partner approval) và đăng nhập Claude cần máy chủ backend, Desktop Preview hiện SHALL chỉ cung cấp thêm tùy chọn **BYOK** (API key cá nhân) cho **OpenAI**, **Claude** và **Gemini** qua điểm cuối chính thức. Mọi thao tác AI đọc nội dung thư SHALL yêu cầu người dùng xác nhận tường minh trước khi gửi (nêu rõ nhà cung cấp và phần nội dung gửi, mặc định loại tệp đính kèm, chặn nội dung thư đã giải mã S/MIME hoặc OpenPGP, và chỉ tạo/chỉnh sửa bản nháp chứ MUST NOT tự động gửi thư). Quy tắc này ghi đè lựa chọn mô hình cục bộ, điểm cuối tùy chỉnh và hạn chế OAuth AI trong phạm vi Desktop Preview; các adapter bên dưới vẫn dành cho những ứng dụng khác sử dụng engine.

#### Scenario: Mở hồ sơ cũ có cấu hình cục bộ hoặc điểm cuối tùy chỉnh
- **GIVEN** hồ sơ cũ đã lưu cấu hình mô hình cục bộ (Ollama/LM Studio) hoặc điểm cuối tùy chỉnh (kể cả khi đã lưu kèm khóa API) cho một tài khoản thư
- **WHEN** người dùng mở hồ sơ bằng Desktop Preview và gọi một thao tác AI như `SuggestReplies`
- **THEN** ứng dụng SHALL giữ nguyên dữ liệu thư và cấu hình cũ mà không kết nối tới mô hình cục bộ hay điểm cuối tùy chỉnh
- **AND** thao tác AI trên cấu hình đó MUST bị từ chối với `CapabilityMissing` (`AiAssistant`)

#### Scenario: Liên kết Gemini qua OAuth trình duyệt và gỡ liên kết cục bộ
- **GIVEN** môi trường cung cấp đầy đủ `VIETMAIL_GEMINI_CLIENT_ID`, `VIETMAIL_GEMINI_CLIENT_SECRET` và `VIETMAIL_GEMINI_PROJECT` trỏ tới một dự án Google Cloud đã bật Generative Language API và có quyền hạn mức sử dụng (không phải gói người tiêu dùng)
- **WHEN** người dùng liên kết tài khoản Gemini qua trình duyệt cho một tài khoản thư cụ thể
- **THEN** ứng dụng SHALL kiểm tra mô hình bằng một yêu cầu nhỏ không kèm nội dung thư (thông báo có thể phát sinh chi phí) trước khi báo sẵn sàng và lưu refresh token trong kho bí mật hệ điều hành riêng cho tài khoản thư đó
- **AND** khi người dùng xóa/gỡ liên kết, ứng dụng SHALL xóa refresh token cục bộ khỏi kho bí mật hệ điều hành

#### Scenario: Tùy chọn BYOK chính thức và xác nhận tường minh cho thao tác đọc thư
- **GIVEN** đăng nhập ChatGPT cần phê duyệt đối tác và Claude cần máy chủ backend nên tài khoản thư sử dụng tùy chọn BYOK (OpenAI, Claude hoặc Gemini) hoặc Gemini OAuth trên điểm cuối chính thức
- **WHEN** người dùng kích hoạt một thao tác AI đọc nội dung thư
- **THEN** ứng dụng SHALL yêu cầu xác nhận tường minh về nhà cung cấp và phần nội dung sẽ gửi, mặc định loại tệp đính kèm, chặn thư đã giải mã S/MIME hoặc OpenPGP và chỉ trả kết quả ở dạng bản nháp (không tự động gửi)
- **AND** nếu cấu hình trỏ tới điểm cuối tùy chỉnh trên Desktop Preview, ứng dụng MUST từ chối kể cả khi có khóa API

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
