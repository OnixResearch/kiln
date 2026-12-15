## Why

Waves 0–7 establish purely functional derivations across Mantle, Lattice, Cairn, Vein, Mneme, Noble, Aspen, OnixOS, and Campaign — yet Kiln's own factory execution layer (`origin/main@727bbbc3`) already ships seven production Rust engines that can elevate Derive-the-World from a batch pipeline into an **always-on, $O(1)$ CoW-fenced, speculatively pre-built, equivocation-proof, canary-deployed, microVM-isolated autonomous factory**:
- `kiln-workspace-branchfs` (`branch.rs` + `kiln-branchfs-fuse`) provides true $O(1)$ lazy-base CoW sandboxes with mandatory `ClaimFenceBinding` VFS enforcement and `BranchDeltaManifest` / `blake3_tree` delta extraction.
- `kiln-fleet-core/src/ops/speculative_build.rs` + `Dispatcher::rollout_loop` (`speculative_admission_mode`) pre-builds multi-arch (`x86_64-linux` + `aarch64-linux`) closures directly from VCS head observations.
- `kiln-adapter-mantle/src/reproducibility.rs` (`60e61c3d`) implements dual-host `VerifiedBitForBit` vs `EquivocationDetected` verification.
- `kiln-fleet-core/src/ops/canary_rollout.rs` + `rollout-status --follow --until-settled` drives 4-gate (`Tailscale`, `OnixCredsAgent`, `AspenVault`, `OnixWatchdog`) wave rollouts with automatic `RollbackHost`.
- `kiln-sim` (`REPRO_SEED` DST replay), `remediate-apply`, `secret-screen-core`, `kiln-microvm` (`kiln-lattice-worker-guest`), `kiln-adapter-celld`, `placement-guest-move`, and `a02a1d4f` (`gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift`) complete the closed loop across GitHub, Radicle, Tangled, Patchgate, and CDEvents.

## What Changes

- **$O(1)$ Claim-Fenced CoW Sandboxes (`kiln-workspace-branchfs` + `kiln-branchfs-fuse`)**: Mount every `mantle-vcs` parent `tree_id` read-only via `FencedSandboxCreateRequest` bound to the agent's live `ClaimFenceBinding` so out-of-scope writes fail closed at the VFS layer (`ScopeViolationRecord`) and `BranchDeltaManifest` emits exact `pijul_residual` / `tree_id` deltas in $O(\text{changed bytes})$.
- **Speculative Multi-Arch Pre-Materialization (`speculative_build.rs` + `rollout_loop.rs`)**: Wire Kiln's VCS head watcher + `speculative_admission_mode = admit_to_fleet_work` to pre-materialize incoming `jj` commits and their floating tips across `x86_64-linux` (`britton-desktop`, `aspen1..3`) and `aarch64-linux` (`britton-mac-pro`) before rebase/merge.
- **Dual-Host Equivocation Auto-Cordon (`reproducibility.rs`)**: Treat `ReproducibilityVerdict::EquivocationDetected` as an automated fleet security response — cordoning/tainting the outlier builder, capturing `repro_diff.rs` forensics, and requiring a third builder tie-break.
- **Canary-Gated Rolling Derivation Deployment (`canary_rollout.rs`)**: Gate Wave 0 canary (`aspen2`) on `VerifiedBitForBit` quorum, prune per-host early-cutoff no-ops from rollout waves, and enforce monotonic `fence_epoch` + 4-gate `HealthGate` probes + `rollout-status --follow --until-settled` with automatic `AbortedAndRolledBack` on fault.
- **`REPRO_SEED` DST Replay & Secret-Screened Self-Healing (`kiln-sim` + `remediate-apply` + `secret-screen-core`)**: Capture production fleet faults as `REPRO_SEED` `kiln-sim` regression derivations and run bounded `remediate-apply` repairs screened by `secret-screen-core`.
- **MicroVM/Celld Hardware-Isolated Derivation Workers + Live Guest-Move (`kiln-microvm`, `kiln-adapter-celld`, `placement-guest-move`)**: Execute untrusted PR recipes and `fod_inference` agents inside `kiln-lattice-worker-guest` microVMs over `branchfs` mounts, live-migrating in-flight workers across hosts during zero-downtime drains.
- **Unified Multi-Forge Zero-Drift Admission (`a02a1d4f` + `kiln-adapter-patchgate` + `kiln-adapter-radicle` + `kiln-adapter-cdevents`)**: Chain `secret-screen-core` -> `branchfs` microVM -> `cargo-octet seams --fail-on-weaker-drift` + `compiler-lab validate vein-equiv` + `kamacite-validate` -> `VerifiedBitForBit` quorum -> `canary_rollout.rs` -> CDEvents across GitHub, Radicle COBs, Tangled, and Patchgate.

## Impact

- **Crates**: `crates/kiln-workspace-branchfs`, `crates/kiln-fleet-core`, `crates/kiln-fleet`, `crates/kiln-adapter-mantle`, `crates/kiln-sim`, `crates/kiln-microvm`, `crates/kiln-adapter-celld`, `crates/kiln-adapter-patchgate`, `crates/kiln-adapter-radicle`, `crates/kiln-adapter-cdevents`.
- **Dependencies**: Depends on `derive-world-kiln-replay-train`, `derive-world-onixos-intent-recipes`, `derive-world-vein-convergence`, `derive-world-mantle-hyperstore`, and `gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave8-kiln-factory.ncl` and `workflows/derive-world-master.ncl`.
