# N0 Chaos, Gossip Presence, RCAN Delegation & HCloud Specification Delta

## Purpose

Add a real-network Linux netns impairment tier (`patchbay`) in `kiln-sim`, adopt `iroh-gossip` + `iroh-smol-kv` for ephemeral signed P2P liveness/cache presence in `kiln-adapter-swarm` without weakening SQLite claim fencing, adopt `rcan` short-lived Ed25519 capability delegation in `kiln-fleet/src/workload_identity.rs`, and wire an opt-in `hcloud` `ComputeProvisioner` in `kiln-fleet/src/autoscaler.rs`.

## ADDED Requirements

### Requirement: kiln-sim exercises real Iroh NAT and impairment topologies on Linux via patchbay

r[kiln.n0.chaos_p2p.patchbay] `kiln-sim` MUST provide a Linux-gated (`cfg(target_os = "linux")`) `patchbay 0.8` network-namespace harness validating real `iroh` QUIC connectivity under `nftables` NATs, `tc` packet loss/latency impairment, and link partitions while leaving deterministic `SimWorld` execution untouched.

#### Scenario: Asymmetric NAT and UDP impairment trigger relay fallback without losing session invariants

r[kiln.n0.chaos_p2p.patchbay.fallback]
- GIVEN two `iroh` endpoints isolated behind `patchbay` symmetric/restricted NAT namespaces with direct UDP path impairment
- WHEN an exchange runs under the `kiln-sim` netns chaos tier
- THEN endpoints fall back to the configured relay or recover upon partition heal without violating framing or admission invariants

### Requirement: P2P gossip and smol-kv handle ephemeral presence only and never authoritative claims

r[kiln.n0.chaos_p2p.gossip_presence] `kiln-adapter-swarm` MAY replicate ephemeral worker liveness and cache presence hints via `iroh-gossip` and `iroh-smol-kv` with Ed25519 signature verification, bounded payload limits, and hard TTL expiry (`MAX_EPHEMERAL_PRESENCE_TTL_MS`).

#### Scenario: Authoritative fenced claims remain isolated from gossip state

r[kiln.n0.chaos_p2p.gossip_presence.no_fenced_authority]
- GIVEN a gossip peer broadcasting an arbitrary or forged claim-like KV entry over `iroh-smol-kv`
- WHEN `kiln-adapter-swarm` processes incoming gossip state
- THEN unsigned or expired entries are rejected and no fenced claim lease in Kiln's durable SQLite authority is created, extended, or overridden

### Requirement: WorkloadIdentityIssuer supports short-lived attenuated rcan delegations

r[kiln.n0.chaos_p2p.rcan_delegation] `kiln-fleet/src/workload_identity.rs` MUST issue and verify short-lived `rcan 0.4` Ed25519 capability delegations (`<= MAX_DELEGATION_TTL_MS`) with explicit audience pinning, strict scope attenuation, and zeroized key-byte bridging across `ed25519-dalek` versions.

#### Scenario: Escalated or expired rcan delegation is rejected at verification

r[kiln.n0.chaos_p2p.rcan_delegation.attenuation]
- GIVEN a root capability scoped to `"fleet:read"` and a child `rcan` delegation claiming `"fleet:admin"` or carrying `expires_at <= now`
- WHEN `WorkloadIdentityIssuer` verifies the delegation chain
- THEN verification fails closed before granting any workload action

### Requirement: Hetzner Cloud autoscaling provisioner is opt-in and rustls-only

r[kiln.n0.chaos_p2p.hcloud_provisioner] `kiln-fleet/src/autoscaler.rs` MAY expose a `HetznerCloudProvisioner` implementing `ComputeProvisioner` (`ComputeProviderKind::CloudApi`) ONLY behind an off-by-default `hcloud-provisioner` Cargo feature using `hcloud 0.27` (`default-features = false, features = ["rustls-tls"]`), with `plan_compute_scale` admission gating every API mutation.

#### Scenario: Unconfigured autoscaler fails closed without invoking cloud APIs

r[kiln.n0.chaos_p2p.hcloud_provisioner.fail_closed]
- GIVEN `kiln-fleet` built with or without `hcloud-provisioner` and no explicit Hetzner Cloud credentials configured
- WHEN `scale_up` or `scale_down` is requested on a pool
- THEN `FailClosedProvisioner` rejects the mutation with `compute_provisioner_unavailable` before any network request is made

### Requirement: Core crates remain pure no_std and free of P2P, netns, and cloud SDK deps

r[kiln.n0.chaos_p2p.core_isolation] `onix-kiln-core` MUST remain `#![no_std]` with `alloc` only and MUST NOT depend directly or transitively on `patchbay`, `iroh-gossip`, `iroh-smol-kv`, `rcan`, or `hcloud`.
