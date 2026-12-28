## Why

`crates/kiln-sim` provides fast in-process deterministic simulation of `kiln-core::fleet`'s pure `no_std + alloc` state machines (`claims`, `drift`, `scheduling`, `finalizers`, `watch`, `admission`), but pure core simulation alone cannot catch bugs in imperative shell layers (SQLite WAL crash recovery, `onix-deploy` post-switch hooks, microVM worker lifecycle, network partitions), storage/execution backend divergence (legacy JSON blob vs normalized SQLite WAL, Lattice vs hosted vs local Nix builds), unchecked Rust boundary invariants, or unproved corner cases in core safety invariants.

## What Changes

- Pair `kiln-sim` with `chaoscontrol` for deterministic x86_64 KVM VMM full-stack chaos testing over real compiled `kiln-fleet` + SQLite + `onix-deploy` + microVM worker binaries, injecting power loss, clock skew, disk errors, and network partitions with 1-seed deterministic replay.
- Adopt `differential-execution-harness` to run pairwise equivalence suites proving:
  1. Legacy monolithic `"fleet"` JSON blob vs normalized SQLite WAL tables (`kiln-implementer`) produce identical canonical state, `rv` watch streams, and rejection semantics.
  2. Lattice (`kiln-adapter-lattice`) vs `kiln-hosted` vs local `kiln-nix-build` execution produce identical candidate-bound build verdicts and receipts.
- Integrate `octet` (`cargo octet check`) as an evidence-backed checked-Rust verification gate across workspace crates, emitting deterministic BLAKE3-pinned check evidence.
- Adopt `vermilion` (Lean 4 / Verus formal proofs) under `verification/` to machine-check `kiln-core::fleet`'s four foundational safety invariants—claim exclusivity, fence/`rv` monotonicity, `FleetDisruptionBudget` quorum preservation, and finalizer terminal safety—alongside automated spec-to-Rust correspondence checks.

## Impact

- **Crates & Verification**: `crates/kiln-sim`, `crates/kiln-conformance`, `crates/kiln-core`, `crates/kiln-implementer`, `crates/kiln-fleet`, `crates/kiln-adapter-lattice`, `crates/kiln-hosted`, `crates/kiln-nix-build`, plus `verification/` (Lean 4 / Verus artifacts, `chaoscontrol` guest/VMM scenarios, `differential-execution-harness` runners, `octet` CI gate).
- **Core/Shell boundary**: `kiln-core` remains `no_std + alloc` with zero verification-tooling runtime dependencies; formal specs, VMM harnesses, and differential runners live outside core crates.
- **Testing & Gates**: Deterministic single-seed crash-recovery tests (`chaoscontrol`), pairwise differential parity suites, `cargo octet check` workspace gate, and `vermilion` proof builds gated in CI (plus negative tests injecting deliberate invariant violations, divergence, or spec drift).
