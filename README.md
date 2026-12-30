# VietMail

Phân hệ **Email Core (Windows-first, pure Rust, UI-agnostic)** kết hợp mail server tự chủ **Stalwart**, thiết kế theo phương pháp Spec-Driven Development với [OpenSpec](https://openspec.dev/).

## Giao diện VietMail

![Hộp thư đến với danh sách thư, bộ lọc và cuộc hội thoại về kế hoạch Sprint 12](docs/screenshots/inbox.png)

Ảnh chụp từ VietMail v0.1.0 trên Windows. Để khám phá giao diện với dữ liệu mẫu, chọn **Xem thử hộp thư mẫu** ở màn hình chào. Bạn có thể đọc và soạn thư ngoại tuyến mà chưa cần đăng nhập.

| Màn hình chào | Thêm Gmail bằng mật khẩu ứng dụng |
| --- | --- |
| ![Chọn thêm Gmail, mở hộp thư mẫu hoặc kết nối tài khoản khác](docs/screenshots/welcome.png) | ![Hướng dẫn bật xác minh hai bước và tạo mật khẩu ứng dụng Google](docs/screenshots/gmail.png) |
| **Soạn thư và đính kèm tệp** | **Xem lời mời họp ở giao diện tối** |
| ![Cửa sổ soạn thư với thanh định dạng và nút đính kèm](docs/screenshots/compose.png) | ![Lời mời họp hiển thị thời gian, địa điểm và các lựa chọn phản hồi](docs/screenshots/meeting.png) |

## Hướng dẫn sử dụng

Dành cho người dùng VietMail 0.2.3 trên Windows, macOS và Linux. Phần sau mục này dành cho nhà phát triển.

- [1. Cài đặt](#1-cài-đặt)
- [2. Thêm tài khoản Gmail](#2-thêm-tài-khoản-gmail)
- [3. Đọc và sắp xếp thư](#3-đọc-và-sắp-xếp-thư)
- [4. Soạn và gửi thư](#4-soạn-và-gửi-thư)
- [5. Hộp thư đi](#5-hộp-thư-đi)
- [6. Trợ lý AI](#6-trợ-lý-ai)
- [7. Cài đặt](#7-cài-đặt)
- [8. Khi gặp sự cố](#8-khi-gặp-sự-cố)
- [9. Dữ liệu và quyền riêng tư](#9-dữ-liệu-và-quyền-riêng-tư)

### 1. Cài đặt

**Windows**

1. Mở trang [Releases](https://github.com/Qaci-Vietsoft/VietMail/releases), tải `vietmail-0.2.3-windows-x64.zip`.
2. Giải nén vào một thư mục, ví dụ `C:\VietMail`.
3. Bấm đúp `vietmail-desktop.exe`.

Bản thử nghiệm chưa ký số nên Windows có thể hiện cảnh báo SmartScreen. Chọn **Thông tin thêm** › **Vẫn chạy**.
Không cần cài thêm gì. Máy không có GPU hoặc đang dùng Remote Desktop vẫn chạy được.

**macOS** (11 trở lên, Apple Silicon hoặc Intel)

1. Mở trang [Releases](https://github.com/Qaci-Vietsoft/VietMail/releases), tải `vietmail-0.2.3-macos-arm64.zip` (dùng cho cả Mac Intel).
2. Giải nén, kéo **VietMail** vào thư mục **Applications**, rồi mở.
3. Bản thử nghiệm chưa có chữ ký Apple Developer nên macOS chặn lần mở đầu. Vào **System Settings** ›
   **Privacy & Security**, bấm **Open Anyway** ở dòng VietMail, rồi mở lại.

**Linux** (x64, Ubuntu 22.04 hoặc bản tương đương trở lên)

1. Mở trang [Releases](https://github.com/Qaci-Vietsoft/VietMail/releases), tải `vietmail-0.2.3-linux-x64.zip`.
2. Giải nén vào một thư mục rồi chạy `./vietmail-desktop` trong Terminal ở thư mục đó.
3. Máy cần GNOME Keyring hoặc KWallet đang chạy để lưu mật khẩu (Ubuntu, Fedora và KDE có sẵn).

Bản Linux chưa có kiểm tra chính tả, đọc thư thành tiếng, đọc chính tả bằng giọng nói và S/MIME. OpenPGP dùng GnuPG.

Trong hướng dẫn này, phím **Ctrl** là **⌘** trên máy Mac. macOS hỏi quyền khi VietMail cần gửi thông báo, dùng
micrô hoặc nhận dạng giọng nói. Trên máy Mac, OpenPGP cần GPG Suite; ứng dụng VietSoft khác chưa mở được từ VietMail.

### 2. Thêm tài khoản Gmail

Ở màn hình **Chào mừng đến VietMail**, chọn **Thêm tài khoản Gmail**. VietMail kết nối Gmail bằng
*mật khẩu ứng dụng* của Google (không dùng mật khẩu Gmail thường):

1. Bật [Xác minh 2 bước](https://myaccount.google.com/signinoptions/two-step-verification) cho tài khoản Google.
2. Mở [myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords), tạo một mật khẩu ứng dụng (đặt tên bất kỳ, ví dụ "VietMail").
3. Sao chép mã 16 ký tự, dán vào VietMail (có hay không có khoảng trắng đều được).

Muốn xem trước mà chưa đăng nhập? Chọn **Xem thử hộp thư mẫu**: thư mẫu, không cần mạng.

- **Thêm tài khoản khác:** bấm **+ Tài khoản** ở thanh trên. Chọn **Tài khoản khác…** cho hộp thư
  trường học, doanh nghiệp (IMAP/SMTP).
- **Google báo mật khẩu ứng dụng hết hiệu lực** (bạn đổi mật khẩu Google hoặc thu hồi mã): tạo mã mới
  rồi chọn **Nhập mật khẩu ứng dụng mới** ở thanh bên. Mật khẩu cũ được giữ nếu mã mới sai.
- **Đăng nhập lại:** chọn đúng địa chỉ cũ để giữ nguyên hộp thư và thư nháp.

### 3. Đọc và sắp xếp thư

- **Ưu tiên / Khác / Tất cả:** Hộp thư đến tách thư quan trọng vào **Ưu tiên**. Thư đặt sai chỗ?
  Chọn **Luôn đưa người gửi này vào Ưu tiên** (hoặc **Khác**).
- **Tìm thư:** gõ vào ô **Tìm thư, người gửi**. Lọc nhanh theo **Chưa đọc**, **Có tệp**, người gửi
  hoặc khoảng ngày. Không thấy thư cũ? Bấm **Thử tìm trên máy chủ**.
- **Thao tác với thư:** **Trả lời**, **Trả lời tất cả**, **Chuyển tiếp**, **Lưu trữ**, **Xóa**,
  **Gắn cờ**, **Ghim**, **Gắn nhãn**, **Di chuyển**.
- **Tạm ẩn:** cất thư khỏi Hộp thư đến đến giờ bạn chọn; thư tự quay lại đúng giờ.
- **Dọn thư:** xóa nhanh thư của một người gửi trong thư mục đang mở: xóa tất cả, chỉ giữ thư mới
  nhất, hoặc xóa cả thư sau này. VietMail báo số thư sẽ bị ảnh hưởng trước khi làm.
- **Đọc tập trung:** mở thư toàn màn hình, dễ đọc thư dài.
- **Lời mời họp:** trả lời **Chấp nhận** / **Từ chối** ngay trong thư. Để cuộc họp của Gmail tự hiện trong VietCalendar:
  mở VietCalendar, chọn **+ Thêm lịch** › **Google** và đăng nhập cùng địa chỉ Gmail (trong giai đoạn thử nghiệm,
  địa chỉ này phải nằm trong danh sách người dùng thử của VietCalendar). Chưa nối Google thì bấm
  **Mở trong VietCalendar** rồi nhập tệp `.ics` vừa lưu; đã nối thì không nhập, để cuộc họp không bị trùng.
- **Ảnh từ xa:** được ẩn để người gửi không biết bạn đã mở thư. Bấm **Hiện ảnh** khi cần.
- **Tệp Office và PDF:** mở bằng VietWord, VietCell, VietSlide, VietPDF nếu đã cài từ V-Launcher.
- **Cảnh báo an toàn:** VietMail cảnh báo người gửi giả mạo, liên kết đáng ngờ và chặn tệp nguy hiểm
  (.exe, tệp có macro…). Dấu **Quan trọng** của Gmail chỉ để xem; gắn cờ không đổi dấu này.
- **In:** chọn **In ngay**, hoặc **Xuất bản in (HTML)…** rồi in từ trình duyệt.
- **Đồng bộ:** trạng thái ở thanh trên (**Đã đồng bộ**, **Mất kết nối**, **Cần đăng nhập lại**…).
  Nhấn **F5** để làm mới.

### 4. Soạn và gửi thư

- Bấm **Soạn thư**. Thư nháp tự lưu (**Đã lưu nháp**). Đóng cửa sổ bằng **Lưu và đóng**; mở lại
  trong **Thư nháp** › **Sửa bản nháp**.
- **Đính kèm:** kéo thả tệp vào cửa sổ soạn, hoặc **Đính kèm tệp** / **Đính kèm ảnh**. Thư Gmail tối đa
  25 MB; tệp lớn hơn có thể thay bằng liên kết tải về, ví dụ từ Google Drive.
  Nếu thư nhắc "đính kèm" mà chưa có tệp, VietMail hỏi lại trước khi gửi.
- **Hoàn tác:** sau khi bấm **Gửi**, thư chờ vài giây trong Hộp thư đi; bấm **Hoàn tác** để sửa tiếp.
- **Hẹn giờ gửi:** bấm mũi tên cạnh **Gửi**, chọn một mốc có sẵn (ví dụ **Sáng mai**) hoặc
  **Chọn ngày giờ…** rồi **Hẹn gửi**. Với Gmail, thư chỉ
  được gửi khi VietMail đang mở; nếu lỡ giờ, thư được gửi bù khi mở lại.
- **Chính tả:** từ sai được gạch đỏ, bấm chuột phải để sửa. Cần thêm Tiếng Việt trong Cài đặt Windows ›
  Thời gian và ngôn ngữ › Ngôn ngữ và vùng.
- **Mẫu thư:** **Lưu thư này làm mẫu**, lần sau chọn **Dùng mẫu**.
- **Đọc chính tả bằng giọng nói:** bấm vào ô nội dung thư rồi nhấn **Windows + H**.
  Trên macOS chọn **Đọc chính tả** trong cửa sổ soạn; máy không tự nhận dạng được thì âm thanh được gửi tới Apple.
- **Viết cùng AI:** nhấn **Ctrl+J** trong ô nội dung (xem mục 6).

### 5. Hộp thư đi

Thư chưa gửi được (mất mạng, máy chủ bận) nằm trong **Hộp thư đi** và được gửi tự động khi có mạng.

Nếu VietMail hiện **"Thư có thể đã được gửi. Gửi lại hay bỏ?"**:

1. Bấm **Mở Đã gửi**, tìm thư theo người nhận, tiêu đề và thời gian.
2. Đã có trong Đã gửi: chọn **Bỏ thư**. Chưa có: chọn **Gửi lại**.

VietMail không bao giờ tự gửi lại, để tránh gửi trùng.

### 6. Trợ lý AI

Bật trong **Cài đặt** › **Trợ lý AI**. Mỗi tài khoản thư chọn một trong hai cách kết nối:

- **AI trên máy (CLI):** dùng Claude Code bạn đã đăng nhập trên máy, tính vào gói Claude của bạn,
  không cần khóa. (Codex CLI và Gemini CLI hiện chỉ dùng để **Kiểm tra**.)
- **Khóa API:** dán khóa của Gemini, OpenAI, Claude hoặc DeepSeek. Khóa lưu trong Windows Credential
  Manager; phí tính theo tài khoản API của bạn.

Cách dùng:

- Trong thư đang đọc: **Trợ lý AI** › **Tóm tắt hội thoại**, **Dịch sang tiếng Việt**,
  **Dịch sang tiếng Anh**, **Gợi ý trả lời**.
- Trong cửa sổ soạn: **Ctrl+J**, gõ điều bạn muốn (ví dụ "trả lời đồng ý, lịch sự"). Bôi đen một đoạn
  rồi Ctrl+J để sửa riêng đoạn đó. Bấm **Giữ**, **Thử lại** hoặc **Hoàn tác**.

Thao tác AI chạy ngay khi bạn chọn. Khi tóm tắt, dịch hay gợi ý trả lời, VietMail chỉ gửi phần nội
dung hiển thị của thư, không gửi tệp đính kèm.
Thư mã hóa không bao giờ được gửi tới AI. AI không bao giờ tự gửi thư: luôn đọc lại trước khi gửi.

### 7. Cài đặt

Mở **Cài đặt** ở thanh trên. Menu bên trái gồm:

| Nhóm | Mục |
| --- | --- |
| Thư | **Chung** (giao diện, khung đọc, mật độ…), **Chữ ký**, **Trả lời tự động** |
| Sắp xếp | **Bộ lọc**, **Thao tác nhanh** |
| Bảo vệ & AI | **Trợ lý AI**, **Bảo mật** (chứng thư S/MIME, khóa OpenPGP) |
| Tài khoản | **Tài khoản** (đổi mật khẩu, gỡ tài khoản), **Nâng cao** |

Với Gmail, **Bộ lọc** chỉ chạy khi VietMail đang mở và chỉ với thư mới đến.

### 8. Khi gặp sự cố

| Hiện tượng | Cách xử lý |
| --- | --- |
| **Cần đăng nhập lại** | Gmail: tạo mật khẩu ứng dụng mới, chọn **Nhập mật khẩu ứng dụng mới**. Tài khoản khác: **Cài đặt** › **Tài khoản**. |
| **Mất kết nối** | Kiểm tra mạng. VietMail tự thử lại; nhấn **F5** để thử ngay. |
| Không có gạch đỏ chính tả | Thêm Tiếng Việt vào ngôn ngữ của Windows (mục 4). Trên macOS, cần máy có từ điển tiếng Việt. Bản Linux chưa có. |
| Thư hẹn giờ chưa đi | Với Gmail, VietMail phải đang mở. Thư lỡ giờ được gửi khi mở lại. |
| AI báo **Chưa bật Trợ lý AI** | Bật trong **Cài đặt** › **Trợ lý AI**. |
| AI báo khóa không hợp lệ | Kiểm tra khóa API và số dư tài khoản API của bạn. |
| Cửa sổ trắng hoặc không mở | Chạy `vietmail-desktop.exe --renderer glow` (macOS: `/Applications/VietMail.app/Contents/MacOS/vietmail-desktop --renderer glow` trong Terminal; Linux: `./vietmail-desktop --renderer glow`). |
| Linux báo không lưu được mật khẩu | Mở khóa GNOME Keyring (ứng dụng **Mật khẩu và khóa**) hoặc KWallet, rồi thử lại. |

Vẫn chưa được? Gửi cho nhóm phát triển: ảnh chụp màn hình, các bước đã làm và nội dung trong mục **Chi tiết** của thông báo lỗi.

### 9. Dữ liệu và quyền riêng tư

- Thư, thư nháp và cài đặt lưu trên máy tại `%LOCALAPPDATA%\VietMail` (macOS: `~/Library/Application Support/VietMail`; Linux: `~/.local/share/VietMail`).
- Mật khẩu ứng dụng và khóa API lưu trong Windows Credential Manager (macOS: Keychain; Linux: GNOME Keyring hoặc KWallet), không lưu dạng chữ thường.
- VietMail kết nối trực tiếp tới Gmail; không có máy chủ trung gian nào đọc thư của bạn.
- Gỡ tài khoản trong **Cài đặt** › **Tài khoản**. Để thu hồi quyền phía Google, xóa mật khẩu ứng dụng
  tại [myaccount.google.com/apppasswords](https://myaccount.google.com/apppasswords).

## Cấu trúc Spec

Toàn bộ đặc tả nằm trong thư mục `openspec/`:

- `openspec/config.yaml` — Cấu hình OpenSpec (`spec-driven`) và tech stack Core-first (Ports & Adapters).
- `openspec/changes/email-module-core/proposal.md` — Mục tiêu, phạm vi, 9 nhóm năng lực cốt lõi và các quyết định đã chốt trước khi code.
- `openspec/changes/email-module-core/design.md` — Kiến trúc phân lớp pure-Rust (`ports` L0, giao thức sans-IO, `EngineFacade` bất đồng bộ tách khỏi Frontend, đồng bộ hai chiều & xung đột, Outbox state machine, Windows CNG / rPGP / Gpg4win).
- `openspec/changes/email-module-core/specs/` — 9 file `spec.md` chi tiết (35 requirements, 54 scenarios).
- `openspec/changes/email-module-core/tasks.md` — Checklist triển khai Core-first theo 8 giai đoạn (Phase 0 Spikes → Phase 7 Quality Gates).

## Workspace Rust

Toolchain được pin trong `rust-toolchain.toml` (stable MSVC). Crate nằm trong `crates/` (phân lớp L0–L6), composition root trong `apps/`, công cụ kiểm tra trong `xtask/`.

| Layer | Crate |
|---|---|
| L0 | `core-types`, `ports`, `link`, `confusables` |
| L1 | `model`, `html-blocks`, `search-index` |
| L2 | `mime-codec`, `smime`, `openpgp`, `proto-jmap`, `proto-imap-smtp` |
| L3 | `net`, `storage` |
| L4 | `engine` |
| L5 | `platform-win` (crate duy nhất được dùng `unsafe`, cô lập và kèm `// SAFETY:`), `host` (composition root dùng chung cho CLI và MCP) |
| L6 | `ui-egui` (bản demo desktop, binary `vietmail-desktop`: lớp egui mỏng chỉ gọi `EngineFacade`; bố cục tạm, chỉnh theo thiết kế giao diện chính thức) |
| Apps | `vietmail-cli` (CLI headless JSON), `vietmail-mcp` (cổng MCP stdio) — xem [`docs/engine-api.md`](docs/engine-api.md) |

Chạy độc lập trên Windows bằng `cargo run -p vietmail-ui-egui --bin vietmail-desktop -- --data-dir "<thư mục>"`.
Cách dùng ứng dụng (thêm Gmail, đọc, soạn, Hộp thư đi, AI) xem tại [Hướng dẫn sử dụng](#hướng-dẫn-sử-dụng).
Thư mục dữ liệu đã có tài khoản sẽ mở lại hộp thư cũ.

Bản phát hành không nhúng sẵn Google OAuth client; người dùng thêm tài khoản Gmail thủ công
bằng mật khẩu ứng dụng (IMAP/SMTP). Nút **Đăng nhập với Google** một chạm chỉ hiển thị khi bản dựng
hoặc máy có cấu hình Google Desktop OAuth client (trình duyệt mặc định trả kết quả và VietMail yêu cầu
Windows đưa cửa sổ ứng dụng lên trước; nếu biểu tượng chỉ nhấp nháy trên thanh tác vụ, hãy bấm vào đó).
Với địa chỉ cá nhân `gmail.com` hoặc `googlemail.com`, VietMail chỉ hiện thông báo người gửi ngoài tổ
chức khi đã cấu hình tên miền tổ chức. Khi bên đóng gói muốn bật tùy chọn **Đăng nhập với Google**
một chạm, cần cung cấp OAuth client loại Desktop: VietMail ưu tiên biến môi trường
`VIETMAIL_GOOGLE_CLIENT_ID` và `VIETMAIL_GOOGLE_CLIENT_SECRET`, sau đó đến `google-oauth.json` trong
thư mục dữ liệu, tệp cùng tên cạnh EXE, cuối cùng là cấu hình lúc biên dịch. Không đưa tệp thông tin
đăng nhập vào Git.

Mỗi tài khoản thư có một cấu hình AI riêng trong **Cài đặt › Trợ lý AI**;
đăng nhập Gmail không tự liên kết tài khoản AI. Bản Desktop chỉ kết nối điểm cuối chính thức của
nhà cung cấp, không chạy mô hình cục bộ và không dùng điểm cuối tùy chỉnh, kể cả khi mở hồ sơ cũ
(dữ liệu thư và cấu hình cũ vẫn được giữ an toàn mà không kích hoạt).

Để bật **Liên kết Google Gemini**, quản trị viên tạo OAuth client loại Desktop riêng cho Gemini
và cấu hình ba biến
môi trường `VIETMAIL_GEMINI_CLIENT_ID`, `VIETMAIL_GEMINI_CLIENT_SECRET` và
`VIETMAIL_GEMINI_PROJECT`. Tài khoản cần thuộc một dự án **Google Cloud** đã bật
**Generative Language API** và có quyền sử dụng hạn mức của dự án (`serviceusage.services.use`).
[OAuth Gemini](https://ai.google.dev/gemini-api/docs/oauth) yêu cầu hai phạm vi
`https://www.googleapis.com/auth/cloud-platform` (quyền Google Cloud rộng) và
`https://www.googleapis.com/auth/generative-language.retriever`. Nếu gặp
`ACCESS_TOKEN_SCOPE_INSUFFICIENT`, liên kết lại để xem và cấp các quyền mới.
VietMail dùng các quyền này để gọi Gemini, không yêu cầu quyền Gmail trong luồng này. Nên dùng tài khoản
thử có quyền tối thiểu. Đăng ký Google AI cá nhân không cấp hạn mức cho dự án. Khi liên
kết, ứng dụng gửi một yêu cầu nhỏ để kiểm tra mô hình (không kèm nội dung thư) và có thể phát sinh
chi phí. Nếu liên kết thất bại, phân biệt lỗi làm mới quyền Google với lỗi HTTP 401/403 khi gọi
Gemini. Khi có mã nguyên nhân được nhận diện, ví dụ `SERVICE_DISABLED` hoặc `USER_PROJECT_DENIED`,
hãy ghi lại mã này cùng trạng thái HTTP. Nếu gặp HTTP 429, kiểm tra [hạn mức của dự án và mô hình](https://aistudio.google.com/rate-limit).
HTTP 408/504 cho biết yêu cầu hết thời gian chờ. Với HTTP 503, thử lại sau.
Không chia sẻ khóa, token hay tệp OAuth.

Refresh token được lưu trong kho bí mật của hệ điều hành; thao tác xóa/gỡ liên kết sẽ xóa
thông tin này cục bộ trên máy. Để thu hồi quyền phía Google, vào [kết nối tài khoản](https://myaccount.google.com/connections). Do đăng nhập ChatGPT cần phê duyệt đối tác còn Claude cần máy chủ
backend, ứng dụng không đăng nhập tài khoản ChatGPT/Claude trực tiếp. Thay vào đó có hai cách: chạy
**Claude Code** (hoặc thử Codex CLI / Gemini CLI) mà người dùng đã đăng nhập trên máy, ở chế độ chỉ đọc
trong thư mục tạm trống; hoặc **BYOK** (API key) cho **OpenAI**, **Claude**, **DeepSeek** và **Gemini**
qua điểm cuối chính thức. Thao tác AI chạy ngay khi người dùng chọn (không có hộp thoại xác nhận riêng),
loại tệp đính kèm, chặn thư mã hóa S/MIME hoặc OpenPGP và không bao giờ tự động gửi thư.

Khi chạy độc lập và bỏ `--data-dir`, VietMail dùng `%LOCALAPPDATA%\VietMail`. Bộ vẽ dùng `wgpu` khi có GPU, tự chuyển sang `glow`
(OpenGL) trên Remote Desktop hoặc máy không có GPU; ép bằng `--renderer glow` hoặc `VIETMAIL_RENDERER=glow`
(bản dựng chỉ có `glow`: `--no-default-features`).
Nếu cửa sổ không mở được, hoặc không tạo được thư mục dữ liệu hay phần chạy nền, VietMail hiện hộp
thoại lỗi tiếng Việt kèm cách xử lý, ví dụ thử bộ vẽ còn lại.

Bản Preview nội bộ cho tester dựng với tính năng `preview-profile`:
`cargo build -p vietmail-ui-egui --bin vietmail-desktop --release --locked --features preview-profile`.
Bấm đúp EXE này sẽ mở hồ sơ riêng `%LOCALAPPDATA%\VietMail-Preview-20261215-R3`, bỏ qua `FECO_APP_DATA_DIR`
và không chạm vào `%LOCALAPPDATA%\VietMail`. `--data-dir` (khác rỗng) vẫn được ưu tiên. Nếu không
có `%LOCALAPPDATA%` hợp lệ, app báo lỗi và không mở. Bản dựng thường và bản chạy qua V-Launcher
giữ nguyên hành vi. Không dùng tính năng này cho bản phát hành.

## Đóng gói phát hành Windows x64 cho V-Launcher (F-Eco)

Bản phát hành cho V-Launcher (F-Eco) dùng manifest [`f-app.toml`](f-app.toml) (`id = "vietmail"`,
`version = "0.2.3"`; trên `windows-x64`, `entry = "vietmail-desktop.exe"`) và **bản dựng thường**
(không bật `preview-profile`) để ứng dụng nhận `FECO_APP_DATA_DIR`, hiển thị tiêu đề cửa sổ
`VietMail` và trao đổi mã khởi chạy `FECO_LAUNCH_CODE` ở nền.

Đóng gói và kiểm tra cục bộ lặp lại được (mặc định `--offline --locked -j 2`, không publish, không
ghi đè thư mục đầu ra đã tồn tại và dựng vào `target\launcher-build` để không ghi đè
`target\release\vietmail-desktop.exe`):

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1
# Chỉ kiểm tra manifest f-app.toml:
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -ValidateManifestOnly
# Ký Authenticode bằng chứng thư trong Windows Certificate Store (không truyền mật khẩu hay tệp khóa):
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 `
  -CertThumbprint "<40-hex-SHA1-thumbprint>" `
  -CertStoreLocation CurrentUser `
  -CertStoreName My `
  -TimestampUrl "http://timestamp.digicert.com"
# Kiểm tra và đóng gói lại từ binary đã dựng sẵn:
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -SkipBuild
```

Script thực hiện các bước:
- Kiểm tra `f-app.toml` theo lược đồ F-Eco 1.1 (kể cả độ dài từng dòng `features` ≤ 120 ký tự,
  khớp `version` với `Cargo.toml`, kiểm tra `entry`, `scopes`, `permissions`) và chạy thêm
  `f-dev validate` nếu có sẵn `f-dev` trên `PATH` hoặc truyền qua `-FDevPath`.
- Dựng 3 tệp release thường (`vietmail-desktop.exe`, `vietmail-cli.exe`, `vietmail-mcp.exe`) cho
  đích `x86_64-pc-windows-msvc` với CRT tĩnh (`-C target-feature=+crt-static`, chỉ áp dụng trong
  script đóng gói) trong môi trường sạch (gỡ các biến `VIETMAIL_GOOGLE_*`, `VIETMAIL_GEMINI_*`,
  `FECO_*`; giữ công tắc `-AllowEmbeddedGoogleOAuth` khi bản dựng có chủ đích nhúng OAuth).
  `crates/ui-egui/build.rs` gắn sẵn thông tin phiên bản PE (`VS_VERSION_INFO`) vào `vietmail-desktop.exe`
  bằng `rc.exe` của Windows SDK mà không thêm crate phụ thuộc mới.
- **Ký số Authenticode tùy chọn trước khi băm và nén:** nếu truyền `-CertThumbprint`, script tra cứu
  chứng thư chỉ-đọc trong Windows Certificate Store (`Cert:\<CurrentUser|LocalMachine>\<StoreName>`),
  ký cả 3 tệp `.exe` với máy chủ dấu thời gian RFC 3161 (`-TimestampUrl`) qua `signtool.exe`, rồi
  xác minh chữ ký (`signtool verify /pa` và `Get-AuthenticodeSignature`). Script tuyệt đối không nhận
  mật khẩu hay tệp khóa trên dòng lệnh và không bao giờ tạo hoặc tin cậy chứng thư mới. Nếu không có
  `-CertThumbprint`, script vẫn hoàn tất để kiểm thử cục bộ nhưng báo rõ gói **chưa ký số và không
  thể nộp lên F-Eco**.
- Chạy `cargo xtask release-check --output`, kiểm tra PE x64 (GUI cho desktop, Console cho CLI/MCP),
  liệt kê toàn bộ DLL nhập khẩu để chứng minh không phụ thuộc `VCRUNTIME140.dll`/UCRT động, kiểm tra
  thông tin phiên bản PE trên `vietmail-desktop.exe`, chặn dấu hiệu `preview-profile`, packer và
  thông tin OAuth lọt ngoài ý muốn.
- Gom gói sạch vào `<OutDir>\staging\windows-x64\` chỉ gồm đúng 4 tệp phát hành
  (`vietmail-desktop.exe` ở gốc gói, `vietmail-cli.exe`, `vietmail-mcp.exe`,
  `OFL-be-vietnam-pro.txt`) — không kèm hồ sơ người dùng, `.pdb`, `.env` hay `google-oauth.json` —
  nén `dist\windows-x64.zip` dùng dấu `/`, đối chiếu lại SHA-256 với `release-manifest-preview.json`,
  chạy smoke test ngoại tuyến cho `vietmail-cli.exe` trên thư mục tạm, rồi ghi `SHA256SUMS.txt` và
  `package-report.json`.

**Đăng nhập trên máy sạch và giới hạn trước khi nộp F-Eco:**
- **Thêm tài khoản Gmail:** bản phát hành không nhúng sẵn Google Desktop OAuth client;
  trên máy sạch, người dùng thêm Gmail thủ công qua **Thêm tài khoản Gmail** bằng **Mật khẩu
  ứng dụng** (bật xác minh 2 bước tại tài khoản Google rồi tạo tại `myaccount.google.com/apppasswords`),
  hoặc chọn **Xem thử hộp thư mẫu**. Nút **Đăng nhập với Google** một chạm chỉ xuất hiện khi bản dựng
  hoặc máy cung cấp Google Desktop OAuth client (lúc đó cần trình duyệt mặc định, callback vòng lặp
  `127.0.0.1`, Windows Credential Manager và xác minh phạm vi `https://mail.google.com/` của Google).
- **Liên kết Google Gemini:** 3 biến `VIETMAIL_GEMINI_CLIENT_ID`, `VIETMAIL_GEMINI_CLIENT_SECRET`,
  `VIETMAIL_GEMINI_PROJECT` chỉ đọc lúc chạy và không được F-Launcher tự cấp; thiếu chúng thì chỉ
  dùng được AI BYOK (API key) trong **Cài đặt → AI**.
- **Giới hạn đóng gói hiện tại:** gói cục bộ chưa ký **Authenticode** không thể nộp lên F-Eco
  (máy chủ từ chối với lỗi `invalid_package` và SmartScreen có thể cảnh báo — cần chứng thư ký mã
  hợp lệ trong Windows Certificate Store và truyền `-CertThumbprint`); chưa nhúng biểu tượng `.ico`
  vào EXE vì repo chưa có tệp biểu tượng VietMail đã duyệt; thông báo Windows Toast cần shortcut
  Start Menu có `AppUserModelID` là `VietSoft.VietMail`; các URL `privacy_policy`/`website` phải
  truy cập HTTPS thực tế trước khi gửi duyệt; bản phát hành chính thức cần dựng từ commit sạch đã
  gắn tag.

Cổng chất lượng (chạy trước mỗi commit):

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask layers          # phụ thuộc chỉ trỏ xuống layer thấp hơn + L0–L4 có #![forbid(unsafe_code)]
cargo deny check            # cài: cargo install cargo-deny --locked
```

## Đóng gói bản macOS

Workflow [`macos.yml`](.github/workflows/macos.yml) dựng, đóng gói và chạy thử trên máy Mac của GitHub mỗi khi
`main` thay đổi; gói `vietmail-<phiên bản>-macos-arm64.zip` nằm trong mục Artifacts của lượt chạy. Tự đóng gói
trên máy Mac: xem đầu tệp [`scripts/package-macos.sh`](scripts/package-macos.sh). Gói chỉ ký ad hoc, chưa notarize.

## Đóng gói bản Linux

Workflow [`linux.yml`](.github/workflows/linux.yml) dựng trên Ubuntu 22.04, đóng gói, mở thử và chạy test. Tự đóng gói trên
máy Linux: xem đầu tệp [`scripts/package-linux.sh`](scripts/package-linux.sh). Test cần kho khóa và màn hình, nên chạy qua
[`scripts/test-linux.sh`](scripts/test-linux.sh), ví dụ `scripts/test-linux.sh cargo test --workspace`.

## Phát hành

1. Đổi phiên bản trong `Cargo.toml`, `f-app.toml` và README; chạy `cargo update --workspace` để cập nhật `Cargo.lock`.
2. Thêm mục `## <phiên bản> (<ngày>)` vào [`CHANGELOG.md`](CHANGELOG.md); mục này thành ghi chú phát hành.
3. Khi `main` qua CI, đẩy tag `v<phiên bản>`. Workflow [`release.yml`](.github/workflows/release.yml) dựng gói Windows,
   macOS và Linux, chạy test macOS và Linux, rồi đăng cả ba gói cùng `SHA256SUMS.txt` lên GitHub Releases. Phiên bản có hậu tố, như `1.0.0-beta.2`, được đăng dưới dạng bản thử nghiệm (pre-release).

## Kiểm tra Spec với OpenSpec CLI

```powershell
npm i -g @fission-ai/openspec
openspec validate email-module-core --strict
openspec view
```
