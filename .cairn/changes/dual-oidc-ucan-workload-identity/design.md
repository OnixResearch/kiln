## Core / Shell Split

`crates/kiln-core/src/fleet/workload_identity.rs` MUST remain `#![no_std]` + `alloc` with zero `SystemTime`, filesystem, network, or cryptographic private-key imports. The shell (`crates/kiln-fleet`) reads the current Unix timestamp, active Kiln claim fence state, revocation snapshot, and Ed25519 signing keypair, passes pure inputs into `workload_identity`, and signs the returned canonical JWT/UCAN payload descriptors.

## 1. Pure Workload Identity Policy (`crates/kiln-core/src/fleet/workload_identity.rs`)

- **Named Constants**:
  - `DEFAULT_WORKLOAD_TOKEN_TTL_SECS: u64 = 300`
  - `MAX_WORKLOAD_TOKEN_TTL_SECS: u64 = 900`
  - `MAX_AUDIENCE_ALLOWLIST: usize = 64`
  - `MAX_UCAN_CAPABILITIES: usize = 32`
- **Admission Checks (`admit_workload_token_request`)**:
  - Validates `audience` is non-empty and matches an entry in the configured `id_token_audiences` allowlist (exact match, no wildcard fallback).
  - Enforces exact binding to `(repo, rev, candidate_id, fence)`: empty repository slug, invalid/empty revision OID, empty `candidate_id`, or missing/stale claim `fence` (`fence == 0` or mismatched active fence) fails closed before signing.
  - Bounds `requested_ttl_secs`: `None` defaults to `300`, `0` is rejected, and values `> 900` fail closed (or clamp only if explicitly permitted; default policy rejects out-of-range requests > `MAX_WORKLOAD_TOKEN_TTL_SECS` with typed `WorkloadIdentityError::TtlOutOfBounds`).
  - Evaluates caller/subject revocation using `revocation-view-core` (`CompletenessObservation::Complete` and `AuthenticityObservation::Verified`, monotonic `SourceGeneration`, non-expired snapshot) via the shared `kiln-core::fleet::admission` helpers; revoked, stale, partial, or unverified revocation views deny issuance.
- **Pure Outputs**:
  - Emits `WorkloadTokenPlan` containing canonical OIDC claims (`iss`, `sub`, `aud`, `iat`, `exp`, `jti` derived via BLAKE3 domain-tagged framing, plus structured `kiln` claim `{ repo, rev, candidate_id, fence }`) and canonical UCAN envelope claims (`iss` `did:key:...`, `aud`, `exp`, `nbf`, `att` capabilities scoped to `kiln://<repo>@<rev>#<candidate_id>`, `fct` `{ fence }`).

## 2. Ed25519 Signing, JWKS & OIDC Discovery (`crates/kiln-fleet`)

- **Key Management (`crates/kiln-fleet/src/workload_identity.rs`)**:
  - Loads or generates an Ed25519 (`EdDSA`) signing keypair configured for the Fleet issuer, deriving deterministic `kid` (base64url BLAKE3/JWK thumbprint) and `did:key` (`z6Mk...` multicodec Ed25519 public key) for UCAN `iss`.
  - Exports standard RFC 8037 OKP JWKS entries (`kty: "OKP"`, `crv: "Ed25519"`, `alg: "EdDSA"`, `use: "sig"`, `kid`, `x`) with zero private key material (`d` omitted).
- **HTTP Endpoints (`crates/kiln-fleet/src/api.rs` & `server.rs`)**:
  - `GET /.well-known/openid-configuration`: public read (`AccessTier::PublicRead`), returning `issuer`, `jwks_uri`, `id_token_signing_alg_values_supported: ["EdDSA"]`, `subject_types_supported: ["public"]`, `claims_supported`, and `response_types_supported: ["id_token"]`.
  - `GET /.well-known/jwks.json`: public read (`AccessTier::PublicRead`), returning `{ "keys": [...] }` with `Cache-Control` bounded to key rotation interval.
  - `POST /v1/workload-identity/token`: authenticated peer/workload write (`AccessTier::PeerWrite`), accepting `{ audience, repo, rev, candidate_id, fence, ttl_secs?, format?: "dual" | "oidc" | "ucan", capabilities? }` and returning `{ oidc_jwt?, ucan_token?, kid, issued_at, expires_at, jti }`.

## 3. CLI, MCP, and Registry Conformance

- **Registry Alignment**:
  - Register `POST /v1/workload-identity/token` in `FLEET_RPC_REGISTRY` (`crates/kiln-core/src/fleet/rpc_registry.rs`) with `AccessTier::PeerWrite`, CLI verb `id-token`, and MCP tool `kiln_fleet_id_token`.
  - Register `/v1/workload-identity/token` in `ENTRY_POINTS` (`crates/kiln-core/src/implementation/authority/entry_points.rs`) with matching authority role entry so `store.rs` and conformance tests pass without drift.
- **CLI & MCP (`crates/kiln-fleet/src/cli.rs`, `mcp.rs`)**:
  - `kiln-fleet id-token --audience <aud> --repo <owner/repo> --rev <oid> --candidate-id <id> --fence <u64> [--ttl-secs <u64>] [--format dual|oidc|ucan]`
  - MCP tool `kiln_fleet_id_token` forwards identical validated parameters to `POST /v1/workload-identity/token`.
