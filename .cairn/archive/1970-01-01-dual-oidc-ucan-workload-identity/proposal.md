## Why

CI builds, Nix deployment hooks, and agent workers running under Kiln frequently need short-lived federated credentials for cloud KMS, binary caches, OCI registries, and external APIs without distributing static long-lived secrets or copying `adeci/nixbot`'s static single-issuer OIDC model. Static OIDC configuration cannot bind credentials to Kiln's exact candidate-set identity, active Kiln claim fence, or live `revocation-view-core` revocation watermark, and it lacks UCAN capability delegation for offline/peer verification.

## What Changes

- Add a pure `no_std + alloc` workload identity policy kernel in `crates/kiln-core/src/fleet/workload_identity.rs` validating requested audiences against `id_token_audiences`, binding exact `(repo, rev, candidate_id, fence)` claims, bounding TTLs (`DEFAULT_WORKLOAD_TOKEN_TTL_SECS = 300`, `MAX_WORKLOAD_TOKEN_TTL_SECS = 900`), and checking operator/workload revocation via `revocation-view-core`.
- Implement dual-format token issuance in `crates/kiln-fleet` emitting both standard OIDC JWTs (signed with Ed25519 `EdDSA`) and capability-attenuated UCAN tokens from the same verified request context.
- Expose OIDC discovery and token endpoints in `crates/kiln-fleet`: `GET /.well-known/openid-configuration`, `GET /.well-known/jwks.json`, and `POST /v1/workload-identity/token` with Ed25519 JWKS public-key export and key-rotation metadata (`kid`).
- Add `kiln-fleet id-token` CLI subcommand and corresponding MCP tool, and register `/v1/workload-identity/token` in `crates/kiln-core/src/implementation/authority/entry_points.rs` (`ENTRY_POINTS`) and `crates/kiln-core/src/fleet/rpc_registry.rs` (`FLEET_RPC_REGISTRY`).

## Impact

- **Crates**: `crates/kiln-core`, `crates/kiln-fleet`, `crates/kiln-web-service` (RPC registry conformance).
- **Core/Shell boundary**: All admission, audience matching, TTL clamping, claim-binding, and `revocation-view-core` verification reside in `#![no_std]` + `alloc` `kiln-core`; key storage, Ed25519 signing, wall-clock `iat`/`exp`, and HTTP/CLI/MCP transport stay in `kiln-fleet`.
- **Security**: Eliminates static bearer secrets in CI jobs and binds every short-lived OIDC JWT and UCAN token to an exact repository revision, candidate identity, active fence, and non-revoked principal.
- **Testing**: Positive and negative `no_std` unit tests for audience rejection, TTL bounds, missing/stale fence binding, and `revocation-view-core` denials, plus `kiln-fleet` JWKS/OIDC/UCAN signature verification and `FLEET_RPC_REGISTRY` / `ENTRY_POINTS` conformance tests.
