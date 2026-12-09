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

Chạy bản demo (Windows): `cargo run -p vietmail-ui-egui --bin vietmail-desktop -- --data-dir <thư mục>`. Lần đầu,
thư mục trống được tạo sẵn hộp thư mẫu ngoại tuyến `an.nguyen@vietsoft.vn` (hội thoại, thư lừa đảo, bản tin, tệp
đính kèm nguy hiểm, thư rác); nút **+ Tài khoản** thêm tài khoản thật (Gmail bằng mật khẩu ứng dụng, IMAP/SMTP khác,
Stalwart JMAP). Bỏ `--data-dir` thì dùng `%LOCALAPPDATA%\VietMail`. Bộ vẽ: `wgpu` khi có GPU, tự chuyển sang `glow`
(OpenGL) trên Remote Desktop hoặc máy không có GPU; ép bằng `--renderer glow` hoặc `VIETMAIL_RENDERER=glow`
(bản dựng chỉ có `glow`: `--no-default-features`).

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
