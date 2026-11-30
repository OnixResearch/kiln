## Phase 1: ChaosControl VMM Harness & Differential Parity

- [ ] [serial] Define `chaoscontrol` x86_64 KVM VMM guest image/runner configuration for real `kiln-fleet` + SQLite WAL + `onix-deploy` + microVM worker scenarios paired with `kiln-sim` invariants. r[kiln.eco.assurance.chaoscontrol] r[kiln.eco.assurance.chaoscontrol.replay]
- [ ] [parallel] Implement `chaoscontrol` crash/power-loss, clock-skew, and partition fault schedules with post-recovery invariant checks. r[kiln.eco.assurance.chaoscontrol.crash]
- [x] [parallel] Build `differential-execution-harness` driver for `kiln-sim` pairwise parity (`crates/kiln-sim/src/diff.rs` comparing primary execution against independent JSON-roundtripped shadow re-execution via `differential-execution-core` for `SimWorld` plus `kiln_core::fleet::{workload_identity, tokens, remediation}` and `kiln_core::nix_ci`); SQLite WAL parity in `crates/kiln-implementer` remains open. r[kiln.eco.assurance.differential] r[kiln.eco.assurance.differential.sqlite]
- [ ] [parallel] Build `differential-execution-harness` driver for Lattice (`kiln-adapter-lattice`) vs `kiln-hosted` vs local `kiln-nix-build` candidate execution parity. r[kiln.eco.assurance.differential] r[kiln.eco.assurance.differential.build]

## Phase 2: Octet Checked-Rust Gate & Vermilion Formal Proofs

- [x] [parallel] Wire `[workspace.metadata.octet]` in root `Cargo.toml` (`default_scope` over `kiln-types`, `onix-kiln-core`, `kiln-sim`, `kiln-fleet`, `kiln-ui-core` with `--all-targets`; full `--workspace` `cargo octet check` execution and BLAKE3 evidence bundle emission remain for Phase 3 verification). r[kiln.eco.assurance.octet] r[kiln.eco.assurance.octet.gate]
- [ ] [parallel] Author `vermilion` Lean 4 / Verus specifications and machine-checked proofs for `kiln-core::fleet` claim exclusivity and monotonic fence/`rv` progression. r[kiln.eco.assurance.vermilion] r[kiln.eco.assurance.vermilion.claims]
- [ ] [parallel] Author `vermilion` Lean 4 / Verus proofs for `FleetDisruptionBudget` quorum preservation and finalizer terminal safety, plus automated Rust-to-model correspondence checks. r[kiln.eco.assurance.vermilion.fdb_finalizers] r[kiln.eco.assurance.vermilion.drift]

## Phase 3: Negative Fault Injection & Gate Integration

- [ ] [serial] Add negative verification tests confirming deliberate SQLite/build divergence, `octet` check violation, `chaoscontrol` invariant breach, and unaligned `kiln-core` spec drift fail closed (note: `kiln-sim::diff` now covers synthetic backend divergence for `SimWorld`, `workload_identity`, `tokens`, `remediation`, and `nix_ci`). r[kiln.eco.assurance.chaoscontrol.replay] r[kiln.eco.assurance.differential.build] r[kiln.eco.assurance.octet.gate] r[kiln.eco.assurance.vermilion.drift]
- [ ] [serial] Execute `cargo test -p kiln-sim`, `cargo test -p kiln-conformance`, `cargo octet check --workspace`, `differential-execution-harness` parity suites, `chaoscontrol` seed sweeps, and `vermilion` proof verification. r[kiln.eco.assurance.chaoscontrol] r[kiln.eco.assurance.vermilion]
