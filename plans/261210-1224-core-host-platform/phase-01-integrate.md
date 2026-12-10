# Implementation and verification

- Split engine secure-mail dependencies by protocol and keep the five-field `HostOptions` literal compatible. Exercise each protocol independently.
- Keep Windows system verification first and retry against configured roots for unanchored chains. Exercise a three-certificate chain with software keys and test token status mapping separately from hardware verification.
- Wire desktop-only print and notification adapters in host. Pass the engine-rendered page through a dedicated temporary directory to the Windows preview association. Verify the renderer boundary and path handling.
- Resolve the launcher path without mutating environment variables in tests. Make the invoice and MDN fixtures accessible through the CLI and verify them through the real engine and store.
- Update the API guide and OpenSpec with the scope of local verification. Record hardware, interactive Windows and server checks separately where they remain open.
- Keep `crates/ui-egui/` out of the patch. Reverting the feature commit restores the previous wiring and commands, and no data migration is required.

## Verification

| Command | Windows result |
| --- | --- |
| `cargo test --workspace` | Exit 0, 81 suites, 574 passed, 0 failed, 3 ignored |
| `cargo clippy --workspace --all-targets -- -D warnings` | Exit 0, `Finished dev profile` |
| `cargo xtask layers` | Exit 0, `layers: OK (22 crates, dependencies point downward, L0-L4 forbid unsafe)` |
| `cargo deny check` | Exit 0, `advisories ok, bans ok, licenses ok, sources ok` |

The focused tests exercise S/MIME signing, verification, encryption and decryption without a PGP provider, OpenPGP with S/MIME omitted, and the missing-agent error for outgoing and incoming OpenPGP. They also cover selecting an existing S/MIME key, configured PEM and DER roots for a three-certificate chain, expiry and EKU checks, CNG token status mapping, static print files and their paths, launcher data directory resolution, and CLI invoice and MDN workflows. Existing tests cover weak CMS algorithms and forwarding the print document through `EngineFacade`.

The coordinator chose `platform_failure {service: gpg_agent}` for a missing Gpg4win agent to preserve the capability enum consumed by the current desktop branch. The existing MCP tool list reads and searches the seeded messages. Invoice detection and CSV/JSON export use CLI queries.

## Pending checks

- Verify Windows toast delivery with a shortcut registered for `VietSoft.VietMail` and perform an interactive print preview and print on an installed desktop.
- Verify production NEAC and domestic CA chains, physical USB tokens and legacy CSP compatibility. Tests exercise software CNG keys, synthetic chains, and simulated provider return codes.
- Verify live MDN delivery with Stalwart. The new offline demo exercises the receipt request and local outbox.
