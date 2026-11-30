## Why

Kiln's deterministic chaos simulator (`crates/kiln-sim`) currently exercises pure `kiln-core::fleet` state machines in memory without testing real QUIC NAT hole-punching, relay fallback, packet loss, or partitions across Linux network namespaces. Simultaneously, `crates/kiln-adapter-swarm` relies on periodic NNTP/CLI polling (`WINDOW_REFRESH_MS = 30_000`) even for ephemeral worker liveness and cache presence, `crates/kiln-fleet/src/workload_identity.rs` issues root Ed25519 OIDC/JWT workload tokens without chained short-lived capability attenuation, and `crates/kiln-fleet/src/autoscaler.rs` defines `ComputeProvisioner` (`ComputeProviderKind::CloudApi`) with only `LocalMicroVmProvisioner` and `FailClosedProvisioner`.

## What Changes

- Add a Linux network-namespace real-network NAT/impairment integration tier to `crates/kiln-sim` using `patchbay 0.8.0` (`MIT OR Apache-2.0`, Linux-only) to test real `iroh` hole-punching, relay fallback, packet loss/latency impairment, and `guest_move` reconnects.
- Add `iroh-gossip 0.103.0` + `iroh-smol-kv 0.5.0` ephemeral signed P2P liveness and cache presence to `crates/kiln-adapter-swarm`, strictly scoped to non-authoritative presence/telemetry while keeping authoritative fenced claims and durable authority state in Kiln's SQLite authority.
- Adopt `rcan 0.4.1` in `crates/kiln-fleet/src/workload_identity.rs` for short-lived Ed25519 delegated capability attenuation (`Delegation<C>` with expiry, audience, and strict subset attenuation), bridged cleanly across Kiln's `ed25519-dalek 2.2.0` vs `rcan`'s `ed25519-dalek 3.0.0` boundary.
- Add an opt-in feature-gated `hcloud 0.27.0` (`default-features = false, features = ["rustls-tls"]`) Hetzner Cloud `ComputeProvisioner` implementation in `crates/kiln-fleet/src/autoscaler.rs` behind `hcloud-provisioner`, preserving `FailClosedProvisioner` as the default when unconfigured.

## Impact

- **Crates**: `Cargo.toml`, `crates/kiln-sim`, `crates/kiln-adapter-swarm`, and `crates/kiln-fleet` (`workload_identity.rs`, `autoscaler.rs`).
- **Core/Shell boundary**: `onix-kiln-core` (`#![no_std]` + `alloc`) remains zero-I/O and never imports `patchbay`, `iroh-gossip`, `iroh-smol-kv`, `rcan`, or `hcloud`; authoritative claim fencing remains in SQLite (`kiln-implementer` / `kiln-fleet`).
- **Compatibility**: Adopting `iroh-gossip 0.103.0` and `iroh-smol-kv 0.5.0` requires bumping `tokio` in `Cargo.lock` from `1.53.3` to `>= 1.54.0` (`1.54.1`). `rcan 0.4.1` and `iroh-smol-kv 0.5.0` use `ed25519-dalek 3.0.0` (already in `Cargo.lock` via `iroh`), requiring an explicit `[u8; 32]` key-material bridge with `kiln-fleet`'s `ed25519-dalek = "=2.2.0"`. `hcloud 0.27.0` must use `default-features = false, features = ["rustls-tls"]` (matching `reqwest 0.13` + `rustls 0.23.46`).
- **Testing**: Linux-gated `patchbay` NAT/impairment chaos tests, `iroh-smol-kv` signature/TTL and authoritative-claim-isolation tests, `rcan` attenuation/expiry rejection tests, and feature-gated `hcloud` `ComputeProvisioner` mock/fail-closed tests.
