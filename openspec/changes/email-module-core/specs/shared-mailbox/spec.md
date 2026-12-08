# Shared Mailbox Specification

## Purpose

Đặc tả hộp thư dùng chung của nhóm trên máy chủ Stalwart, bao gồm cơ chế phân quyền qua JMAP Sharing / IMAP ACL, gửi thư thay mặt nhóm bằng JMAP Identity riêng và theo dõi trạng thái xử lý chung bằng keyword.

## ADDED Requirements

### Requirement: Shared Mailbox Mounting and Permission Enforcement
Hệ thống SHALL phát hiện và gắn các hộp thư dùng chung được cấp quyền trên Stalwart thông qua **JMAP Sharing** (hoặc **IMAP ACL**, RFC 4314) dưới dạng một nhánh hộp thư riêng dưới tài khoản chính, đồng thời tuân thủ nghiêm ngặt quyền đọc/ghi/xóa mà máy chủ cấp.

#### Scenario: Hiển thị hộp thư dùng chung của nhóm dưới tài khoản chính
- **GIVEN** tài khoản `alice@company.example` trên Stalwart được cấp quyền truy cập hộp thư chung `support@company.example`
- **WHEN** phiên đồng bộ JMAP/IMAP hoàn tất
- **THEN** hệ thống SHALL hiển thị `support@company.example` như một cây thư mục tách biệt dưới tài khoản `alice@company.example` với bộ đếm thư chưa đọc riêng
- **AND** nếu quyền trên máy chủ chỉ cho phép đọc (`mayReadItems` mà không có quyền sửa/xóa), giao diện SHALL vô hiệu hóa thao tác xóa/di chuyển và từ chối gửi lệnh ghi không hợp lệ

### Requirement: Send-As Group Identity and Shared Sent Folder
Khi người dùng soạn mới, trả lời hoặc chuyển tiếp từ bên trong một hộp thư dùng chung, hệ thống SHALL tự động chọn **JMAP `Identity` của nhóm** làm người gửi mặc định và lưu bản nháp vào `Drafts` cũng như bản sao thư đã gửi vào `Sent` của chính hộp thư chung đó.

#### Scenario: Trả lời khách hàng từ hộp thư hỗ trợ chung
- **GIVEN** `alice@company.example` mở một email trong `Inbox` của hộp thư chung `support@company.example` và có quyền gửi thay mặt nhóm
- **WHEN** Alice bấm Reply và gửi thư trả lời
- **THEN** hệ thống SHALL gửi thư sử dụng `Identity` của `support@company.example` (không gửi bằng địa chỉ cá nhân `alice@company.example` trừ khi người dùng chủ động đổi)
- **AND** bản sao thư đã gửi SHALL được lưu trong thư mục `Sent` của `support@company.example` để toàn bộ thành viên nhóm cùng thấy

### Requirement: Collaborative Workflow Status via Keywords
Hệ thống SHALL cho phép các thành viên gắn và cập nhật trạng thái xử lý cho từng thư trong hộp thư chung (ví dụ chưa xử lý, đang xử lý, đã xong, người phụ trách) bằng cơ chế **`keyword`** chuẩn của JMAP/IMAP, đồng thời sử dụng kiểm soát xung đột lạc quan (`ifInState` trên JMAP) khi ghi.

#### Scenario: Hai thành viên cùng cập nhật trạng thái một email cùng lúc
- **GIVEN** Alice và Bob đều đang mở cùng một email trong `support@company.example` ở cùng một state
- **WHEN** Alice gán trạng thái đang xử lý (`$assigned_alice`, `$status_in_progress`) thành công trước và ngay sau đó Bob bấm nhận xử lý (`$assigned_bob`)
- **THEN** yêu cầu `Email/set` kèm `ifInState` của Bob SHALL phát hiện trạng thái trên server đã thay đổi
- **AND** client của Bob SHALL đồng bộ lại state mới nhất và thông báo thư đã được Alice nhận xử lý thay vì âm thầm ghi đè trạng thái của Alice
