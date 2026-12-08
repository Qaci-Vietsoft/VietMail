# Multi-Account Specification

## Purpose

Đặc tả khả năng thêm, phát hiện năng lực tài khoản (`AccountCapabilities`), cấu hình tự động, đồng bộ độc lập và quản lý bảo mật thông tin đăng nhập cho nhiều tài khoản email trên cùng một ứng dụng (Stalwart JMAP, Gmail XOAUTH2, Outlook/M365 XOAUTH2 và các máy chủ IMAP/SMTP tiêu chuẩn).

## ADDED Requirements

### Requirement: Multi-Provider Account Isolation and Capability Discovery
Hệ thống SHALL cho phép người dùng thêm và sử dụng đồng thời nhiều tài khoản email thuộc các nhà cung cấp khác nhau (Stalwart qua JMAP, Gmail qua OAuth 2.0 XOAUTH2, Outlook/M365 qua OAuth 2.0 XOAUTH2, và máy chủ IMAP/SMTP tiêu chuẩn) với không gian dữ liệu tách biệt và bảng năng lực `AccountCapabilities` (hỗ trợ Sieve, hẹn giờ gửi server và giới hạn thời gian tối đa, Shared Mailbox, mô hình nhãn, server threading, cơ chế push) được dò động từ máy chủ.

#### Scenario: Thêm đồng thời tài khoản Stalwart và Gmail
- **GIVEN** ứng dụng đã có một tài khoản Stalwart hoạt động qua JMAP
- **WHEN** người dùng thêm tài khoản Gmail mới và hoàn tất xác thực
- **THEN** hệ thống SHALL tạo cây thư mục, trạng thái đồng bộ, `AccountCapabilities` và bộ đếm chưa đọc riêng cho từng tài khoản
- **AND** lỗi mạng hoặc lỗi xác thực của một tài khoản MUST NOT làm gián đoạn quá trình đồng bộ của tài khoản còn lại

#### Scenario: Tenant Microsoft 365 tắt SMTP AUTH
- **GIVEN** người dùng thêm tài khoản Outlook/M365 bằng OAuth 2.0 + PKCE trên một tenant đã tắt SMTP AUTH
- **WHEN** hệ thống gửi thư qua SMTP XOAUTH2 và máy chủ trả lỗi SMTP `5.7.139` (Authentication unsuccessful / SmtpClientAuthentication is disabled)
- **THEN** hệ thống SHALL giữ nguyên thư trong Outbox ở trạng thái chờ xử lý và trả về mã lỗi có cấu trúc `SmtpAuthDisabledByTenant` thay vì lặp lại vô hạn

### Requirement: OAuth 2.0 with PKCE Authentication
Đối với tài khoản Gmail và Outlook/M365, hệ thống SHALL thực hiện đăng nhập thông qua luồng OAuth 2.0 kết hợp PKCE (RFC 7636) qua trình duyệt hệ thống và MUST NOT yêu cầu người dùng nhập trực tiếp mật khẩu tài khoản Google/Microsoft vào ứng dụng.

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
Đối với tài khoản IMAP/SMTP tùy chỉnh, hệ thống SHALL hỗ trợ tự động dò thông số máy chủ thông qua bản ghi DNS SRV theo RFC 6186 (`_imaps._tcp`, `_submissions._tcp`) trước khi yêu cầu nhập tay.

#### Scenario: Tự động phát hiện máy chủ qua bản ghi DNS SRV
- **GIVEN** người dùng nhập địa chỉ `user@company.example` có xuất bản bản ghi `_imaps._tcp.company.example` và `_submissions._tcp.company.example`
- **WHEN** hệ thống thực hiện bước cấu hình tự động
- **THEN** hệ thống SHALL trả về hostname, cổng và chế độ TLS tương ứng để người dùng xác nhận
- **AND** nếu không có bản ghi SRV hợp lệ, hệ thống SHALL trả về trạng thái yêu cầu nhập cấu hình thủ công

### Requirement: Secure Credential Storage in OS Secret Store
Hệ thống SHALL lưu trữ thông tin nhạy cảm (mật khẩu tài khoản, refresh token hoặc master key 32-byte dùng mã hóa tập token cục bộ bằng AEAD) trong kho bí mật hệ điều hành (Windows Credential Manager) và MUST NOT ghi mật khẩu hay token bản rõ ra file cấu hình, file mailbox hoặc file log.

#### Scenario: Lưu và khôi phục phiên đăng nhập an toàn vượt qua giới hạn kích thước Windows
- **GIVEN** người dùng hoàn tất đăng nhập OAuth nhận được bộ token vượt ngưỡng kích thước ~2.5 KiB của Windows Credential Manager
- **WHEN** hệ thống lưu trạng thái đăng nhập để nhớ cho lần mở sau
- **THEN** hệ thống SHALL lưu refresh token gọn hoặc master key 32-byte trong Windows Credential Manager (và mã hóa phần dư bằng AES-256-GCM nếu cần)
- **AND** access token chỉ được giữ trong bộ nhớ RAM và MUST NOT xuất hiện trong bất kỳ file log hay file mailbox nào

#### Scenario: Gỡ bỏ tài khoản khỏi ứng dụng
- **GIVEN** người dùng xóa một tài khoản đã cấu hình
- **WHEN** thao tác xóa tài khoản hoàn tất
- **THEN** hệ thống SHALL xóa toàn bộ thông tin xác thực của tài khoản đó khỏi kho bí mật hệ điều hành và RAM, đồng thời dọn dữ liệu cục bộ thuộc tài khoản đó theo tùy chọn xóa dữ liệu
