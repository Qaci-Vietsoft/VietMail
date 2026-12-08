# Email Encryption Specification

## Purpose

Đặc tả năng lực ký số, xác minh chữ ký, mã hóa và giải mã email đầu-cuối theo chuẩn S/MIME (RFC 8551) và OpenPGP (RFC 3156/9580) sử dụng 100% thư viện pure Rust (MIT/Apache-2.0) tích hợp an toàn với kho khóa hệ điều hành.

## ADDED Requirements

### Requirement: S/MIME Signing, Verification, and Encryption in Pure Rust
Hệ thống SHALL triển khai S/MIME (RFC 8551, CMS RFC 5652, X.509 RFC 5280) bằng hệ thư viện pure Rust của **RustCrypto** (`cms`, `x509-cert`, `der`, `pkcs12`, `rsa`, `p256`, `p384`, `aes-gcm`) kết hợp **Windows Certificate Store (`schannel`)** để kiểm tra chuỗi tin cậy chứng thư dành riêng cho email.

#### Scenario: Xác minh email có chữ ký số S/MIME hợp lệ
- **GIVEN** người dùng nhận một email `multipart/signed` (hoặc opaque `application/pkcs7-mime`) được ký bằng chứng thư X.509 hợp lệ khớp với địa chỉ `From` và neo tới CA email được Windows Certificate Store tin cậy
- **WHEN** người dùng mở thư
- **THEN** hệ thống SHALL kiểm tra tính toàn vẹn nội dung, chuỗi chứng thư (RFC 5280) và hiển thị trạng thái *"Đã xác minh chữ ký S/MIME"*
- **AND** nếu nội dung đã bị sửa đổi sau khi ký, hệ thống SHALL hiển thị cảnh báo *"Nội dung đã thay đổi sau khi ký"*

#### Scenario: Từ chối thuật toán mật mã yếu trong S/MIME
- **GIVEN** một email S/MIME được ký bằng hàm băm MD5, SHA-1 hoặc khóa RSA có độ dài dưới 2048 bit
- **WHEN** hệ thống kiểm tra chữ ký
- **THEN** hệ thống MUST từ chối công nhận chữ ký là hợp lệ và hiển thị lý do thuật toán không an toàn

### Requirement: OpenPGP Signing, Verification, and Encryption via rPGP and gpg-agent
Hệ thống SHALL triển khai OpenPGP (PGP/MIME RFC 3156 và RFC 9580) bằng crate **`pgp` (rPGP, pure Rust, MIT/Apache-2.0)** và hỗ trợ kết nối **`gpg-agent` qua giao thức Assuan** để ký/giải mã mà không cần ứng dụng trực tiếp đọc khóa riêng hay PIN của smartcard.

#### Scenario: Ký và mã hóa email bằng PGP/MIME qua rPGP
- **GIVEN** người dùng đã cấu hình khóa riêng OpenPGP (trong kho khóa cục bộ hoặc `gpg-agent`) và có khóa công khai hợp lệ của người nhận
- **WHEN** người dùng bật tùy chọn Ký + Mã hóa PGP và gửi thư
- **THEN** hệ thống SHALL đóng gói thư theo chuẩn PGP/MIME (`multipart/encrypted`) mã hóa cho khóa công khai của người nhận (và bản sao cho chính người gửi)
- **AND** nếu sử dụng `gpg-agent`, hệ thống SHALL ủy quyền bước ký/giải mã qua Assuan (`PKSIGN`/`PKDECRYPT`) mà MUST NOT lưu hay đọc trực tiếp PIN người dùng

#### Scenario: Kiểm tra chữ ký OpenPGP khi đọc thư
- **GIVEN** người dùng nhận được thư ký PGP/MIME hoặc cleartext-signed
- **WHEN** người dùng mở thư
- **THEN** hệ thống SHALL phân loại rõ một trong 4 trạng thái: *Đã xác minh*, *Chữ ký hợp lệ nhưng chưa xác thực khóa*, *Đã bị chỉnh sửa sau khi ký*, hoặc *Không thể kiểm tra*
- **AND** hệ thống SHALL chỉ hiển thị trạng thái *Đã xác minh* khi chữ ký bao phủ toàn bộ nội dung hiển thị của thư

### Requirement: Private Key Isolation and Memory Hygiene
Hệ thống SHALL bảo vệ khóa riêng S/MIME và OpenPGP bằng kho chứng thư Windows Certificate Store / Windows Credential Manager hoặc `gpg-agent`, xóa sạch vùng nhớ nhạy cảm sau khi sử dụng (`zeroize`) và MUST NOT xuất khóa riêng ra file mailbox hay file log.

#### Scenario: Nhập tệp chứng thư PKCS#12 có mật khẩu bảo vệ
- **GIVEN** người dùng nhập một tệp `.p12`/`.pfx` vào cấu hình bảo mật
- **WHEN** quá trình nhập hoàn tất
- **THEN** hệ thống SHALL lưu trữ an toàn trong kho bảo mật hệ điều hành và chỉ giữ thông tin công khai (subject, fingerprint, hạn dùng) trong cấu hình hiển thị
- **AND** mật khẩu mở khóa tệp `.p12` MUST được xóa khỏi bộ nhớ sau khi giải mã xong
