# VietMail · Bàn giao (16/12/2026, sau khi xong 6 nhóm đầu)

**Trạng thái:** 11 việc ở [bàn giao trước](handoff-261216-vietmail-spec-first-six.md) đã xử lý: 9 việc xong code, 2 việc (7, 11) đã điều tra và có báo cáo, đang chờ người dùng. Repo `D:\Project\qaci\VietMail`, nhánh `main`, mốc `e1ae715` (14 commit từ `c4bdc6f`). Chưa push, chưa tag. `cargo test --workspace`, `clippy -D warnings`, `xtask layers` đều đạt ở lần chạy cuối. Không phát hiện lỗi S1.

Tiến độ: [spec-progress.md](../261216-vietmail-v020/spec-progress.md) · tổng ≈ 80 % (trước 75 %). Home 100, View 100, Tìm kiếm 90, Insert 72, Soạn thư 88, Options 97.

## Đã làm (commit)

| Việc | Commit |
|---|---|
| 5 · Ưu tiên mặc định cho hồ sơ mới | `48d8714` |
| 4 · Viết lại bằng AI (+ nối app.rs) | `0854042`, `1708cff` |
| 3 · Di chuyển / Gắn nhãn hàng loạt | `c33e3e4` |
| 2 · Tạm ẩn: Chiều nay, Cuối tuần, chọn giờ, toast quay lại | `ccaa716`, `f370925` |
| 1 · Hoàn tác gửi 5–30 giây (+ nối app.rs) | `0a53265`, `d99c7aa` |
| 10 · Hẹn giờ Gmail: ghi chú, gửi bù đúng 1 lần (+ toast) | `83912c9`, `c747e39` |
| 6 · K3: kiểm dung lượng sau mã hóa, ẩn liên kết khi không có uploader | `44dfc3f` |
| 8 + 9 · Khóa OpenPGP của mình, chứng thư S/MIME từ kho Windows (+ nối app.rs) | `fa74c85`, `e1ae715` |
| 11 · Test tìm IMAP phía máy chủ (mock) | `b3dd380` |

## Việc còn mở

### Chờ người dùng quyết
1. **Chính tả tiếng Việt (việc 7).** `vs-proof-vi.exe` không tồn tại ở đâu. Bộ kiểm tra của Windows (vi-VN) chạy được trên máy này nhưng cần người dùng đã thêm tiếng Việt trong Windows, và không bắt lỗi đúng chính tả sai ngữ cảnh. Đề xuất: dùng Windows ngay (~1 ngày), tự chuyển sang `vs-proof-vi` nếu sau này có. Các lựa chọn A–D: `VietMail/plans/reports/spell-check-vi-261216.md`. Chưa đổi code.
2. **Tìm phía máy chủ trên Gmail (việc 11) chỉ tìm Hộp thư đến.** Thư đã lưu trữ, Đã gửi, thư chỉ có nhãn không tìm thấy (chưa đạt quyết định 9.1). Hướng sửa: tìm trong All Mail của Gmail. Cần thử trên tài khoản thật trước (10 bước, cần mật khẩu ứng dụng): `VietMail/plans/reports/server-search-gmail-261216.md`. Các thiếu khác: tìm là nút bấm chứ chưa tự động; chưa xác minh tìm không dấu ra thư có dấu trên Gmail; chip "Có tệp" có thể sót; "Đã đọc" không gửi lên máy chủ.
3. **Trình soạn trực quan thay `**`** (Insert/Soạn thư): chờ chọn hướng UI A/B/C trên [canvas](https://claude.ai/artifact/UZuNtxMshGCY2gizH8csKo).

### Cần thử trên máy thật
4. **OpenPGP:** Gpg4win chưa cài trên máy dev, chưa thử ký/giải mã thật. Các bước: cài Gpg4win → tạo/nhập khóa trong Kleopatra → Xuất… ra `.asc` → VietMail › Cài đặt › Bảo mật › "Chọn khóa của bạn…" → gửi thư ký tới người dùng Gpg4win/Thunderbird và kiểm chữ ký → nhận thư mã hóa và mở được sau khi nhập PIN.
5. **S/MIME:** kho Windows máy này có 4 chứng thư có khóa riêng nhưng không cái nào dùng cho thư. Cần chứng thư thư điện tử hoặc USB token để thử chọn và ký.

### Nhỏ / dọn dẹp
6. Việc 8 và 9 chung một commit (`fa74c85`) thay vì mỗi việc một commit.
7. `cargo xtask layers` không nhận cờ `--offline --locked -j 2`; chạy bằng `cargo run --offline --locked -j 2 -p xtask -- layers` (hoặc `CARGO_NET_OFFLINE=true`). Nên sửa ghi chú kiểm tra trong bàn giao/README.
8. Hai báo cáo ở `VietMail/plans/reports/` git không theo dõi nên chưa commit.
9. `app.rs` còn lệch định dạng có từ trước, chưa động tới.

### Ngoài 6 nhóm (từ spec-progress, chưa làm)
- Settings 75 %: Outlook cần Azure Client ID; chưa có chỗ nhập lại mật khẩu ứng dụng; chưa tách Cơ bản/Nâng cao; chưa có tray, chưa có giao diện "Theo Windows".
- An toàn 90 %: ảnh từ xa vẫn tự tải (dòng 4 yêu cầu chặn); chưa có "Hiện ảnh từ người gửi này".
- Tích hợp 75 %: chưa thử với VietCalendar và các app Suite.
- Kiểm thử 40 %: tester chưa chạy bộ v0.1.0; CI đỏ (Gitleaks, OpenSpec); lỗi K1–K5 còn mở.
- Đóng gói 70 %: chưa có gói v0.2.0, chưa kiểm cập nhật 0.1.0 → 0.2.0 giữ dữ liệu.

## Ràng buộc (giữ nguyên)
- UI chờ chọn hướng: dùng widget/màu sẵn có, không đổi bố cục, phần vẽ mới để hàm riêng.
- Gmail chỉ dùng mật khẩu ứng dụng; không OAuth, không đăng ký ứng dụng Microsoft.
- Một tiến trình cargo mỗi lúc, `--offline --locked -j 2`. Nếu chạy nhiều agent: khóa build bằng thư mục `VietMail\.cargo-lock` (mkdir để lấy, rmdir để trả); nếu agent chết giữa chừng, xóa thư mục này.
- `app.rs` chỉ một người sửa mỗi lúc.
- Không push, tag, đưa lên Launcher khi người dùng chưa yêu cầu. Commit không nhắc AI.

## Gợi ý bắt đầu phiên sau
Hỏi người dùng hai quyết định (chính tả, tìm All Mail Gmail) và hướng UI; trong lúc chờ có thể làm An toàn (chặn ảnh từ xa) hoặc Settings (nhập lại mật khẩu ứng dụng), vì không phụ thuộc UI mới.
