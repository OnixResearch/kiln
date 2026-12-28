# Wave 15 Kiln Zero-Trust P2P Builder Pool Specification Delta

## Purpose

Provide relay-first Iroh NAT traversal, single-use multi-device enrollment, and `#![no_std]` fleet equivocation quarantine & cgroup lending cap governance for Zero-Trust P2P Nix/Mantle builder pools.

## ADDED Requirements

### Requirement: Iroh dialer uses relay-first rendezvous, bounded liveness eviction, and single-use link codes

r[derive.p2p_pool.iroh_nat_dialer] `kiln-adapter-iroh::nat_dialer` MUST construct relay-only `EndpointAddr` targets without direct IP addresses, evict and explicitly close unresponsive pooled connections within `LIVENESS_PROBE_TIMEOUT` (2s), and enforce single-use 600-second TTL device link codes with member/device revocation.

### Requirement: Fleet governance enforces cgroup lending bounds and bit-for-bit equivocation quarantine

r[derive.p2p_pool.fleet_quarantine_caps] `kiln-fleet-core::p2p_builder_pool` MUST validate `LendingCapSpec` fail-closed (`cpus`, `memory_mib`, `max_jobs`), compute checked systemd `CPUQuota`, quarantine conflicting builders upon bit-for-bit output mismatch, and rank member requests by decaying milli-credit without starvation.

### Requirement: Typed Lattice Wave 15 DAG verifies all three repositories

r[derive.p2p_pool.wave15_dag] `workflows/derive-world-wave15-p2p-builder-pool.ncl` MUST verify `mantle`, `kiln`, and `onix-core/modules/p2p-builder-pool` and gate `WAVE15_VERDICT=PASS` on `EQUIVOCATION_GUARD=ENFORCED`.

#### Scenario: Builder equivocation triggers deterministic quarantine

- GIVEN two P2P builders returning divergent output hashes for the same fixed derivation
- WHEN `kiln-fleet-core::p2p_builder_pool` reconciles the receipts
- THEN the conflicting builder is quarantined fail-closed and `EQUIVOCATION_GUARD=ENFORCED` prevents acceptance
