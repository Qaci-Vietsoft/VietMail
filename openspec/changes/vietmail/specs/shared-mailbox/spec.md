# Shared Mailbox Specification

## Purpose

Đặc tả hộp thư dùng chung và ủy quyền (Delegation) của nhóm trên máy chủ Stalwart (và máy chủ IMAP hỗ trợ ACL), bao gồm gắn cây thư mục phân quyền qua JMAP Sharing / IMAP ACL, gửi thư thay mặt nhóm bằng Identity riêng và theo dõi trạng thái xử lý cộng tác bằng ASCII keyword chống xung đột giả.

## ADDED Requirements

### Requirement: Shared Mailbox Mounting, Delegation, and Permission Enforcement
`[MVP/Beta]` Hệ thống SHALL phát hiện và gắn các hộp thư dùng chung hoặc hộp thư ủy quyền được cấp phép trên máy chủ thông qua **JMAP Sharing** `[MVP]` hoặc **IMAP ACL / NAMESPACE** (RFC 4314 / RFC 2342) `[Beta]` dưới dạng một cây thư mục riêng dưới tài khoản chính, đồng thời tuân thủ nghiêm ngặt quyền đọc/ghi/xóa mà máy chủ cấp và tự động gỡ bỏ khi quyền truy cập bị thu hồi.

#### Scenario: Hiển thị hộp thư dùng chung của nhóm dưới tài khoản chính và chặn thao tác trái quyền
- **GIVEN** tài khoản `alice@company.example` trên Stalwart được cấp quyền truy cập hộp thư chung `support@company.example`
- **WHEN** phiên đồng bộ JMAP/IMAP hoàn tất
- **THEN** hệ thống SHALL cung cấp cây thư mục tách biệt của `support@company.example` dưới `alice@company.example` kèm bộ đếm thư chưa đọc riêng và tập quyền `SharedPermissions`
- **AND** nếu quyền trên máy chủ chỉ cho phép đọc (`mayReadItems` mà không có quyền sửa/xóa), Core SHALL từ chối mọi lệnh ghi/xóa/di chuyển trên hộp thư đó với mã lỗi `PermissionDenied`

### Requirement: Send-As Group Identity and Shared Sent Folder
`[MVP/Beta]` Khi người dùng soạn mới, trả lời hoặc chuyển tiếp từ bên trong một hộp thư dùng chung (hoặc hộp thư được ủy quyền gửi thay mặt) trên JMAP Sharing `[MVP]` hoặc IMAP ACL `[Beta]`, hệ thống SHALL tự động chọn `Identity` của nhóm làm người gửi mặc định và lưu bản nháp vào `Drafts` cũng như bản sao thư đã gửi vào `Sent` của chính hộp thư chung đó.

#### Scenario: Trả lời khách hàng từ hộp thư hỗ trợ chung
- **GIVEN** `alice@company.example` mở một email trong `Inbox` của hộp thư chung `support@company.example` và có quyền gửi thay mặt nhóm
- **WHEN** Alice tạo Reply và gửi thư trả lời
- **THEN** hệ thống SHALL gửi thư sử dụng `Identity` của `support@company.example` (không gửi bằng địa chỉ cá nhân `alice@company.example` trừ khi người dùng chủ động đổi)
- **AND** bản sao thư đã gửi SHALL được lưu trong thư mục `Sent` của `support@company.example` để toàn bộ thành viên nhóm cùng thấy

### Requirement: Collaborative Workflow Status via ASCII Keywords and Precision Conflict Control
`[MVP/Beta]` Hệ thống SHALL quản lý trạng thái xử lý và người phụ trách trong hộp thư chung (JMAP `[MVP]`, IMAP `[Beta]`) bằng bộ ASCII keyword chữ thường không tiền tố `$` cấu hình được qua `StatusWorkflowConfig` (mặc định: trạng thái loại trừ nhau `vm-status-open`/`vm-status-pending`/`vm-status-done` và tối đa một `vm-assignee-<principalId>`). Mỗi lần cập nhật MUST gửi patch nguyên tử gỡ keyword cũ và phân biệt chính xác xung đột thật trên thư đích với thay đổi trên thư khác.

#### Scenario: Hai thành viên cùng cập nhật trạng thái cùng một email
- **GIVEN** Alice và Bob đều đang mở cùng một email `E1` trong `support@company.example` ở cùng một state
- **WHEN** Alice gửi patch nguyên tử gán `vm-assignee-alice = true` và `vm-status-open = true` thành công trước, ngay sau đó Bob gửi patch gán `vm-assignee-bob = true` (kèm gỡ assignee cũ) với `ifInState` cũ (trên JMAP) hoặc `UNCHANGEDSINCE` cũ (trên IMAP)
- **THEN** yêu cầu của Bob SHALL nhận phản hồi thay đổi state (`stateMismatch` / `MODIFIED`), gọi `Email/changes` xác nhận `E1` nằm trong danh sách `updated`
- **AND** client của Bob SHALL đồng bộ lại trạng thái mới nhất của `E1`, từ chối ghi đè âm thầm và phát sự kiện `ConflictDetected` nêu rõ `E1` đã được Alice nhận xử lý

#### Scenario: Thư khác thay đổi trong hộp thư chung không gây xung đột giả
- **GIVEN** Bob đang nhận xử lý email `E1` trong `support@company.example` ở state `S1`, đúng lúc đó một email mới `E2` đến hộp thư chung khiến state toàn tài khoản tăng lên `S2` (nhưng không ai sửa `E1`)
- **WHEN** yêu cầu `Email/set` với `ifInState: S1` của Bob nhận `stateMismatch`
- **THEN** client của Bob SHALL gọi `Email/changes(sinceState: S1)`, xác nhận `E1` KHÔNG nằm trong `updated`/`destroyed`, cập nhật state `S2` và tự động thử lại (tối đa 3 lần)
- **AND** thao tác gán trạng thái cho `E1` SHALL thành công mà không hiển thị cảnh báo xung đột giả cho Bob
