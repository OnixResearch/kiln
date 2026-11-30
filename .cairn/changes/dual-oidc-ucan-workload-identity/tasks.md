## Phase 1: Pure Workload Identity Core (`kiln-core`)

- [ ] [serial] Create `crates/kiln-core/src/fleet/workload_identity.rs` (`#![no_std]` + `alloc`) defining `DEFAULT_WORKLOAD_TOKEN_TTL_SECS` (`300`), `MAX_WORKLOAD_TOKEN_TTL_SECS` (`900`), audience allowlist validation (`id_token_audiences`), exact `(repo, rev, candidate_id, fence)` claim binding, and `WorkloadTokenPlan` (OIDC + UCAN descriptors). r[kiln.sup.wid.nostd_policy] r[kiln.sup.wid.audience] r[kiln.sup.wid.claim_binding] r[kiln.sup.wid.ttl_bounds]
- [ ] [parallel] Integrate `revocation-view-core` verification into `admit_workload_token_request` so revoked subjects or stale/partial/unverified revocation views fail closed before token planning. r[kiln.sup.wid.revocation]
- [ ] [parallel] Register `POST /v1/workload-identity/token` in `crates/kiln-core/src/fleet/rpc_registry.rs` (`FLEET_RPC_REGISTRY`) and `crates/kiln-core/src/implementation/authority/entry_points.rs` (`ENTRY_POINTS`) and export `workload_identity` from `crates/kiln-core/src/fleet/mod.rs`. r[kiln.sup.wid.registry_conformance]

## Phase 2: Ed25519 Issuer, HTTP Discovery, CLI & MCP (`kiln-fleet`)

- [ ] [serial] Implement Ed25519 `EdDSA` signing, `kid` derivation, `did:key` UCAN issuer formatting, and RFC 8037 OKP JWKS export in `crates/kiln-fleet/src/workload_identity.rs`. r[kiln.sup.wid.dual_issuer] r[kiln.sup.wid.discovery_jwks]
- [ ] [parallel] Wire `GET /.well-known/openid-configuration`, `GET /.well-known/jwks.json`, and `POST /v1/workload-identity/token` in `crates/kiln-fleet/src/api.rs` and `crates/kiln-fleet/src/server.rs`, checking active Kiln claim fence ownership before invoking core admission. r[kiln.sup.wid.discovery_jwks] r[kiln.sup.wid.claim_binding] r[kiln.sup.wid.dual_issuer]
- [ ] [parallel] Add `kiln-fleet id-token` subcommand in `crates/kiln-fleet/src/cli.rs` and `kiln_fleet_id_token` tool in `crates/kiln-fleet/src/mcp.rs`. r[kiln.sup.wid.cli_mcp]

## Phase 3: Conformance & Negative Tests

- [ ] [serial] Add pure `no_std` unit tests in `crates/kiln-core/src/fleet/workload_identity_tests.rs` covering valid dual issuance, disallowed audience, stale/missing `(repo, rev, candidate_id, fence)`, TTL = `0` / `> 900` rejection, and `revocation-view-core` revoked/stale/partial/unverified denials. r[kiln.sup.wid.audience] r[kiln.sup.wid.claim_binding] r[kiln.sup.wid.ttl_bounds] r[kiln.sup.wid.revocation]
- [ ] [serial] Add `kiln-fleet` integration and conformance tests verifying OIDC discovery JSON, JWKS signature verification on emitted OIDC JWTs and UCAN tokens, CLI/MCP parity, and `FLEET_RPC_REGISTRY` + `ENTRY_POINTS` conformance. r[kiln.sup.wid.dual_issuer] r[kiln.sup.wid.discovery_jwks] r[kiln.sup.wid.cli_mcp] r[kiln.sup.wid.registry_conformance]
