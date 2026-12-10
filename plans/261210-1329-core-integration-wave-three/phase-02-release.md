# Release verification and workspace gates

- Inspect the F-Launcher manifest and TUF target metadata read-only. Implement `cargo xtask release-check` with the existing layer checker and workspace SHA-256 dependency. Verify the Windows executables and bundled font notice, then optionally emit an unsigned preview.
- Document the label query, host configuration, and release command in [Engine API](../../docs/engine-api.md).
- Run focused tests, all four workspace gates, and the release check over real builds. Confirm the UI diff is empty, then commit on the assigned branch.
