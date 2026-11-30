## Phase 1: Pure Registry & Query/Path Validator

- [x] [serial] Define `AccessTier`, `HttpMethod`, `QueryParamBound`, `SurfaceExposure`, `RpcEndpointSpec`, `FLEET_RPC_REGISTRY`, `validate_rpc_registry`, and `match_rpc_endpoint` in `crates/kiln-core/src/fleet/rpc_registry.rs` (`#![no_std]` + `alloc`). r[kiln.fleet.rpc_registry.catalog] r[kiln.fleet.rpc_registry.query_bounds]
- [x] [serial] Add positive and negative core unit tests covering unique `(method, path_template)`, valid `min <= max` bounds, parameter matching, and rejection of unknown query keys or out-of-range integers. r[kiln.fleet.rpc_registry.query_bounds] r[kiln.fleet.rpc_registry.query_bounds.rejected]

## Phase 2: Shell Integration

- [ ] [parallel] Refactor `crates/kiln-web-service/src/fleet.rs` allowlist routing to delegate validation to `FLEET_RPC_REGISTRY` without touching frozen `*.js` files. r[kiln.fleet.rpc_registry.proxy_parity]
- [ ] [parallel] Enforce `AccessTier` and `QueryParamBound` checks via `match_rpc_endpoint` in `crates/kiln-fleet/src/api.rs` and align `cli.rs` / `mcp.rs` dispatch metadata. r[kiln.fleet.rpc_registry.surface_parity] r[kiln.fleet.rpc_registry.authority_parity]

## Phase 3: Cross-Surface Conformance Tests

- [ ] [serial] Add bidirectional conformance tests checking `FLEET_RPC_REGISTRY` against `kiln-fleet/src/api.rs`, `cli.rs`, `mcp.rs`, `kiln-web-service/src/fleet.rs`, and `authority::ENTRY_POINTS` (`FLEET_API`), including negative tests for unregistered routes and tier mismatches. r[kiln.fleet.rpc_registry.surface_parity] r[kiln.fleet.rpc_registry.proxy_parity] r[kiln.fleet.rpc_registry.authority_parity] r[kiln.fleet.rpc_registry.surface_parity.drift_rejected]
