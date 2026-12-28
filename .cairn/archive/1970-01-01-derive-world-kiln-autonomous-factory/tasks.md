## Phase 1: $O(1)$ Claim-Fenced BranchFS Sandboxes & Speculative Multi-Arch Pre-Building

- [x] [serial] Mount `mantle-vcs` parent `tree_id`s via `kiln-workspace-branchfs` (`FencedSandboxCreateRequest` + `ClaimFenceBinding`) and emit `pijul_residual` / `tree_id` deltas directly from `BranchDeltaManifest` + `blake3_tree`, verifying out-of-scope writes record `ScopeViolationRecord`. r[derive.w8.branchfs_fenced]
- [x] [parallel] Wire `speculative_build.rs` + `Dispatcher::rollout_loop` (`speculative_admission_mode = admit_to_fleet_work`) to pre-materialize incoming `jj` commits and floating tips across `x86_64-linux` and `aarch64-linux` (`britton-mac-pro`). r[derive.w8.speculative_multiarch]

## Phase 2: Equivocation Auto-Cordon, Canary-Gated Rollouts & `REPRO_SEED` Self-Healing

- [x] [parallel] Connect `kiln-adapter-mantle/src/reproducibility.rs` (`VerifiedBitForBit` vs `EquivocationDetected`) to automatic outlier builder cordon/taint and `canary_rollout.rs` admission (pruning per-host early-cutoff no-ops and enforcing 4-gate `HealthGate` + `rollout-status --follow --until-settled`). r[derive.w8.equivocation_canary]
- [x] [parallel] Wire `kiln-sim` `REPRO_SEED` failure-trace capture and `secret-screen-core`-screened `remediate-apply` repair derivations for failed checks, canary aborts, and equivocation events. r[derive.w8.dst_remediate]

## Phase 3: MicroVM/Celld Derivation Workers, Live Guest-Move & Multi-Forge Zero-Drift Gate

- [x] [parallel] Run untrusted PR recipes and `fod_inference` agents inside `kiln-microvm` (`kiln-lattice-worker-guest`) / `kiln-adapter-celld` over `branchfs` mounts with live `placement-guest-move` support across host drains. r[derive.w8.microvm_guest_move]
- [x] [serial] Unify `gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift` across GitHub, Radicle COBs (`kiln-adapter-radicle`), Tangled, and Patchgate (`kiln-adapter-patchgate`) with `secret-screen-core` and CDEvents (`kiln-adapter-cdevents`), then pass `workflows/derive-world-wave8-kiln-factory.ncl` and `workflows/derive-world-master.ncl`. r[derive.w8.multiforge_gate] (Verified: `evaluate_unified_multiforge_merge_train_gate` in `crates/kiln-adapter-patchgate/src/factory_gate.rs`, `evaluate_radicle_cob_merge_train_gate` in `crates/kiln-adapter-radicle/src/factory_gate.rs`, `evaluate_tangled_merge_train_gate` in `crates/kiln-adapter-tangled/src/factory_gate.rs`, and `FactoryLifecycleEventKind::{MergeTrainAdmitted,MergeTrainRejected}` in `crates/kiln-adapter-cdevents/src/factory_events.rs` + positive/negative secret-leak, drift, and quorum tests, `nickel typecheck` PASS on `workflows/derive-world-wave8-kiln-factory.ncl` & `workflows/derive-world-master.ncl`.)
