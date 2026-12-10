# Host authentication and launcher session

- Reuse `net` PKCE, refresh, and transport credentials from `host` and `vietmail-cli`. Keep the existing server constructors and persist optional OAuth metadata with the server. Keep secrets in the vault and verify auth, rotation, and restart against a stand-in.
- Match the local F-Eco Rust SDK's two-step launch-code exchange and `/v1/me` contract. Test discovery, exchange, identity, typed failures, and standalone launch.
