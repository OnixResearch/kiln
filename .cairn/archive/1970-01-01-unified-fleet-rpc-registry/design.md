## Declarative Registry Model (`kiln-core::fleet::rpc_registry`)

- `AccessTier`: `PublicRead | PeerWrite | OperatorWrite`
  - `PublicRead`: read-only observation endpoints safe for console/CLI/MCP observation.
  - `PeerWrite`: authenticated fleet peer mutations (e.g., claims, machine status telemetry, attempt handoff).
  - `OperatorWrite`: operator-privileged mutations (e.g., cordon, uncordon, taints, disruption budgets, force-clear finalizer, cancel attempt).
- `QueryParamBound`:
  - `Integer { name: &'static str, min: u64, max: u64 }` (e.g., `since`, `wait_ms`, `limit`, `lines`, `up_to_seq`)
  - `Enum { name: &'static str, allowed: &'static [&'static str] }` (e.g., `include`, `format`, `source`)
- `SurfaceExposure`: `Included(&'static str) | Excluded { reason: &'static str }` so omitted CLI/MCP/proxy surfaces are explicit audited decisions rather than accidental drift.
- `RpcEndpointSpec`:
  - `id: &'static str` (stable slug, e.g., `"fleet.machines.cordon"`)
  - `method: HttpMethod` (`Get | Post`)
  - `path_template: &'static str` (e.g., `"/v1/machines/{host}/cordon"`)
  - `access_tier: AccessTier`
  - `authority_class: EntryClass`
  - `cli_verb: SurfaceExposure`
  - `mcp_tool: SurfaceExposure`
  - `web_proxy: SurfaceExposure`
  - `query_bounds: &'static [QueryParamBound]`
- `pub const FLEET_RPC_REGISTRY: &[RpcEndpointSpec]` plus pure `validate_rpc_registry(entries)` checking unique `(method, path_template)`, unique `id`, valid path segments, non-empty `Excluded.reason`, and valid `QueryParamBound` (`min <= max`).

## Pure Path & Query Enforcement

- Pure matcher `match_rpc_endpoint(method, path, query)` matches concrete `/v1/...` paths against `path_template` segments (`{host}`, `{id}`, `{pane}`, literal segments), rejects path traversal / empty segments / unknown query keys, and validates `QueryParamBound` integers and enums against exact named bounds before shell handlers parse or forward requests.
- `crates/kiln-web-service/src/fleet.rs` derives its `/api/fleet/*` -> `/v1/*` proxy allowlist directly from `FLEET_RPC_REGISTRY` entries marked `web_proxy: SurfaceExposure::Included(...)`, retaining strict deny-by-default refusal on any unmatched path, method, or out-of-range query parameter.

## Cross-Surface Conformance Suite

Automated tests enforce complete parity:
1. **API Router Parity**: Every route matched in `kiln-fleet/src/api.rs` (`Service::route`) maps to an entry in `FLEET_RPC_REGISTRY`, and every entry in `FLEET_RPC_REGISTRY` is handled by `Service::route`.
2. **CLI & MCP Parity**: Every `Included` `cli_verb` is accepted by `kiln-fleet/src/cli.rs`, and every `Included` `mcp_tool` is registered in `kiln-fleet/src/mcp.rs` `tools/list` + dispatcher.
3. **Web Proxy Parity**: `kiln-web-service/src/fleet.rs` proxy routing accepts every `Included` `web_proxy` route (within `query_bounds`) and rejects every `Excluded` route or unknown query param.
4. **Authority Parity**: Every `FLEET_RPC_REGISTRY` entry matches the corresponding `FLEET_API` row in `kiln-core::implementation::authority::ENTRY_POINTS`, ensuring `PublicRead` maps to `ObservationOnly` and `PeerWrite`/`OperatorWrite` match their reviewed `EntryClass`.
