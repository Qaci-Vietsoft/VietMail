# Email Encryption Specification

## Purpose

Đặc tả năng lực ký số, xác minh chữ ký (thống nhất 4 trạng thái), mã hóa và giải mã email đầu-cuối theo chuẩn S/MIME (RFC 8551, hỗ trợ đầy đủ CA quốc tế và CA Việt Nam chuẩn NEAC/VNPT/Viettel/BKAV) và OpenPGP (RFC 3156/9580), quản lý khóa công khai/riêng tư an toàn qua kho khóa hệ điều hành hoặc `gpg-agent`, cùng cơ chế phòng thủ EFAIL.

## ADDED Requirements

### Requirement: Unified Signature Verification Status Across S/MIME and OpenPGP
`[Beta]` Hệ thống SHALL đánh giá mọi chữ ký số S/MIME và OpenPGP về cùng một mô hình 4 trạng thái chuẩn hóa (`Verified`, `ValidUntrustedSigner`, `Tampered`, `Unverifiable`), kèm cờ `revocation_checked` và phạm vi bao phủ `coverage` (`Whole` hoặc `Partial`), và MUST chỉ trả về `Verified` khi chữ ký bao phủ toàn bộ nội dung hiển thị, chuỗi tin cậy hợp lệ (theo EKU Email Protection đối với S/MIME hoặc khóa đã được người dùng xác nhận đối với OpenPGP), còn hiệu lực thời gian và khớp địa chỉ `From`.

#### Scenario: Xác minh chữ ký S/MIME hợp lệ và từ chối chứng thư hết hạn hoặc lệch From
- **GIVEN** một email `multipart/signed` (hoặc opaque `application/pkcs7-mime`) có chữ ký S/MIME toàn vẹn
- **WHEN** chứng thư ký khớp `From`, còn hạn sử dụng và nối chuỗi tin cậy Email Protection hợp lệ trên hệ điều hành
- **THEN** hệ thống SHALL trả về trạng thái `Verified` cùng giá trị chính xác của `revocation_checked` (không giả lập `true` khi offline)
- **AND** nếu nội dung bị sửa sau khi ký thì SHALL trả về `Tampered`; nếu chứng thư hết hạn, không khớp `From` hoặc không nối được chuỗi tin cậy Email Protection thì MUST NOT trả về `Verified`

#### Scenario: Từ chối thuật toán mật mã yếu trong S/MIME và thiếu MDC trong OpenPGP
- **GIVEN** một email S/MIME ký bằng MD5, SHA-1 hoặc khóa RSA < 2048 bit, hoặc một email OpenPGP mã hóa bằng gói không có Modification Detection Code (MDC)
- **WHEN** hệ thống xác minh hoặc giải mã thư
- **THEN** hệ thống MUST từ chối công nhận chữ ký yếu là hợp lệ và MUST từ chối giải mã gói OpenPGP thiếu MDC, trả về mã lỗi mật mã rõ ràng

### Requirement: S/MIME Signing, Encryption, and Decryption via OS Key Provider (Including Vietnamese CAs)
`[Beta]` Hệ thống SHALL hỗ trợ ký, mã hóa (`AES-CBC` `EnvelopedData` và `AES-GCM` `AuthEnvelopedData`) và giải mã S/MIME (RFC 8551 / CMS RFC 5652), xác minh chuỗi tin cậy của cả CA quốc tế lẫn CA Việt Nam (NEAC/VNPT/Viettel/BKAV/FPT) theo EKU Email Protection; mọi thao tác khóa riêng MUST ủy quyền cho kho khóa hệ điều hành (kể cả USB Token) và MUST NOT xuất khóa riêng bản rõ.

#### Scenario: Ký, mã hóa và xác minh chứng thư CA Việt Nam qua kho khóa hệ điều hành
- **GIVEN** người dùng có chứng thư S/MIME do CA Việt Nam cấp (lưu trong kho chứng thư hệ điều hành hoặc USB Token không cho xuất khóa riêng) và có chứng thư công khai hợp lệ của người nhận
- **WHEN** người dùng bật ký + mã hóa S/MIME để gửi thư, hoặc người nhận xác minh thư S/MIME ký bằng chứng thư nối về Vietnam National Root CA (NEAC)
- **THEN** hệ thống SHALL ủy quyền thao tác ký/giải mã cho kho khóa hệ điều hành qua cổng `KeyProvider` mà không truy xuất khóa riêng bản rõ
- **AND** quá trình xác minh chuỗi chứng thư SHALL nối thành công về Root CA hợp lệ với EKU Email Protection (`1.3.6.1.5.5.7.3.4`) và trả trạng thái `Verified`
- **AND** bản rõ sau khi giải mã chỉ tồn tại trong RAM trong phiên xem và MUST NOT được ghi xuống blob đĩa hoặc chỉ mục tìm kiếm bản rõ

### Requirement: OpenPGP Signing, Encryption, Decryption, and Key Trust Model
`[Beta]` Hệ thống SHALL triển khai OpenPGP (PGP/MIME RFC 3156 / RFC 9580) hỗ trợ ký, xác minh, mã hóa và giải mã, hỗ trợ ủy quyền khóa riêng qua `gpg-agent` (Assuan qua TCP loopback + nonce trên Windows/Gpg4win, Unix domain socket trên macOS) mà không đọc PIN/khóa riêng, đồng thời quản lý kho khóa công khai người nhận (thu thập từ thư đến, import thủ công hoặc xuất từ GnuPG) theo mô hình tin cậy rõ ràng (khóa thu thập tự động mặc định `Unverified` cho tới khi người dùng xác nhận fingerprint).

#### Scenario: Ký và mã hóa PGP/MIME qua gpg-agent
- **GIVEN** người dùng đã cấu hình khóa OpenPGP trong `gpg-agent` và đã xác nhận khóa công khai của người nhận
- **WHEN** người dùng gửi thư bật ký + mã hóa OpenPGP
- **THEN** hệ thống SHALL đóng gói `multipart/encrypted` cho khóa người nhận và bản sao cho khóa người gửi, ủy quyền ký/giải mã qua Assuan (`PKSIGN`/`PKDECRYPT`) mà MUST NOT lưu hay đọc trực tiếp PIN
- **AND** nếu nhận thư ký bằng khóa thu thập tự động chưa được người dùng xác nhận fingerprint, hệ thống SHALL trả về trạng thái `ValidUntrustedSigner` (không phải `Verified`)

### Requirement: EFAIL Defense and Private Key Memory Hygiene
`[Beta]` Hệ thống SHALL áp dụng biện pháp phòng thủ EFAIL cho mọi email có thành phần mã hóa và xóa sạch vùng nhớ chứa mật khẩu/dữ liệu khóa nhạy cảm ngay sau khi dùng.

#### Scenario: Phòng thủ EFAIL khi đọc và trả lời thư đã giải mã
- **GIVEN** người dùng mở một email S/MIME hoặc OpenPGP có phần nội dung đã giải mã (kể cả khi thư đó có thêm phần MIME không mã hóa bao ngoài) và ứng dụng đang bật cấu hình tải ảnh từ xa cho người gửi đó
- **WHEN** hệ thống tạo display blocks để đọc thư hoặc người dùng bấm Reply
- **THEN** hệ thống MUST chặn tuyệt đối mọi kết nối tải ảnh/tài nguyên từ xa trên thư có phần đã giải mã và render tách biệt từng phần MIME (không ghép phần chưa mã hóa và phần đã giải mã vào cùng ngữ cảnh HTML)
- **AND** khi người dùng bấm Reply thư đã mã hóa, bản nháp trả lời SHALL bật sẵn chế độ mã hóa theo mặc định

#### Scenario: Nhập tệp chứng thư PKCS#12 và xóa mật khẩu khỏi RAM
- **GIVEN** người dùng nhập một tệp `.p12`/`.pfx` có mật khẩu bảo vệ vào kho chứng thư hệ điều hành
- **WHEN** quá trình nhập hoàn tất (thành công hoặc thất bại)
- **THEN** hệ thống SHALL nạp chứng thư vào kho hệ điều hành, chỉ giữ siêu dữ liệu công khai (subject, fingerprint, hạn dùng) trong cấu hình ứng dụng
- **AND** vùng nhớ chứa mật khẩu mở khóa `.p12` MUST được xóa sạch ngay sau khi sử dụng
