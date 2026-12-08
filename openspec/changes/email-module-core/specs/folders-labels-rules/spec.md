# Folders, Labels, and Rules Specification

## Purpose

Đặc tả quản lý cây thư mục, hệ thống nhãn/từ khóa trên JMAP/IMAP/Gmail, và bộ lọc thư tự động chạy trên server Stalwart bằng Sieve kết hợp bộ lọc cục bộ ở client cho các tài khoản ngoài.

## ADDED Requirements

### Requirement: Folder Hierarchy and Two-Way Synchronization
Hệ thống SHALL hỗ trợ hiển thị, tạo, đổi tên, di chuyển và xóa thư mục (Mailbox) đồng bộ hai chiều với máy chủ theo chuẩn JMAP Mailbox và IMAP4rev1 (RFC 6154 Special-Use, RFC 6851 MOVE).

#### Scenario: Di chuyển email giữa hai thư mục trên Stalwart JMAP
- **GIVEN** một email đang nằm trong thư mục `Inbox` trên tài khoản Stalwart
- **WHEN** người dùng di chuyển email đó sang thư mục `Dự án`
- **THEN** hệ thống SHALL gửi cập nhật patch chỉ thay đổi `mailboxIds` nguồn và đích (`mailboxIds/<from>: null`, `mailboxIds/<to>: true`)
- **AND** các nhãn/mailbox khác mà thiết bị khác gắn thêm trên email đó MUST NOT bị ghi đè mất

### Requirement: Cross-Provider Label and Keyword Management
Hệ thống SHALL hỗ trợ gắn và gỡ nhãn cho email thông qua `keywords` trên JMAP/IMAP và ánh xạ sang `X-GM-LABELS` đối với tài khoản Gmail.

#### Scenario: Gắn nhãn trên tài khoản Stalwart và Gmail
- **GIVEN** người dùng có một tài khoản Stalwart (JMAP) và một tài khoản Gmail (IMAP)
- **WHEN** người dùng gắn nhãn `"Quan trọng"` cho một email trên từng tài khoản
- **THEN** trên Stalwart, hệ thống SHALL cập nhật trường `keywords` tương ứng qua JMAP `Email/set`
- **AND** trên Gmail, hệ thống SHALL đồng bộ nhãn thông qua extension `X-GM-LABELS` mà không làm hỏng các cờ sẵn có khác

### Requirement: Server-Side Sieve Filtering on Stalwart
Đối với tài khoản Stalwart, hệ thống SHALL cho phép người dùng tạo, chỉnh sửa, bật/tắt và sắp xếp bộ lọc tự động biên dịch thành kịch bản Sieve (RFC 5228) và quản lý trực tiếp trên server qua JMAP Sieve (RFC 9661) hoặc ManageSieve (RFC 5804).

#### Scenario: Tạo bộ lọc tự động phân loại thư trên Stalwart
- **GIVEN** người dùng tạo quy tắc *"Nếu From chứa `billing@vendor.com` thì chuyển vào thư mục `Hóa đơn` và gắn nhãn `Tài chính`"* trên tài khoản Stalwart
- **WHEN** người dùng lưu bộ lọc
- **THEN** hệ thống SHALL sinh kịch bản Sieve hợp lệ, kiểm tra cú pháp và kích hoạt trên server Stalwart
- **AND** khi thư mới khớp điều kiện đến server (kể cả khi ứng dụng desktop đang tắt), Stalwart SHALL tự động phân loại thư đó

### Requirement: Client-Side Rules Fallback for External Accounts
Đối với các tài khoản không hỗ trợ Sieve (như Gmail, Outlook IMAP hoặc máy chủ IMAP tiêu chuẩn), hệ thống SHALL thực thi bộ lọc tự động tại client trên các thư mới nhận trong `Inbox` sau khi đồng bộ.

#### Scenario: Chạy bộ lọc ở client cho tài khoản Gmail
- **GIVEN** người dùng thiết lập quy tắc *"Nếu tiêu đề chứa `[Newsletter]` thì đánh dấu đã đọc và chuyển sang thư mục `Đọc sau`"* trên tài khoản Gmail
- **WHEN** phiên đồng bộ tải về một email mới trong `Inbox` có tiêu đề `"[Newsletter] Tuần 48"`
- **THEN** hệ thống SHALL thực thi các hành động của quy tắc tại client và xếp hàng đồng bộ thay đổi trạng thái/vị trí lên server
- **AND** nếu một quy tắc lỗi hoặc vượt ngân sách thời gian xử lý thân thư, hệ thống SHALL không làm mất thư và vẫn tiếp tục xử lý ở chu kỳ kế tiếp
