# Core integration wave two

Status: Complete.

- [Host authentication and launcher session](phase-01-host-authentication.md)
- [Invoice trust and transport verification](phase-02-trust-and-verification.md)

Acceptance requires both phases, the four Windows workspace gates, an untouched `crates/ui-egui/`, and a local commit on the assigned branch.

Windows verification passed. The workspace suite recorded 583 passed, zero failed, and three ignored. Clippy, layer verification, and Cargo Deny also exited successfully. The diff excludes the UI crate. Live provider and Stalwart verification remain open.
