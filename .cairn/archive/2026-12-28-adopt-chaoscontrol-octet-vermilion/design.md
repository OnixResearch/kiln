## Multi-Tier Assurance Architecture

Kiln's assurance stack pairs four complementary layers without adding runtime dependencies to `kiln-core`:

1. **Pure Core Simulation (`crates/kiln-sim`)**: Fast single-process `XorShift64` + `VirtualClock` over `kiln-core::fleet` (`claims`, `drift`, `scheduling`, `finalizers`, `watch`, `admission`).
2. **Full-Stack Deterministic VMM Chaos (`chaoscontrol`)**: Deterministic x86_64 KVM VMM executing real `kiln-fleet` + SQLite WAL + `onix-deploy` + microVM workers under controlled fault injection.
3. **Pairwise Differential Parity (`differential-execution-harness`)**: Cross-backend execution equivalence checks.
4. **Static Checked Rust & Formal Proofs (`octet` + `vermilion`)**: Evidence-backed `cargo octet check` + Lean 4 / Verus proofs of `kiln-core` safety invariants.

## 1. Full-Stack VMM Chaos (`chaoscontrol`)

- **Targets**: `kiln-fleet` daemon, `kiln-implementer` SQLite WAL store, `onix-deploy` post-switch probe/status reporting, and `kiln-microvm` / `kiln-onixos-worker`.
- **Fault Matrix**:
  - Crash/power-loss injection during SQLite WAL checkpoint, `controls.json` / `capture.rs` publication, and mid-rollout `onix-deploy` switch.
  - Virtual clock jumps/skew across multi-host leases (`claim` TTLs, `stale_status_after_ms`), network partition/packet drop between `kiln-fleet` and workers, and transient `ENOSPC`/`EIO`.
- **Oracle & Replay**:
  - Evaluates the same invariant set as `kiln-sim::check_invariants` (claim mutual exclusion, fence/`rv` monotonicity, FDB quorum, finalizer terminal safety) after recovery and replays any failing schedule deterministically from `(seed, fault_schedule)`.

## 2. Differential Parity (`differential-execution-harness`)

- **Storage Parity (Blob vs Normalized SQLite WAL)**:
  - Replays randomized `FleetState` mutation and watch sequences concurrently against the legacy `"fleet"` JSON blob driver and the normalized WAL table driver (`fleet_claims`, `fleet_watch_log`, `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_cordons`, `fleet_taints`, `fleet_finalizers`), asserting byte-canonical `ContentId` and `WatchRing` parity on every step.
- **Build Execution Parity (Lattice vs Hosted vs Local Nix)**:
  - Submits identical pinned candidate derivations (`kiln-core::gating` exact-revision candidates) across `kiln-adapter-lattice`, `kiln-hosted`, and `kiln-nix-build`, comparing normalized output manifests, failure classes, and receipt digests while allowing only declared non-semantic timestamps/host metadata to vary.

## 3. Checked Rust Gate (`octet`)

- **Scope**: Workspace crates (`default-members` and excluded adapters via `--workspace`).
- **Evidence Flow**:
  - `cargo octet check` verifies checked arithmetic/bounds/contract annotations across workspace crates and produces a BLAKE3-addressed evidence bundle (crate set, Rust toolchain `1.97.1`, check status) stored as a non-mutating verification artifact for Kiln candidate gating.

## 4. Formal Proofs (`vermilion`)

- **Artifacts**: `verification/vermilion/` (Lean 4 / Verus models separated from `crates/kiln-core`).
- **Proved Theorems**:
  1. **Claim Exclusivity**: No two `Active` `FleetClaim` records held by distinct sessions can overlap on `(target, path)` at any reachable state.
  2. **Fence & `rv` Monotonicity**: Every claim renewal, release, or watch-log append strictly increases `fence` / `rv`, and stale-fence/stale-generation operations leave state unchanged.
  3. **FDB Quorum Preservation**: `admit_disruption` never admits a cordon/drain that violates `min_available` or `max_unavailable` for any `FleetDisruptionBudget`.
  4. **Finalizer Terminal Safety**: No attempt transitions to terminal `Deleted` while non-empty finalizer obligations remain unsatisfied, unless explicitly force-cleared with an audit record.
- **Correspondence Check**: Automated schema/constant parity check ensures `MAX_WATCH_RING_EVENTS`, `MAX_FINALIZER_ATTEMPTS`, `ClaimState`, and `AttemptLifecyclePhase` stay synchronized with `crates/kiln-core/src/fleet/`.
