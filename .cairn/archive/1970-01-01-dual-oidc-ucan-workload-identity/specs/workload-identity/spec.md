# Dual OIDC + UCAN Workload Identity Specification Delta

## Purpose

Replace static single-issuer OIDC credentials with a short-lived dual OIDC JWT and UCAN workload identity issuer whose policy, exact candidate/fence binding, TTL bounds, and revocation checks are enforced by pure `no_std + alloc` logic in `kiln-core` and signed with Ed25519 `EdDSA` by `kiln-fleet`.

## ADDED Requirements

### Requirement: Pure no_std workload identity policy enforces allowlists, claim binding, and TTL bounds

r[kiln.sup.wid.nostd_policy] `crates/kiln-core/src/fleet/workload_identity.rs` MUST compile under `#![no_std]` + `alloc` with zero OS clock, filesystem, network, or private-key dependencies, and MUST decide token admission purely from explicit request, allowlist, claim-fence, and revocation inputs.

#### Scenario: Disallowed audience is rejected before signing

r[kiln.sup.wid.audience]
- GIVEN `id_token_audiences` permits only `["https://cache.onix.internal", "sts.amazonaws.com"]`
- WHEN a workload requests a token with `audience = "https://untrusted.example.com"`
- THEN `admit_workload_token_request` fails closed with `WorkloadIdentityError::AudienceNotAllowed` without emitting a `WorkloadTokenPlan`

#### Scenario: Exact repo, rev, candidate_id, and fence binding is required

r[kiln.sup.wid.claim_binding]
- GIVEN a workload token request missing `candidate_id` or presenting `fence = 41` against active claim `fence = 42` for `(repo, rev)`
- WHEN `admit_workload_token_request` evaluates the binding
- THEN admission rejects with `WorkloadIdentityError::InvalidClaimBinding` and refuses to mint either OIDC JWT or UCAN claims

#### Scenario: Requested TTL defaults to 300s and fails closed above 900s

r[kiln.sup.wid.ttl_bounds]
- GIVEN `DEFAULT_WORKLOAD_TOKEN_TTL_SECS = 300` and `MAX_WORKLOAD_TOKEN_TTL_SECS = 900`
- WHEN one request omits `ttl_secs` and another requests `ttl_secs = 901` (or `0`)
- THEN the omitted TTL resolves to `300` seconds while `901` and `0` fail closed with `WorkloadIdentityError::TtlOutOfBounds`

### Requirement: Workload identity admission verifies revocation via revocation-view-core

r[kiln.sup.wid.revocation] `admit_workload_token_request` MUST validate the caller and workload subject against a `revocation-view-core` snapshot requiring `CompletenessObservation::Complete`, `AuthenticityObservation::Verified`, monotonic `SourceGeneration`, and non-expired view time.

#### Scenario: Revoked or untrusted revocation view blocks token issuance

r[kiln.sup.wid.revocation.deny]
- GIVEN a subject marked revoked in `revocation-view-core` OR a snapshot that is `Partial`, `Rejected`, or stale in `SourceGeneration`
- WHEN `POST /v1/workload-identity/token` evaluates admission
- THEN issuance is denied before any Ed25519 signature runs

### Requirement: Fleet shell issues dual Ed25519 OIDC JWT and UCAN tokens with OIDC discovery and JWKS

r[kiln.sup.wid.dual_issuer] `crates/kiln-fleet` MUST sign admitted `WorkloadTokenPlan` payloads using an Ed25519 (`EdDSA`) issuer key and return short-lived OIDC JWT and/or capability-attenuated UCAN tokens bound to `(repo, rev, candidate_id, fence)`.

#### Scenario: Dual issuance produces verifiable OIDC JWT and UCAN sharing identical expiry and bindings

r[kiln.sup.wid.dual_issuer.verify]
- GIVEN an admitted request with `format = "dual"` and `audience = "https://cache.onix.internal"`
- WHEN `POST /v1/workload-identity/token` executes
- THEN both `oidc_jwt` (verifiable via `GET /.well-known/jwks.json` with matching `kid`) and `ucan_token` (with `iss = did:key:...` matching the same Ed25519 public key and `att`/`fct` bound to `(repo, rev, candidate_id, fence)`) are returned with identical `exp`

#### Scenario: OIDC discovery and JWKS endpoints expose EdDSA public metadata only

r[kiln.sup.wid.discovery_jwks]
- GIVEN a running `kiln-fleet` HTTP server
- WHEN a verifier fetches `GET /.well-known/openid-configuration` and follows `jwks_uri` to `GET /.well-known/jwks.json`
- THEN discovery advertises `EdDSA` support and JWKS returns valid OKP `Ed25519` public keys (`kty`, `crv`, `alg`, `kid`, `x`) containing zero private key fields

### Requirement: Workload identity endpoints are registered across CLI, MCP, RPC registry, and authority table

r[kiln.sup.wid.cli_mcp] `kiln-fleet` MUST expose `kiln-fleet id-token` on the CLI and `kiln_fleet_id_token` via MCP, both backed by `POST /v1/workload-identity/token`.

#### Scenario: RPC registry and authority ENTRY_POINTS stay in conformance

r[kiln.sup.wid.registry_conformance]
- GIVEN `FLEET_RPC_REGISTRY` in `crates/kiln-core/src/fleet/rpc_registry.rs` and `ENTRY_POINTS` in `crates/kiln-core/src/implementation/authority/entry_points.rs`
- WHEN the Fleet RPC and authority conformance suites execute
- THEN `POST /v1/workload-identity/token` is present in both tables with `AccessTier::PeerWrite`, CLI verb `id-token`, and MCP tool `kiln_fleet_id_token`, while discovery routes match their configured `PublicRead` tier
