## Why

Every new `/v1/*` Fleet endpoint currently has to be wired independently across five separate places: `crates/kiln-fleet/src/api.rs` (`Service::route`), `crates/kiln-fleet/src/cli.rs`, `crates/kiln-fleet/src/mcp.rs`, `crates/kiln-web-service/src/fleet.rs` (console proxy allowlist), and `crates/kiln-core/src/implementation/authority.rs` (`ENTRY_POINTS` / `FLEET_API`). Without a single declarative registry in `kiln-core::fleet`, endpoints drift silently between the HTTP server, CLI, MCP server, web proxy allowlist, and authority audit table, risking unproxied features, missing MCP/CLI coverage, or mismatched query bounds and access tiers.

## What Changes

- Add a declarative `FLEET_RPC_REGISTRY` slice (and pure validation/matching helpers) inside `kiln-core::fleet` (`no_std + alloc`) describing every `/v1/*` RPC endpoint with:
  - HTTP `method` (`GET` | `POST`) and structured `path_template` (e.g., `/v1/machines/{host}/cordon`)
  - `AccessTier` (`PublicRead` | `PeerWrite` | `OperatorWrite`)
  - Optional/required `cli_verb`, `mcp_tool`, and `web_proxy_pattern` (explicitly marking endpoints intentionally excluded from a surface)
  - Declarative `query_bounds` (allowed query keys, integer min/max bounds, and enum values)
  - Corresponding `authority::EntryClass` link for `ENTRY_POINTS` parity
- Wire `crates/kiln-web-service/src/fleet.rs` proxy allowlist matching and `crates/kiln-fleet/src/api.rs` query-parameter bound checks to consult the registry descriptors rather than duplicating ad-hoc pattern tables.
- Add automated conformance tests verifying bidirectional 1:1 coverage between `FLEET_RPC_REGISTRY` and:
  1. `crates/kiln-fleet/src/api.rs` (`Service::route`)
  2. `crates/kiln-fleet/src/cli.rs` (`USAGE` and subcommand dispatch)
  3. `crates/kiln-fleet/src/mcp.rs` (`tools/list` / tool dispatch)
  4. `crates/kiln-web-service/src/fleet.rs` (web proxy allowlist)
  5. `crates/kiln-core/src/implementation/authority.rs` (`ENTRY_POINTS` for `FLEET_API`)

## Impact

- **Crates**: `crates/kiln-core/src/fleet/`, `crates/kiln-fleet/src/{api,cli,mcp}.rs`, `crates/kiln-web-service/src/fleet.rs`, `crates/kiln-conformance/`.
- **Core/Shell boundary**: `FLEET_RPC_REGISTRY`, `RpcEndpointSpec`, `AccessTier`, `QueryParamBound`, and pure URL/query matching live in `#![no_std]` `kiln-core::fleet`; HTTP dispatch, CLI, MCP, and web proxy remain thin shells.
- **Vanilla-JS freeze**: Zero edits to frozen `crates/kiln-web-service/src/*.js`.
- **Testing**: Positive and negative conformance tests proving every `/v1/*` route, CLI verb, MCP tool, proxy pattern, query bound, and `ENTRY_POINTS` row matches `FLEET_RPC_REGISTRY`, and failing on unregistered routes, out-of-bounds query params, or tier mismatches.
