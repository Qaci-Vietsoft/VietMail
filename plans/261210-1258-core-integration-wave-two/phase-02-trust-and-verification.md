# Invoice trust and transport verification

- Extract seller and tax-authority certificates within the existing XML limits. Check document-signing chains through the same OS and configured root service as S/MIME. Preserve invoice metadata and expose per-signer status. Test with generated three-certificate chains.
- Extend loopback JMAP and IMAP/SMTP workflows and update `docs/engine-api.md` and `docs/scenario-traceability.md`. Run the Windows workspace gates and confirm the diff excludes the UI crate.
