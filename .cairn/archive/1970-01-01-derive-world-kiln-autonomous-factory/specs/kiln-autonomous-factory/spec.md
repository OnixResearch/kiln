# Wave 8: Kiln Autonomous Speculative, BranchFS-Fenced & Canary-Rolled Factory Specification Delta

## Purpose

Unify Kiln's $O(1)$ claim-fenced `branchfs` CoW sandboxes, speculative multi-arch pre-building, dual-host `VerifiedBitForBit` equivocation auto-cordon, canary-gated rollout FSM, `REPRO_SEED` DST self-healing remediation, microVM/celld live-migratable workers, and multi-forge zero-drift admission into one end-to-end Derive-the-World factory.

## ADDED Requirements

### Requirement: Derivations execute in $O(1)$ claim-fenced BranchFS sandboxes with VFS scope enforcement

r[derive.w8.branchfs_fenced] Every local/microVM derivation workspace MUST mount its immutable parent `tree_id` via `kiln-workspace-branchfs` bound to a live `ClaimFenceBinding`; writes outside `WriteScopePolicy` or past lease expiry MUST fail closed at the VFS layer with a `ScopeViolationRecord`, and outputs MUST materialize via `BranchDeltaManifest` + `blake3_tree`.

### Requirement: VCS head observations trigger speculative multi-arch derivation pre-building

r[derive.w8.speculative_multiarch] `speculative_build.rs` and `Dispatcher::rollout_loop` MUST pre-build affected `x86_64-linux` and `aarch64-linux` closures and floating tips into the FastCDC/Iroh CAS without oversubscribing builder slots and while excluding paused or unhealthy hosts fail-closed.

### Requirement: Dual-host equivocation auto-cordons outlier builders and gates canary wave rollouts

r[derive.w8.equivocation_canary] `canary_rollout.rs` MUST admit fleet-intent derivations ONLY on `ReproducibilityVerdict::VerifiedBitForBit`, prune early-cutoff no-op hosts, enforce monotonic `fence_epoch` and 4-gate `HealthGate` settlement (`Tailscale`, `OnixCredsAgent`, `AspenVault`, `OnixWatchdog`), auto-rollback on fault, and auto-cordon/taint builders on `EquivocationDetected`.

### Requirement: Production anomalies capture `REPRO_SEED` DST traces and run secret-screened remediation

r[derive.w8.dst_remediate] Control-plane and rollout failures MUST capture deterministic `(REPRO_SEED, trace)` `kiln-sim` regressions, and `remediate-apply` repair derivations MUST pass `secret-screen-core` redaction before persisting logs, prompts, or commit receipts.

### Requirement: Untrusted recipes run in live-migratable microVM/celld workers across multi-forge zero-drift gates

r[derive.w8.microvm_guest_move] Untrusted PR recipes and `fod_inference` agents MUST execute inside `kiln-microvm` / `kiln-adapter-celld` workers supporting live `placement-guest-move` during zero-downtime host drains.

r[derive.w8.multiforge_gate] Every incoming patch from GitHub, Radicle COBs, Tangled, or Patchgate MUST pass `secret-screen-core`, `cargo-octet seams --fail-on-weaker-drift`, `compiler-lab validate vein-equiv`, `kamacite-validate`, and `VerifiedBitForBit` quorum while emitting structured CDEvents.

#### Scenario: Multi-forge patch fails closed when any verification gate rejects

- GIVEN an incoming patch from GitHub, Radicle, Tangled, or Patchgate
- WHEN any required secret-screen, semantic-drift, or quorum-verification gate fails
- THEN Kiln rejects landing and emits a structured failure CDEvent without mutating trunk
