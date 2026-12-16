# Kiểm tra chính tả tiếng Việt: kết quả khảo sát (16/12/2026)

Việc 7 trong bàn giao. Chỉ khảo sát, **chưa chọn hướng và chưa sửa code**. Người dùng quyết định.

## Hiện trạng trong code

- Engine có sẵn lệnh `Query::SpellCheck` (3 mức lỗi) qua cổng `SpellChecker` (`crates/ports/src/compose.rs`).
- Bộ điều hợp duy nhất là `ProcessSpellChecker` (`crates/host/src/spell_checker.rs`). Nó chạy một tệp exe ngoài (`vs-proof-vi.exe`), và chỉ bật khi có tệp `spell-checker.json` trong thư mục dữ liệu.
- Trong soạn thư, menu "…" › "Chính tả" gửi `SpellCheck`. Khi chưa cấu hình, engine trả `capability_missing {spell_checker}` và UI hiện thông báo lỗi chung ("dịch vụ kiểm tra chính tả").

## 1. `vs-proof-vi.exe` có trong bộ VietSoft không?

**Không có.** Đã tìm ở:

- Ổ C: (Program Files, Program Files (x86), AppData Local/Roaming, ProgramData) và ổ D:. Chỉ thấy `vs-proof-vi fixture.exe` trong `%TEMP%\.tmp…`. Đây là tệp giả do test `crates/host/tests/spell-checker.rs` tạo ra, không phải bản thật.
- Gói phát hành `VietMail-v0.1.0-windows-x64.zip` chỉ có `vietmail-desktop.exe`, `vietmail-cli.exe`, `vietmail-mcp.exe` và tệp giấy phép phông chữ.
- Repo `f-ecosystem-software` (V-Launcher và F-Eco): không có tệp exe, manifest hay tài liệu nào nhắc tới `vs-proof` hoặc một công cụ soát chính tả.
- Tài liệu VietMail (`docs/scenario-traceability.md`, các báo cáo bàn giao 08–09/12) đều ghi `vs-proof-vi` là hợp đồng dự kiến ("spike 0.5"). Chưa có bản cài thật.

Kết luận: `vs-proof-vi` chỉ là giao thức mà VietMail đã chuẩn bị sẵn. Hiện chưa có chương trình nào thực hiện giao thức đó.

## 2. Bộ kiểm tra chính tả của Windows (ISpellChecker, vi-VN) trên máy này

Đã thử trực tiếp qua COM `ISpellCheckerFactory`. Tệp thử nằm ở scratchpad của phiên này, không đưa vào repo.

| Kiểm tra | Kết quả |
|---|---|
| Windows | 11, bản 26H2 |
| Ngôn ngữ đã thêm | en-US, **vi**, ja (cả ba đều bật kiểm tra chính tả) |
| `SupportedLanguages` | en-CA en-LR en-PH en-US id-ID ja-Latn-JP-x-ext ru-MO ru-RU **vi-VN** zh-Latn-CN-x-ext |
| `IsSupported("vi-VN")` | **True** |
| Câu đúng "Em gửi báo cáo quý IV đính kèm. Cảm ơn chị Bình." | 0 lỗi (không báo nhầm) |
| "Tôi viêt thư bằng tiêngs Việt rât đẹp…" | Báo đúng `viêt`, `tiêngs`, `rât` |
| Lỗi gõ Telex "qyý", "Camr", "chij" | Báo đúng cả ba |
| Gợi ý cho `tiêngs` | `tiếng`, `tiêng`, `thiêng` |
| Lỗi đúng âm tiết nhưng sai từ ("đinh kèm" thay cho "đính kèm") | **Không báo** (bộ kiểm tra chỉ xét từng âm tiết, không xét ngữ cảnh) |

Về build: crate `windows` 0.62 đã bật sẵn `Win32_Globalization` trong `crates/platform-win/Cargo.toml`. Vì vậy có thể viết bộ điều hợp `ISpellChecker` mà vẫn build được với `--offline --locked`, không cần thêm crate mới.

**Giới hạn:** Windows chỉ có từ điển vi-VN khi người dùng đã thêm Tiếng Việt trong Cài đặt › Thời gian và ngôn ngữ. Máy cài Windows tiếng Anh và gõ bằng Unikey thường chưa thêm. Khi đó `IsSupported("vi-VN")` trả False. App cần báo rõ cách bật, không được hiện lỗi chung.

## 3. Các hướng để người dùng chọn

| Hướng | Ưu | Nhược | Ước lượng |
|---|---|---|---|
| **A. Windows ISpellChecker** (bộ điều hợp mới trong `platform-win`, cắm vào cổng `SpellChecker` có sẵn) | Không phải cài gì thêm, chạy hoàn toàn trên máy, có gợi ý sửa, đã kiểm chứng trên máy này | Chỉ bắt lỗi từng âm tiết (dấu sai, gõ Telex sót), không bắt lỗi dùng sai từ. Cần đã thêm Tiếng Việt vào Windows | Khoảng 1 ngày: bộ điều hợp, ghép trong host, chuyển vị trí lỗi UTF-16 sang UTF-8, test, câu báo "Hãy thêm Tiếng Việt trong Cài đặt Windows" |
| **B. Chờ `vs-proof-vi` của VietSoft** | Giao thức đã có sẵn, có thể kiểm cả ngữ pháp (3 mức) | Chưa có chương trình, chưa rõ ai làm và khi nào xong | Không tốn công phía VietMail, nhưng tính năng bị treo |
| **C. Kết hợp A + B** | Dùng A ngay. Khi có `spell-checker.json` thì `vs-proof-vi` được ưu tiên | Hai đường phải bảo trì | A cộng khoảng 2 giờ để chọn bộ nào |
| **D. Chưa làm, chỉ báo "chưa có"** | Không tốn công | Mục Soạn thư (dòng 16–23 của Spec) vẫn thiếu | Khoảng 1 giờ để sửa câu thông báo |

## Đề xuất

**Chọn C** (thực chất là làm A ngay và giữ đường cho B). Lý do:
- Bộ của Windows có sẵn, đã chạy đúng với tiếng Việt trên máy thử và không báo nhầm câu đúng.
- Cổng `SpellChecker` và `ProcessSpellChecker` không phải sửa: chỉ cần chọn `vs-proof-vi` khi đã cấu hình, nếu không thì dùng bộ của Windows.
- Khi Windows chưa có Tiếng Việt, ô báo phải rõ ràng: "Máy chưa có từ điển tiếng Việt. Vào Cài đặt Windows › Thời gian và ngôn ngữ › Thêm Tiếng Việt, rồi thử lại."

Người dùng cần quyết: A, B, C hay D. Có cần báo trước cho tester rằng lỗi dùng sai từ (như "đinh kèm") sẽ không được phát hiện không.
