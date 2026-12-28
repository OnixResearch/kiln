# Full-Stack Chaos, Checked Rust, Differential Parity, and Formal Proofs Specification Delta

## Purpose

Pair `kiln-sim`'s pure-core deterministic simulation with full-stack deterministic KVM chaos testing (`chaoscontrol`), cross-backend differential parity (`differential-execution-harness`), checked-Rust gating (`octet`), and machine-checked formal invariants (`vermilion`) while keeping `kiln-core` free of verification runtime dependencies.

## ADDED Requirements

### Requirement: ChaosControl executes deterministic x86_64 KVM chaos over real fleet shells

r[kiln.eco.assurance.chaoscontrol] `chaoscontrol` MUST run real `kiln-fleet`, SQLite WAL, `onix-deploy`, and microVM worker binaries inside a deterministic x86_64 KVM VMM and assert `kiln-sim`'s safety invariants across crash, clock-skew, and partition faults.

#### Scenario: Power-loss fault mid-WAL or deploy recovers without invariant violation

r[kiln.eco.assurance.chaoscontrol.crash]
- GIVEN a multi-node `chaoscontrol` VMM cluster running `kiln-fleet`, SQLite WAL, and an active `onix-deploy` rollout
- WHEN `chaoscontrol` injects an abrupt power loss during a SQLite WAL write or post-switch report and restarts the node
- THEN recovered state satisfies active claim mutual exclusion, monotonic `rv`/fence ordering, FDB quorum limits, and finalizer terminal safety

#### Scenario: Failing VMM chaos schedule replays deterministically from seed

r[kiln.eco.assurance.chaoscontrol.replay]
- GIVEN a `chaoscontrol` run that detects an invariant violation under seed `S` and fault schedule `F`
- WHEN the harness re-runs with the recorded `(S, F)` tuple
- THEN the identical instruction/fault sequence executes and reproduces the exact violation trace

### Requirement: Differential execution harness proves storage and build backend parity

r[kiln.eco.assurance.differential] `differential-execution-harness` MUST verify semantic equivalence across paired storage drivers (monolithic blob vs normalized SQLite WAL) and paired build backends (Lattice vs `kiln-hosted` vs local `kiln-nix-build`).

#### Scenario: Blob and normalized SQLite WAL drivers produce identical state and watch streams

r[kiln.eco.assurance.differential.sqlite]
- GIVEN an identical randomized sequence of claim, spec, status, cordon, taint, and finalizer mutations
- WHEN `differential-execution-harness` executes the sequence against both the legacy `"fleet"` blob store and the normalized SQLite WAL store
- THEN both drivers yield identical canonical `ContentId` digests, `WatchEvent` streams, and error dispositions

#### Scenario: Lattice, hosted, and local Nix execution agree on candidate-bound verdicts

r[kiln.eco.assurance.differential.build]
- GIVEN an exact-revision candidate derivation dispatched across `kiln-adapter-lattice`, `kiln-hosted`, and `kiln-nix-build`
- WHEN `differential-execution-harness` compares normalized build outputs and failure classes
- THEN matching verdicts pass parity and any semantic divergence fails closed with a diagnostic diff

### Requirement: Workspace crates pass evidence-backed cargo octet check gating

r[kiln.eco.assurance.octet] Workspace CI gates MUST execute `cargo octet check` across `kiln` crates and emit deterministic BLAKE3-addressed evidence bundles without altering `kiln-core` `no_std` purity.

#### Scenario: Octet gate emits verifiable evidence and blocks unchecked violations

r[kiln.eco.assurance.octet.gate]
- GIVEN the Kiln workspace compiled with `cargo octet check`
- WHEN all checked-Rust obligations succeed
- THEN an evidence bundle pinned by BLAKE3 digest is produced, whereas any unchecked contract violation fails the gate non-zero

### Requirement: Vermilion formally proves core kiln-core safety invariants

r[kiln.eco.assurance.vermilion] `vermilion` MUST maintain machine-checked Lean 4 / Verus proofs of `kiln-core::fleet`'s safety invariants under `verification/` and reject unaligned `kiln-core` model drift.

#### Scenario: Formal proof establishes active claim exclusivity and fence monotonicity

r[kiln.eco.assurance.vermilion.claims]
- GIVEN the `vermilion` formal model of `kiln-core::fleet::{claims, watch}`
- WHEN Lean 4 / Verus checks the inductive step and initial-state theorems
- THEN it proves no two active claims with distinct owners overlap and every transition preserves strict `fence` and `rv` monotonicity

#### Scenario: Formal proof establishes FDB quorum preservation and finalizer terminal safety

r[kiln.eco.assurance.vermilion.fdb_finalizers]
- GIVEN the `vermilion` formal model of `kiln-core::fleet::{scheduling, finalizers}`
- WHEN Lean 4 / Verus checks cordon admission and finalizer lifecycle transitions
- THEN it proves `admit_disruption` preserves `FleetDisruptionBudget` quorum bounds and no attempt reaches `Deleted` while pending obligations remain un-cleared

#### Scenario: Unaligned kiln-core transition change fails correspondence check

r[kiln.eco.assurance.vermilion.drift]
- GIVEN a modification to `crates/kiln-core/src/fleet/` bounds or transition enum variants without updating the `vermilion` model
- WHEN the correspondence checker runs in CI
- THEN the check fails closed before merge, citing the mismatched invariant symbol or constant
