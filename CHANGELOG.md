# Nhật ký thay đổi

Ghi chú phát hành trên GitHub lấy từ mục của đúng phiên bản trong tệp này.

## 0.2.3 (29/12/2026)

Bản thử nghiệm cho Windows x64, macOS 11 trở lên (Apple Silicon và Intel) và Linux x64 (Ubuntu 22.04 hoặc bản tương đương trở lên). Đây là bản Linux đầu tiên.

**Mới: bản Linux**
- Đọc, soạn, gửi thư, thông báo thư mới, in, trợ lý AI và OpenPGP (cần GnuPG).
- Mật khẩu lưu trong GNOME Keyring hoặc KWallet.
- Chưa có: kiểm tra chính tả, đọc thư thành tiếng, đọc chính tả bằng giọng nói, S/MIME.

**Windows và macOS:** không có tính năng mới so với 0.2.2.

**Cài đặt**
- Windows: tải `vietmail-0.2.3-windows-x64.zip`, giải nén toàn bộ rồi mở `vietmail-desktop.exe`. Nếu SmartScreen cảnh báo, chọn **Thông tin thêm** › **Vẫn chạy**.
- macOS: tải `vietmail-0.2.3-macos-arm64.zip` (dùng cho cả Mac Intel), giải nén, kéo **VietMail** vào **Applications** rồi mở. macOS chặn lần mở đầu: vào **System Settings** › **Privacy & Security**, bấm **Open Anyway** ở dòng VietMail, rồi mở lại.
- Linux: tải `vietmail-0.2.3-linux-x64.zip`, giải nén rồi chạy `./vietmail-desktop` trong Terminal ở thư mục đó.
- Thêm Gmail bằng mật khẩu ứng dụng, hoặc chọn **Xem thử hộp thư mẫu**.

**Cần tester thử trên máy Linux thật**
1. Thêm Gmail, đóng rồi mở lại VietMail: không phải nhập lại mật khẩu.
2. Đồng bộ, gửi và nhận thư, lưu tệp đính kèm, **In ngay**, mở liên kết trong thư.
3. Thông báo thư mới có hiện không, bấm vào có mở đúng thư không.
4. Gõ tiếng Việt có dấu bằng IBus hoặc Fcitx khi soạn thư.

Với máy Mac, danh sách cần thử vẫn như ở bản 0.2.2.

**Giới hạn đã biết**
- Bản macOS và Linux mới được chạy tự động với hộp thư mẫu, chưa thử với thư thật. Nên dùng tài khoản thử nghiệm.
- Gói Windows và macOS chưa ký số (Authenticode, Apple Developer). Chưa thử cập nhật từ bản cũ qua Launcher.

SHA-256 của ba gói có trong `SHA256SUMS.txt`.

## 0.2.2 (29/12/2026)

Bản thử nghiệm cho Windows x64 và macOS 11 trở lên (Apple Silicon và Intel). Bản này đưa macOS lên ngang tính năng với Windows.

**Mới trên macOS**
- Thông báo thư mới; bấm vào thông báo để mở đúng thư.
- Kiểm tra chính tả, đọc thư thành tiếng, đọc chính tả bằng giọng nói.
- Ký và mã hoá thư bằng S/MIME (chứng thư trong Keychain) và OpenPGP (cần GPG Suite).
- Trợ lý AI tìm được Claude, Codex và Gemini CLI khi mở VietMail từ Dock.
- Mở VietMail lần hai thì cửa sổ đang chạy được đưa lên trước.
- Câu chữ và phím tắt đúng với macOS.

**Windows:** không có tính năng mới so với 0.2.1.

**Cài đặt**
- Windows: tải `vietmail-0.2.2-windows-x64.zip`, giải nén toàn bộ rồi mở `vietmail-desktop.exe`. Nếu SmartScreen cảnh báo, chọn **Thông tin thêm** › **Vẫn chạy**.
- macOS: tải `vietmail-0.2.2-macos-arm64.zip` (dùng cho cả Mac Intel), giải nén, kéo **VietMail** vào **Applications** rồi mở. macOS chặn lần mở đầu: vào **System Settings** › **Privacy & Security**, bấm **Open Anyway** ở dòng VietMail, rồi mở lại.
- Thêm Gmail bằng mật khẩu ứng dụng, hoặc chọn **Xem thử hộp thư mẫu**.

**Cần tester thử trên máy Mac thật**
1. Thêm Gmail, đồng bộ, gửi và nhận thư, lưu tệp đính kèm, **In ngay**.
2. Thông báo thư mới có hiện không, bấm vào có mở đúng thư không.
3. Gạch chân từ sai chính tả tiếng Việt, đọc thư thành tiếng, đọc chính tả bằng micrô.
4. Trợ lý AI khi mở VietMail từ Dock.
5. Nếu có: ký thư bằng chứng thư S/MIME, USB Token hoặc GPG Suite.

**Giới hạn đã biết**
- Bản macOS mới được chạy tự động trên máy Mac của GitHub với hộp thư mẫu, chưa thử với thư thật. Nên dùng tài khoản thử nghiệm.
- Đọc chính tả trên macOS: nếu máy không tự nhận dạng được, âm thanh được gửi tới Apple.
- Tệp chứng thư `.p12` kiểu mới cần macOS 15 trở lên.
- Trên macOS chưa mở được các ứng dụng VietSoft khác từ VietMail.
- Cả hai gói chưa ký số (Authenticode, Apple Developer). Chưa thử cập nhật từ 0.2.1 qua Launcher.

SHA-256 của hai gói có trong `SHA256SUMS.txt`.
