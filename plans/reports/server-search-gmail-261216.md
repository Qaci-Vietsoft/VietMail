# Tìm trên máy chủ với Gmail: rà code và việc người dùng tự chạy (16/12/2026)

Việc 11 trong bàn giao. Máy phát triển không có tài khoản Gmail, nên chưa chạy với Gmail thật. Báo cáo này gồm ba phần: phần đã rà trong code, test giả lập đã thêm, và các bước người dùng cần tự chạy rồi ghi kết quả.

## Luồng trong code

1. Gõ vào ô tìm: `app.rs` `run_search` tìm trên máy trước (`Query::Search`).
2. Bấm "Tìm thêm trên máy chủ" (`app.rs` `run_server_search`): gửi `Query::SearchServer { mailbox: None, page: 0..500 }`.
3. Engine (`engine/src/search.rs` `query_search_server`):
   - Đổi chuỗi tìm thành điều kiện IMAP: chữ thường thành `TEXT`, `tiêu đề:` thành `SUBJECT`, `từ:` thành `FROM`, `đến:` thành `TO`, `có tệp` thành `HEADER Content-Type "multipart/mixed"`, `chưa đọc` thành `UNSEEN`, khoảng ngày thành `SINCE`/`BEFORE`.
   - Bỏ những thư đã có trên máy.
4. Phía IMAP (`net/src/imap_backend.rs` `search`):
   - `SELECT INBOX`, rồi `UID SEARCH`. Từ có dấu được gửi bằng `CHARSET UTF-8` và literal `{n}`.
   - Xếp mới nhất trước, cắt theo trang, rồi tải phần đầu thư (`BODY.PEEK[HEADER]`).
5. UI (`search.rs` `dedup_server_hits`) lọc trùng theo `Message-ID` và mã thư trên máy chủ.
6. Bấm vào một kết quả: `OpenServerHit` tải cả thư về máy, rồi mở trong khung đọc.
7. Lỗi được báo bằng câu tiếng Việt:
   - Mất mạng: "Không có kết nối mạng…"
   - Sai mật khẩu ứng dụng: "Phiên đăng nhập đã hết hạn…"
   - Lỗi khác: "Chưa tìm được trên máy chủ: …"

## Test có sẵn và test mới

- Có sẵn, chạy trên máy chủ giả trong bộ nhớ, có kiểu Gmail:
  - `engine/tests/two_way_sync.rs`: tìm thư ngoài 90 ngày, chia trang, không lặp kết quả đã có trên máy, mở thư rồi đồng bộ vẫn giữ nội dung.
  - `ui-egui/src/app.rs`: trạng thái Đang tìm, Ngoại tuyến, Lỗi và Đã tải của khung kết quả.
- **Mới:** `net/tests/transport.rs` `server_search_sends_vietnamese_terms_as_a_utf8_literal_and_pages_newest_first`. Test này chạy với một máy chủ IMAP thật qua TLS ngay trên máy, kiểm tra ở mức giao thức:
  - Lệnh gửi đi đúng là `UID SEARCH CHARSET UTF-8 TEXT {n}` kèm "hợp đồng 2025" dạng literal.
  - Tìm trong `INBOX`.
  - Kết quả mới nhất trước, `total` đúng, trang thứ hai bỏ qua hai thư mới hơn.

## Điểm cần lưu ý khi rà code

1. **Chỉ tìm trong Hộp thư đến.** Vì `mailbox: None` được đổi thành `INBOX`, nên với Gmail:
   - Thư đã lưu trữ (chỉ còn ở "Tất cả thư"), thư trong Đã gửi và thư chỉ có nhãn đều **không** được tìm thấy.
   - Như vậy chưa đạt quyết định 9.1 ("cả thư cũ trên máy chủ").
   - Hướng sửa đề xuất: với Gmail, tìm trong hộp thư `\All` ("[Gmail]/All Mail"); để mở được kết quả thì hộp đó cũng phải có trên máy.
   - Chưa sửa vì cần thử với Gmail thật trước. Không phải lỗi S1 (không mất hay gửi sai thư).
2. **Tìm trên máy chủ phải bấm nút.** Quyết định 9.1 ghi "gõ là ra kết quả (cả thư cũ trên máy chủ)". Hiện app tìm trên máy trước, người dùng phải bấm "Tìm thêm trên máy chủ".
3. **Tìm không dấu** ("hop dong" ra "hợp đồng") chỉ chắc chắn đúng khi tìm trên máy. Trên máy chủ thì tùy Gmail, cần thử thật (bước 3 bên dưới).
4. **"Có tệp"** gửi `HEADER Content-Type "multipart/mixed"`. Thư có tệp nhưng cấu trúc khác (ví dụ `multipart/related` chỉ có ảnh nhúng) sẽ bị bỏ sót. Gmail có thể trả kết quả khác máy chủ IMAP thường.
5. **"Đã đọc"** không gửi lên máy chủ (`Term::Read` thành `None`), nên máy chủ trả cả thư chưa đọc. Chỉ thừa kết quả, không thiếu.
6. Mỗi lần tìm lấy tối đa 500 kết quả trong một trang và tải phần đầu của từng thư. Với từ quá phổ biến, lần tìm có thể chậm (bước 6).

## Việc người dùng tự chạy (cần tài khoản Gmail có mật khẩu ứng dụng)

Chuẩn bị:
- Đăng nhập Gmail trong VietMail bằng mật khẩu ứng dụng.
- Trong Gmail trên web, chọn sẵn:
  - (a) một thư **cũ hơn 90 ngày** đang nằm trong Hộp thư đến, tiêu đề có dấu, ví dụ "Hợp đồng thuê nhà".
  - (b) một thư cũ hơn 90 ngày **đã lưu trữ** (không còn trong Hộp thư đến).
  - (c) một thư cũ có tệp đính kèm.

| # | Làm gì | Kết quả mong đợi | Ghi kết quả |
|---|---|---|---|
| 1 | Gõ một từ trong tiêu đề thư (a), Enter | Chưa thấy (a) trong kết quả trên máy. Có nút "Tìm thêm trên máy chủ" | |
| 2 | Bấm "Tìm thêm trên máy chủ" | (a) hiện trong "Trên máy chủ", không lặp kết quả trên máy | |
| 3 | Làm lại bước 1–2 nhưng gõ **không dấu** ("hop dong thue nha") | Ghi lại Gmail có trả (a) không | |
| 4 | Bấm vào (a) | Thư mở, có nội dung. Tìm lại lần nữa thì (a) nằm trong kết quả trên máy | |
| 5 | Tìm theo tiêu đề thư (b) rồi bấm "Tìm thêm trên máy chủ" | **Dự đoán: không thấy** (điểm 1 ở trên). Ghi lại để quyết định có sửa không | |
| 6 | Tìm một từ rất phổ biến ("the" hoặc "và") rồi tìm trên máy chủ | Ghi thời gian chờ và số kết quả | |
| 7 | Bật chip "Có tệp", tìm từ có trong thư (c), rồi tìm trên máy chủ | (c) hiện | |
| 8 | Chip "Từ…" với địa chỉ người gửi (a), cộng khoảng thời gian bao quanh ngày của (a) | (a) hiện, thư ngoài khoảng ngày thì không | |
| 9 | Tắt mạng, tìm lại | "Đang ngoại tuyến — chỉ hiển thị kết quả trên máy…", không treo | |
| 10 | Thu hồi mật khẩu ứng dụng trên Google, tìm trên máy chủ | "Phiên đăng nhập đã hết hạn…" (khi làm xong K1 thì nhập lại được mật khẩu) | |

Chạy nhanh bằng dòng lệnh (tùy chọn, **đóng VietMail trước**). `vietmail-cli.exe` có trong gói phát hành và dùng chung dữ liệu với app:

```powershell
$cli = "<thư mục giải nén>\vietmail-cli.exe"
& $cli query '{"kind":"accounts"}'          # lấy "id" của tài khoản Gmail
& $cli query '{"kind":"search_server","account":"<id>","query":"hợp đồng thuê nhà","mailbox":null,"page":{"offset":0,"limit":20}}'
```

Ghi kết quả vào bảng trên, hoặc gửi lại trong phiên sau. Nếu bước 5 không ra thư (b), việc sửa điểm 1 (tìm trong "[Gmail]/All Mail") nên đưa vào v0.2.0.
