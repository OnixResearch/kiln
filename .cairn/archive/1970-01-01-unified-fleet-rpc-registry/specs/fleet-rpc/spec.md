# Unified Fleet RPC Registry Specification Delta

## Purpose

Establish a single declarative source of truth (`FLEET_RPC_REGISTRY`) in `kiln-core::fleet` for every `/v1/*` Fleet endpoint—covering HTTP method, path template, `AccessTier`, CLI verb, MCP tool, web proxy exposure, query parameter bounds, and `authority::ENTRY_POINTS` classification—enforced by automated cross-crate conformance tests.

## ADDED Requirements

### Requirement: FLEET_RPC_REGISTRY defines every /v1/* endpoint declaratively in pure core

r[kiln.fleet.rpc_registry.catalog] `kiln-core::fleet` MUST export `FLEET_RPC_REGISTRY` in `#![no_std]` + `alloc` with a unique `(method, path_template)` and `id` for every `/v1/*` endpoint, its `AccessTier` (`PublicRead | PeerWrite | OperatorWrite`), explicit `SurfaceExposure` for CLI, MCP, and web proxy, `authority::EntryClass`, and `query_bounds`.

r[kiln.fleet.rpc_registry.query_bounds] `match_rpc_endpoint` MUST enforce declared `QueryParamBound` rules (allowed parameter names, inclusive integer `[min..=max]` bounds, and allowed enum literals) purely before any shell executes the request.

#### Scenario: Out-of-bounds or undeclared query parameter is rejected purely

r[kiln.fleet.rpc_registry.query_bounds.rejected]
- GIVEN `/v1/watch` declares `since` and `wait_ms` with bounded integer ranges in `FLEET_RPC_REGISTRY`
- WHEN a caller requests `GET /v1/watch?wait_ms=99999999` or `GET /v1/watch?unknown=1`
- THEN `match_rpc_endpoint` rejects the request before dispatching to `kiln-fleet` or forwarding through the web proxy

### Requirement: Shell surfaces and authority table maintain strict parity with the registry

r[kiln.fleet.rpc_registry.surface_parity] Conformance tests MUST verify bidirectional 1:1 coverage between `FLEET_RPC_REGISTRY` and `kiln-fleet/src/api.rs` (`Service::route`), `kiln-fleet/src/cli.rs`, and `kiln-fleet/src/mcp.rs` for every `Included` endpoint.

r[kiln.fleet.rpc_registry.proxy_parity] `crates/kiln-web-service/src/fleet.rs` MUST allow only `/v1/*` routes marked `web_proxy: SurfaceExposure::Included` in `FLEET_RPC_REGISTRY` and refuse all `Excluded` or unregistered routes.

r[kiln.fleet.rpc_registry.authority_parity] Every entry in `FLEET_RPC_REGISTRY` MUST match its corresponding `FLEET_API` row in `kiln_core::implementation::authority::ENTRY_POINTS` without tier or `EntryClass` contradiction.

#### Scenario: Adding an unregistered route or omitting an Included surface fails conformance

r[kiln.fleet.rpc_registry.surface_parity.drift_rejected]
- GIVEN a new `/v1/example` route is added to `kiln-fleet/src/api.rs` without a matching `FLEET_RPC_REGISTRY` entry (or marked `mcp_tool: Included` without registering the tool in `mcp.rs`)
- WHEN the Fleet RPC conformance suite runs
- THEN the conformance test fails, naming the missing or mismatched endpoint ID and surface
