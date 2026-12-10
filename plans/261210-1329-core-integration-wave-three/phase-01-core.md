# Label queries and host adapters

- Follow [Engine API](../../docs/engine-api.md) and the existing engine threading, host config and shell-free launcher patterns.
- Add the query in `crates/engine`, test keyword and mailbox labels across folders, and expose it through `apps/vietmail-cli` and `apps/vietmail-mcp`. Group eligible mail before filtering conversations and sorting or paginating them.
- Wire the optional `crates/host` calendar and proofing adapters into `Host::open`. Carry calendar approval through the existing port with a default method. Publish each complete calendar handoff with an atomic directory rename. Cap proofing request and response bytes and terminate timed-out subprocesses.
- Check both adapters through the engine using a temporary data directory and test executable, including absent configuration, delivery errors, and real registration through `Host::open`.
