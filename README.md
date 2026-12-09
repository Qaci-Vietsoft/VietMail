# VietMail

**VietMail** — Local-First Desktop Email Client (Windows-first, UI-agnostic Pure Rust Core) trong hệ sinh thái **VietSoft**, kết hợp với mail server tự chủ **Stalwart** và hỗ trợ đa tài khoản ngoài (Gmail, Outlook/M365, email trường học/doanh nghiệp qua IMAP/SMTP).

## Đặc tả OpenSpec (từ đầu đến cuối: MVP → Beta → GA)

Bộ đặc tả đầy đủ nằm trong [`openspec/changes/vietmail/`](openspec/changes/vietmail/) (13 capabilities, 58 requirements, 84 scenarios):

- **Cấu hình & quy chuẩn:** [`openspec/config.yaml`](openspec/config.yaml)
- **Đề xuất & phạm vi (Proposal):** [`openspec/changes/vietmail/proposal.md`](openspec/changes/vietmail/proposal.md)
- **Thiết kế kỹ thuật (Design):** [`openspec/changes/vietmail/design.md`](openspec/changes/vietmail/design.md)
- **Lộ trình triển khai & kiểm thử (Tasks):** [`openspec/changes/vietmail/tasks.md`](openspec/changes/vietmail/tasks.md)

### Danh mục 13 Capabilities (`openspec/changes/vietmail/specs/`)

| # | Capability | Đợt | Đặc tả |
|---|---|---|---|
| 1 | `email-messaging` | MVP / Beta / GA | [spec.md](openspec/changes/vietmail/specs/email-messaging/spec.md) |
| 2 | `multi-account` | MVP / Beta | [spec.md](openspec/changes/vietmail/specs/multi-account/spec.md) |
| 3 | `email-threading` | MVP / GA | [spec.md](openspec/changes/vietmail/specs/email-threading/spec.md) |
| 4 | `folders-labels-rules` | MVP / Beta / GA | [spec.md](openspec/changes/vietmail/specs/folders-labels-rules/spec.md) |
| 5 | `email-search` | MVP / GA | [spec.md](openspec/changes/vietmail/specs/email-search/spec.md) |
| 6 | `compose-automation` | MVP | [spec.md](openspec/changes/vietmail/specs/compose-automation/spec.md) |
| 7 | `spam-phishing-defense` | MVP | [spec.md](openspec/changes/vietmail/specs/spam-phishing-defense/spec.md) |
| 8 | `email-encryption` | Beta | [spec.md](openspec/changes/vietmail/specs/email-encryption/spec.md) |
| 9 | `shared-mailbox` | MVP / Beta | [spec.md](openspec/changes/vietmail/specs/shared-mailbox/spec.md) |
| 10 | `suite-integrations` | MVP / GA | [spec.md](openspec/changes/vietmail/specs/suite-integrations/spec.md) |
| 11 | `ai-and-mcp` | MVP / Beta / GA | [spec.md](openspec/changes/vietmail/specs/ai-and-mcp/spec.md) |
| 12 | `accessibility-speech` | Beta | [spec.md](openspec/changes/vietmail/specs/accessibility-speech/spec.md) |
| 13 | `frontend-ui-shell` | MVP | [spec.md](openspec/changes/vietmail/specs/frontend-ui-shell/spec.md) |

## Kiểm tra tính hợp lệ của OpenSpec

```bash
openspec validate --changes --strict --no-interactive
```
