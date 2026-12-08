# VietMail

Phân hệ **Email Core (Windows-first, pure Rust, UI-agnostic)** kết hợp mail server tự chủ **Stalwart**, thiết kế theo phương pháp Spec-Driven Development với [OpenSpec](https://openspec.dev/).

## Cấu trúc Spec

Toàn bộ đặc tả nằm trong thư mục `openspec/`:

- `openspec/config.yaml` — Cấu hình OpenSpec (`spec-driven`) và tech stack Core-first (Ports & Adapters).
- `openspec/changes/email-module-core/proposal.md` — Mục tiêu, phạm vi, 9 nhóm năng lực cốt lõi và các quyết định đã chốt trước khi code.
- `openspec/changes/email-module-core/design.md` — Kiến trúc phân lớp pure-Rust (`ports` L0, giao thức sans-IO, `EngineFacade` bất đồng bộ tách khỏi Frontend, đồng bộ hai chiều & xung đột, Outbox state machine, Windows CNG / rPGP / Gpg4win).
- `openspec/changes/email-module-core/specs/` — 9 file `spec.md` chi tiết (35 requirements, 54 scenarios).
- `openspec/changes/email-module-core/tasks.md` — Checklist triển khai Core-first theo 8 giai đoạn (Phase 0 Spikes → Phase 7 Quality Gates).

## Kiểm tra Spec với OpenSpec CLI

```powershell
npm i -g @fission-ai/openspec
openspec validate email-module-core --strict
openspec view
```
