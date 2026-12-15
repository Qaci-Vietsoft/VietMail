# VietMail

Phân hệ **Email Core (Windows-first, pure Rust, UI-agnostic)** kết hợp mail server tự chủ **Stalwart**, thiết kế theo phương pháp Spec-Driven Development với [OpenSpec](https://openspec.dev/).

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
Khi chưa có tài khoản, chọn **Đăng nhập với Google** rồi cấp quyền trong trình duyệt mặc định.
Khi trình duyệt trả kết quả, VietMail yêu cầu Windows đưa cửa sổ ứng dụng lên trước.
Nếu biểu tượng VietMail chỉ nhấp nháy trên thanh tác vụ, hãy bấm vào đó để quay lại.
VietMail tự nhận địa chỉ Gmail. Chọn **Xem thử hộp thư mẫu** nếu muốn tạo dữ liệu mẫu ngoại tuyến.
Thư mục đã có tài khoản sẽ mở lại hộp thư cũ. Dùng **+ Tài khoản** để thêm tài khoản khác.
Khi đăng nhập lại, chọn đúng địa chỉ cũ để giữ nguyên hộp thư và thư nháp.

Trong danh sách hội thoại, dấu **Quan trọng** do Gmail đồng bộ chỉ để xem.
Thao tác gắn cờ không thay đổi dấu này. Với địa chỉ cá nhân `gmail.com` hoặc `googlemail.com`,
VietMail chỉ hiện thông báo người gửi ngoài tổ chức khi đã cấu hình tên miền tổ chức.
Các cảnh báo giả mạo và liên kết đáng ngờ vẫn hoạt động.

Khi đóng cửa sổ soạn, chuyển sang nháp khác hoặc thoát ứng dụng theo cách thông thường,
VietMail đợi đính kèm xong và lưu thay đổi trên máy. Nếu lưu lỗi, cửa sổ soạn vẫn mở.
Để tiếp tục soạn, chọn thư trong **Thư nháp** rồi bấm **Sửa bản nháp**. Chức năng này
cần bản nháp đã lưu trên máy. Hãy bấm **Lưu nháp** trước khi buộc dừng ứng dụng.

Trong **Hộp thư đi**, nếu chưa xác định được thư đã gửi thành công hay chưa, hãy mở
**Thư đã gửi** trên máy chủ và đối chiếu người nhận, tiêu đề cùng thời gian. Sau khi
đối chiếu, đánh dấu xác nhận và chọn **Xác nhận đã gửi** hoặc **Gửi lại**. Nếu vẫn
chưa chắc, giữ nguyên thư trong hàng đợi để tránh gửi trùng.

Bên đóng gói cần cung cấp OAuth client loại Desktop. VietMail ưu tiên biến môi trường
`VIETMAIL_GOOGLE_CLIENT_ID` và `VIETMAIL_GOOGLE_CLIENT_SECRET`, sau đó đến `google-oauth.json` trong
thư mục dữ liệu, tệp cùng tên cạnh EXE, cuối cùng là cấu hình lúc biên dịch. Nếu thiếu cấu hình,
hãy báo bên phát hành. Không đưa tệp thông tin đăng nhập vào Git.

Trong bản Preview Windows, mỗi tài khoản thư có một cấu hình AI riêng trong **Cài đặt → AI**;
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
backend, hiện tại ứng dụng chỉ hỗ trợ thêm **BYOK** (API key tùy chọn) cho **OpenAI**, **Claude**,
**DeepSeek** và **Gemini** qua điểm cuối chính thức. Mọi thao tác AI đọc nội dung thư đều yêu cầu người dùng xác
nhận tường minh trước khi gửi, mặc định loại tệp đính kèm, chặn thư mã hóa S/MIME hoặc OpenPGP và
không bao giờ tự động gửi thư.

Khi chạy độc lập và bỏ `--data-dir`, VietMail dùng `%LOCALAPPDATA%\VietMail`. Bộ vẽ dùng `wgpu` khi có GPU, tự chuyển sang `glow`
(OpenGL) trên Remote Desktop hoặc máy không có GPU; ép bằng `--renderer glow` hoặc `VIETMAIL_RENDERER=glow`
(bản dựng chỉ có `glow`: `--no-default-features`).
Nếu cửa sổ không mở được, hoặc không tạo được thư mục dữ liệu hay phần chạy nền, VietMail hiện hộp
thoại lỗi tiếng Việt kèm cách xử lý, ví dụ thử bộ vẽ còn lại.

Bản Preview nội bộ cho tester dựng với tính năng `preview-profile`:
`cargo build -p vietmail-ui-egui --bin vietmail-desktop --release --locked --features preview-profile`.
Bấm đúp EXE này sẽ mở hồ sơ riêng `%LOCALAPPDATA%\VietMail-Preview-20261214-R2`, bỏ qua `FECO_APP_DATA_DIR`
và không chạm vào `%LOCALAPPDATA%\VietMail`. `--data-dir` (khác rỗng) vẫn được ưu tiên. Nếu không
có `%LOCALAPPDATA%` hợp lệ, app báo lỗi và không mở. Bản dựng thường và bản chạy qua V-Launcher
giữ nguyên hành vi. Không dùng tính năng này cho bản phát hành.

## Đóng gói phát hành Windows x64 cho V-Launcher (F-Eco)

Bản phát hành cho V-Launcher (F-Eco) dùng manifest [`f-app.toml`](f-app.toml) (`id = "vietmail"`,
`version = "0.1.0"`, nền tảng `windows-x64`, `entry = "vietmail-desktop.exe"`) và **bản dựng thường**
(không bật `preview-profile`) để ứng dụng nhận `FECO_APP_DATA_DIR`, hiển thị tiêu đề cửa sổ
`VietMail` và trao đổi mã khởi chạy `FECO_LAUNCH_CODE` ở nền.

Đóng gói và kiểm tra cục bộ lặp lại được (mặc định `--offline --locked -j 2`, không publish, không
ghi đè thư mục đầu ra đã tồn tại và dựng vào `target\launcher-build` để không ghi đè
`target\release\vietmail-desktop.exe`):

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1
# Chỉ kiểm tra manifest f-app.toml:
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -ValidateManifestOnly
# Kiểm tra và đóng gói lại từ binary đã dựng sẵn:
powershell -ExecutionPolicy Bypass -File scripts/package-launcher.ps1 -SkipBuild
```

Script thực hiện các bước:
- Kiểm tra `f-app.toml` theo lược đồ F-Eco 1.1 (kể cả độ dài từng dòng `features` ≤ 120 ký tự,
  khớp `version` với `Cargo.toml`, kiểm tra `entry`, `scopes`, `permissions`) và chạy thêm
  `f-dev validate` nếu có sẵn `f-dev` trên `PATH` hoặc truyền qua `-FDevPath`.
- Dựng 3 tệp release thường (`vietmail-desktop.exe`, `vietmail-cli.exe`, `vietmail-mcp.exe`) trong
  môi trường sạch (gỡ các biến `VIETMAIL_GOOGLE_*`, `VIETMAIL_GEMINI_*`, `FECO_*`), chạy
  `cargo xtask release-check --output`, kiểm tra PE x64 (GUI cho desktop, Console cho CLI/MCP),
  chặn dấu hiệu `preview-profile`, packer và thông tin OAuth lọt ngoài ý muốn.
- Gom gói sạch vào `<OutDir>\staging\windows-x64\` chỉ gồm đúng 4 tệp phát hành
  (`vietmail-desktop.exe` ở gốc gói, `vietmail-cli.exe`, `vietmail-mcp.exe`,
  `OFL-be-vietnam-pro.txt`) — không kèm hồ sơ người dùng, `.pdb`, `.env` hay `google-oauth.json` —
  nén `dist\windows-x64.zip` dùng dấu `/`, đối chiếu lại SHA-256 với `release-manifest-preview.json`,
  chạy smoke test ngoại tuyến cho `vietmail-cli.exe` trên thư mục tạm, rồi ghi `SHA256SUMS.txt` và
  `package-report.json`.

**Điều kiện OAuth trên máy sạch và giới hạn trước khi nộp F-Eco:**
- **Gmail OAuth 1 chạm:** trên máy sạch, nếu bản dựng không nhúng Google Desktop OAuth client
  (`VIETMAIL_GOOGLE_CLIENT_ID`/`VIETMAIL_GOOGLE_CLIENT_SECRET` lúc build phát hành có kiểm soát)
  và máy không có `google-oauth.json` (trong `FECO_APP_DATA_DIR`, `%LOCALAPPDATA%\VietMail` hoặc
  cạnh `vietmail-desktop.exe`) hay biến môi trường tương ứng, màn hình đầu tiên sẽ báo lỗi đóng gói
  cho nút **Đăng nhập với Google** (người dùng vẫn dùng được **Xem thử hộp thư mẫu** hoặc
  **Tài khoản khác…**). Ngoài ra máy sạch cần trình duyệt mặc định, cho phép callback vòng lặp
  `127.0.0.1`, Windows Credential Manager hoạt động, và Google OAuth client phải vượt qua xác minh
  của Google cho phạm vi `https://mail.google.com/` nếu phát hành rộng rãi (chế độ Testing chỉ cho
  tài khoản thử nghiệm và refresh token hết hạn sau 7 ngày).
- **Liên kết Google Gemini:** 3 biến `VIETMAIL_GEMINI_CLIENT_ID`, `VIETMAIL_GEMINI_CLIENT_SECRET`,
  `VIETMAIL_GEMINI_PROJECT` chỉ đọc lúc chạy và không được F-Launcher tự cấp; thiếu chúng thì chỉ
  dùng được AI BYOK (API key) trong **Cài đặt → AI**.
- **Giới hạn đóng gói hiện tại:** binary cục bộ chưa ký **Authenticode** (máy chủ F-Eco từ chối
  gói Windows chưa ký với lỗi `invalid_package` và SmartScreen có thể cảnh báo); bản dựng MSVC mặc
  định liên kết CRT động nên máy sạch có thể cần **Visual C++ Redistributable x64**; EXE chưa gắn
  version resource/icon nhúng và thông báo Windows Toast cần shortcut Start Menu có
  `AppUserModelID` là `VietSoft.VietMail`; các URL `privacy_policy`/`website` phải truy cập HTTPS
  thực tế trước khi gửi duyệt; bản phát hành chính thức cần dựng từ commit sạch đã gắn tag.

Cổng chất lượng (chạy trước mỗi commit):

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask layers          # phụ thuộc chỉ trỏ xuống layer thấp hơn + L0–L4 có #![forbid(unsafe_code)]
cargo deny check            # cài: cargo install cargo-deny --locked
```

## Kiểm tra Spec với OpenSpec CLI

```powershell
npm i -g @fission-ai/openspec
openspec validate email-module-core --strict
openspec view
```
