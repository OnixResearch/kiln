## Why

Kiln's Fleet API currently authenticates callers solely by network address (loopback or `tailscale whois` via `PeerIdentity`), and `kiln-fleet` CLI callers must explicitly supply `--server` or `KILN_FLEET_SERVER` for every repository. This creates three gaps compared with full multi-tenant CI control planes: (1) automation workers, external CI runners, and non-tailnet operators lack scoped, revocable, least-privilege API credentials, (2) pull-request and patch runs from untrusted external contributors lack an interactive approval gate before consuming build capacity or secrets, and (3) developers working across multiple repositories and Kiln servers lack automatic repository-to-server discovery.

## What Changes

- Add pure `no_std + alloc` scoped token and PR approval models in `crates/kiln-core/src/fleet/tokens.rs`: `kiln_...` tokens hashed at rest with domain-tagged BLAKE3, role-based scopes (`Admin | RepoWriter | PrAuthor | ReadOnly`), optional repository globs, TTL expiry, `revocation-view-core` revocation checks, and an interactive `PrApprovalLedger` gating untrusted contributors against configured `trusted_associations`.
- Add normalized SQLite tables (`fleet_api_tokens`, `fleet_pr_approvals`, `nix_build_reuse`) to `crates/kiln-implementer/src/lib.rs` while preserving rollback-journal compatibility (`Implementer::open_read_only`).
- Expose `GET /v1/tokens`, `POST /v1/tokens`, `POST /v1/tokens/{id}/revoke`, `GET /v1/approvals`, and `POST /v1/approvals/{id}/approve` in `crates/kiln-fleet`, accept `Authorization: Bearer kiln_...` alongside Tailscale `PeerIdentity`, and maintain strict `ENTRY_POINTS` and `FLEET_RPC_REGISTRY` parity (with CLI and MCP coverage).
- Extend `crates/kiln-fleet/src/client.rs` with multi-server remote auto-discovery from `~/.config/kiln/hosts.toml` (matching `remotes = ["github.com/OnixResearch/*"]` globs against normalized `git`/`jj` origin remotes), honoring strict precedence `--server` > `KILN_FLEET_SERVER` > `git config kiln.url` > `~/.config/kiln/hosts.toml`.

## Impact

- **Crates**: `crates/kiln-core`, `crates/kiln-implementer`, `crates/kiln-fleet`.
- **Core / Shell boundary**: Token validation, scope/repo matching, `revocation-view-core` evaluation, and `PrApprovalLedger` transitions remain pure `no_std + alloc` in `crates/kiln-core/src/fleet/tokens.rs`; `kiln-implementer` owns normalized SQLite tables; `kiln-fleet` owns HTTP auth headers, `tailscale whois`, and local config/git/jj remote discovery.
- **Security & compatibility**: Raw `kiln_...` secrets are never stored or logged after issuance; existing Tailscale peer auth and rollback-journal SQLite readers (`open_read_only`) continue working without migration breakage.
- **Testing**: Pure unit tests for token hashing/scopes/expiry/revocation and PR contributor gating, SQLite schema + `open_read_only` tests, HTTP Bearer + Tailscale auth tests, `FLEET_RPC_REGISTRY` / `ENTRY_POINTS` parity tests, and `client.rs` precedence/glob discovery tests.
