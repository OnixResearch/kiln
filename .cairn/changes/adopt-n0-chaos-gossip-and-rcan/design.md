## Real-Network Chaos Tier (`patchbay 0.8` in `kiln-sim`)

- Keep `kiln-sim`'s existing deterministic in-memory simulation (`SimWorld`, `run_simulation`, `differential_execution_core`) completely platform-independent and fast.
- Add a Linux-only, feature/target-gated (`#[cfg(target_os = "linux")]` + optional `netns-chaos` feature or integration test target) `patchbay 0.8.0` tier in `crates/kiln-sim` creating unprivileged Linux userns/netns topologies (`nftables` NAT models, `tc` qdisc latency/loss/bandwidth shaping, and partition injection) to exercise real `iroh` hole-punching, relay fallback, and `guest_move` reconnect behavior.
- `patchbay 0.8.0` remains strictly isolated in `kiln-sim` (`dev-dependencies` or feature-gated shell module) so `onix-kiln-core` and default non-Linux builds never require Linux netlink/userns privileges.

## Ephemeral P2P Presence (`iroh-gossip` + `iroh-smol-kv` in `kiln-adapter-swarm`)

- **Authority Split**:
  - **Authoritative fenced claims, leases, fences, and work ownership** stay 100% in Kiln's durable SQLite authority (`kiln-fleet` / `kiln-implementer`) and NNTP/Kiln claim reconciliation (`kiln-fleet/src/swarm.rs`). P2P gossip MUST NEVER grant, extend, or override a fenced claim.
  - **Ephemeral presence & cache hints**: `kiln-adapter-swarm` adds an opt-in gossip/KV plane using `iroh-gossip 0.103.0` + `iroh-smol-kv 0.5.0` for signed `(PublicKey, key) -> SignedValue(ts, val, ed25519_sig)` worker heartbeats, readiness hints, and cache-warmth presence with hard TTL expiry (`MAX_EPHEMERAL_PRESENCE_TTL_MS`) and bounded key/value limits (`MAX_PRESENCE_KEYS`, `MAX_PRESENCE_VALUE_BYTES`).
- **Dependency Notes**:
  - `iroh-gossip 0.103.0` (`net` feature) and `iroh-smol-kv 0.5.0` require `iroh >= 1.4` (provided by Phase 1's `iroh 1.5.0`) and `tokio ^1.54` (`Cargo.lock` bump `1.53.3 -> 1.54.1`).
  - Disable `iroh-smol-kv`'s `filter-parser` default feature unless needed (`default-features = false`) to avoid pulling `peg` and `chrono`.

## Short-Lived Capability Delegation (`rcan` in `kiln-fleet/src/workload_identity.rs`)

- Extend `WorkloadIdentityIssuer` in `crates/kiln-fleet/src/workload_identity.rs` with short-lived `rcan 0.4.1` `Delegation<C>` issuance and verification for worker/deploy capability attenuation (`Capability::permits`, strict audience pinning, monotonic scope narrowing, and bounded TTL `<= MAX_DELEGATION_TTL_MS`).
- **Cryptographic Crate Boundary (`ed25519-dalek` 2.2.0 vs 3.0.0)**:
  - `kiln-fleet` currently uses workspace `ed25519-dalek = "=2.2.0"`, while `rcan 0.4.1` (and `iroh 1.5.0` / `iroh-smol-kv 0.5.0`) depend on `ed25519-dalek 3.0.0`.
  - Bridge the two crate versions exclusively through explicit 32-byte seed/public-key serialization (`SigningKey::to_bytes()` / `VerifyingKey::to_bytes()`) inside a narrow adapter helper in `workload_identity.rs`, zeroizing temporary key bytes on drop (`zeroize`), rather than forcing a workspace-wide `ed25519-dalek` flag-day upgrade across `ucan`, `radicle-crypto`, and `artifact-auth-ed25519`.
- Keep `rcan` delegations ephemeral (short-lived in-memory/wire tokens only) while `0.4.x` matures, never persisting `rcan` binary encodings as long-lived on-disk authority state.

## Opt-In Hetzner Cloud `ComputeProvisioner` (`hcloud` in `kiln-fleet/src/autoscaler.rs`)

- Note crate identity: the maintained Hetzner Cloud Rust SDK on crates.io is `hcloud` (`0.27.0`, `MIT OR Apache-2.0`; `hcloud-rust` does not exist on crates.io).
- Wire `HetznerCloudProvisioner` implementing `kiln_fleet::autoscaler::ComputeProvisioner` (`ComputeProviderKind::CloudApi`) behind an off-by-default Cargo feature (`hcloud-provisioner = ["dep:hcloud"]`) in `crates/kiln-fleet/Cargo.toml`, configuring `hcloud = { version = "=0.27.0", default-features = false, features = ["rustls-tls"], optional = true }`.
- `default-features = false` + `rustls-tls` avoids pulling `native-tls`/OpenSSL and reuses `reqwest 0.13.5` + `rustls 0.23.46` already in `Cargo.lock`.
- Require explicit API token via `credential-broker` / zeroized configuration and enforce `MAX_POOL_WORKERS` + `plan_compute_scale` pure admission before issuing any Hetzner API call; default unconfigured setups continue returning `FailClosedProvisioner`.
