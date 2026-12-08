# VietMail

Ứng dụng Email Desktop (Windows-first, pure Rust) kết hợp mail server tự chủ **Stalwart**, thiết kế theo phương pháp Spec-Driven Development với [OpenSpec](https://openspec.dev/).

## Cấu trúc Spec

Toàn bộ đặc tả nằm trong thư mục `openspec/`:

- `openspec/config.yaml` — Cấu hình OpenSpec (`spec-driven`) và tech stack dự án.
- `openspec/changes/email-module-core/proposal.md` — Mục tiêu, phạm vi và 9 nhóm tính năng cốt lõi.
- `openspec/changes/email-module-core/design.md` — Kiến trúc phân lớp pure-Rust (`egui`/`eframe` + `wgpu`, `rustls`, RustCrypto, `pgp` rPGP) và thiết kế tích hợp Stalwart.
- `openspec/changes/email-module-core/specs/` — 9 file `spec.md` chi tiết (32 requirements, 44 scenarios).
- `openspec/changes/email-module-core/tasks.md` — Checklist triển khai theo 10 giai đoạn.

## Kiểm tra Spec với OpenSpec CLI

```powershell
npm i -g @fission-ai/openspec
openspec validate email-module-core
openspec view
```
