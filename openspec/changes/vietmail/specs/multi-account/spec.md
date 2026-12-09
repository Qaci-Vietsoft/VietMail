# Multi-Account Specification

## Purpose

Đặc tả khả năng thêm, phát hiện năng lực tài khoản (`AccountCapabilities`), cấu hình tự động, đồng bộ độc lập, quản lý bảo mật thông tin đăng nhập cho nhiều tài khoản email (Stalwart/VietSoft, Gmail, Outlook/M365, email trường học/IMAP+SMTP tiêu chuẩn), và thiết lập trả lời tự động khi vắng mặt (`Automatic Replies`) trên tài khoản hỗ trợ Sieve.

## ADDED Requirements

### Requirement: Multi-Provider Account Isolation and Capability Discovery
`[MVP]` Hệ thống SHALL cho phép thêm và sử dụng đồng thời nhiều tài khoản cách ly (Stalwart JMAP, Gmail XOAUTH2, Outlook/M365 XOAUTH2, email trường học/IMAP+SMTP) với dữ liệu tách biệt và bảng năng lực `AccountCapabilities` (Sieve, vacation, hẹn giờ server, Shared Mailbox, mô hình nhãn, server threading, push, upload cloud) được dò động từ máy chủ.

#### Scenario: Thêm đồng thời tài khoản Stalwart và Gmail
- **GIVEN** ứng dụng đã có một tài khoản Stalwart hoạt động qua JMAP
- **WHEN** người dùng thêm tài khoản Gmail mới và hoàn tất xác thực
- **THEN** hệ thống SHALL tạo cây thư mục, trạng thái đồng bộ, `AccountCapabilities` và bộ đếm chưa đọc riêng cho từng tài khoản
- **AND** lỗi mạng hoặc lỗi xác thực của một tài khoản MUST NOT làm gián đoạn quá trình đồng bộ của tài khoản còn lại

#### Scenario: Tenant Microsoft 365 tắt SMTP AUTH
- **GIVEN** người dùng thêm tài khoản Outlook/M365 bằng OAuth 2.0 + PKCE trên một tenant đã tắt SMTP AUTH
- **WHEN** hệ thống gửi thư qua SMTP XOAUTH2 và máy chủ trả lỗi SMTP `5.7.139`
- **THEN** hệ thống SHALL giữ nguyên thư trong Outbox ở trạng thái chờ xử lý và trả về mã lỗi có cấu trúc `SmtpAuthDisabledByTenant` thay vì lặp lại vô hạn

### Requirement: OAuth 2.0 with PKCE Authentication
`[MVP]` Đối với tài khoản Gmail và Outlook/M365, hệ thống SHALL thực hiện đăng nhập thông qua luồng OAuth 2.0 kết hợp PKCE (RFC 7636) qua trình duyệt hệ thống và MUST NOT yêu cầu người dùng nhập trực tiếp mật khẩu tài khoản Google/Microsoft vào ứng dụng.

#### Scenario: Đăng nhập tài khoản Gmail bằng OAuth 2.0 + PKCE
- **GIVEN** người dùng chọn thêm tài khoản Gmail
- **WHEN** hệ thống khởi tạo phiên đăng nhập với `code_verifier`, `code_challenge` (S256) và `state` ngẫu nhiên qua loopback redirect (`127.0.0.1`), và người dùng chấp thuận trên trình duyệt
- **THEN** hệ thống SHALL xác minh `state`, đổi authorization code lấy access token và refresh token
- **AND** hệ thống SHALL xác thực kết nối IMAP/SMTP bằng cơ chế `XOAUTH2`

#### Scenario: Tự động làm mới access token khi hết hạn
- **GIVEN** access token trong RAM của tài khoản OAuth đã hết hạn
- **WHEN** phiên đồng bộ định kỳ hoặc thao tác gửi thư bắt đầu
- **THEN** hệ thống SHALL dùng refresh token để xin access token mới một cách trong suốt
- **AND** nếu refresh token bị thu hồi, hệ thống SHALL dừng tự động thử lại và phát sự kiện yêu cầu đăng nhập lại (`AuthRequired`)

### Requirement: Automatic Server Discovery via DNS SRV
`[MVP]` Đối với tài khoản IMAP/SMTP tùy chỉnh (như email trường học hoặc doanh nghiệp), hệ thống SHALL hỗ trợ tự động dò thông số máy chủ thông qua bản ghi DNS SRV theo RFC 6186 (`_imaps._tcp`, `_submissions._tcp`) trước khi yêu cầu nhập tay.

#### Scenario: Tự động phát hiện máy chủ qua bản ghi DNS SRV
- **GIVEN** người dùng nhập địa chỉ `sv@university.edu.vn` có xuất bản bản ghi `_imaps._tcp.university.edu.vn` và `_submissions._tcp.university.edu.vn`
- **WHEN** hệ thống thực hiện bước cấu hình tự động
- **THEN** hệ thống SHALL trả về hostname, cổng và chế độ TLS tương ứng để người dùng xác nhận
- **AND** nếu không có bản ghi SRV hợp lệ, hệ thống SHALL trả về trạng thái yêu cầu nhập cấu hình thủ công

### Requirement: Secure Credential Storage in OS Secret Store
`[MVP]` Hệ thống SHALL lưu trữ thông tin nhạy cảm (mật khẩu tài khoản, refresh token hoặc master key 32-byte dùng mã hóa tập token cục bộ bằng AEAD) trong kho bí mật hệ điều hành và MUST NOT ghi mật khẩu hay token bản rõ ra file cấu hình, file mailbox hoặc file log.

#### Scenario: Lưu và khôi phục phiên đăng nhập an toàn vượt qua giới hạn kích thước kho OS
- **GIVEN** người dùng hoàn tất đăng nhập OAuth nhận được bộ token vượt ngưỡng kích thước ~2.5 KiB của kho bí mật hệ điều hành
- **WHEN** hệ thống lưu trạng thái đăng nhập để nhớ cho lần mở sau
- **THEN** hệ thống SHALL lưu refresh token gọn hoặc master key 32-byte trong kho bí mật hệ điều hành (và mã hóa phần dư bằng AEAD nếu cần)
- **AND** access token chỉ được giữ trong bộ nhớ RAM và MUST NOT xuất hiện trong bất kỳ file log hay file mailbox nào

#### Scenario: Gỡ bỏ tài khoản khỏi ứng dụng
- **GIVEN** người dùng xóa một tài khoản đã cấu hình
- **WHEN** thao tác xóa tài khoản hoàn tất
- **THEN** hệ thống SHALL xóa toàn bộ thông tin xác thực của tài khoản đó khỏi kho bí mật hệ điều hành và RAM, đồng thời dọn dữ liệu cục bộ thuộc tài khoản đó theo tùy chọn xóa dữ liệu

### Requirement: Automatic Replies (Out-of-Office) via Server Sieve Vacation
`[Beta]` Đối với tài khoản hỗ trợ Sieve vacation (`capabilities.vacation_sieve == true`, như tài khoản VietSoft/Stalwart), hệ thống SHALL cho phép bật/tắt và cấu hình trả lời tự động khi vắng mặt gồm tiêu đề, nội dung phản hồi, khoảng thời gian hiệu lực (`start_at` đến `end_at`), chu kỳ lặp lại tối thiểu (`days`, mặc định ≥ 1 ngày) và tùy chọn chỉ trả lời người gửi nội bộ; kịch bản vacation MUST được quản lý tách biệt qua `include` (RFC 6609) để không ghi đè bộ lọc thư của người dùng.

#### Scenario: Bật lịch trả lời tự động nghỉ phép trên tài khoản Stalwart
- **GIVEN** tài khoản Stalwart đang có sẵn bộ lọc thư `vietmail-rules.sieve` và người dùng cấu hình trả lời tự động từ `2026-12-20` đến `2026-12-25` chỉ áp dụng cho tên miền tổ chức
- **WHEN** người dùng lưu cấu hình trả lời tự động
- **THEN** hệ thống SHALL sinh kịch bản Sieve `vacation` (RFC 5230) kết hợp điều kiện thời gian `date` (RFC 5260) trong script riêng và tích hợp qua `include` (RFC 6609) mà MUST NOT làm mất hay tắt bộ lọc thư hiện có
- **AND** trên tài khoản không hỗ trợ `vacation_sieve`, hệ thống SHALL trả về mã lỗi `CapabilityMissing` thay vì tự động trả lời vòng lặp từ client
