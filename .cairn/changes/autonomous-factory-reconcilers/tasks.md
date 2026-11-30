## Phase 1: Pure Reconcilers in `kiln-core::fleet::reconciler`

- [x] [serial] Implement `RollingDriftReconciler` in `crates/kiln-core/src/fleet/reconciler.rs` (`no_std + alloc`) enforcing `FleetDisruptionBudget` quorum, single-host wave selection, ordered `AcquireDeployClaim -> CordonHost -> DrainWait -> RunDeploy -> UncordonHost` transitions, and immediate `HaltRollout` on any `Degraded` host. r[kiln.fleet.reconcile.rolling_wave] r[kiln.fleet.reconcile.halt_on_degraded]
- [x] [parallel] Implement `FinalizerReconciler` in `crates/kiln-core/src/fleet/reconciler.rs` scheduling exponential-backoff `WorktreePruned`, `ClaimReleased`, `HerdrPaneClosed`, and `ArtifactUploaded` actions and escalating to `Stuck` after `MAX_CLEANUP_ATTEMPTS`. r[kiln.fleet.reconcile.finalizer_backoff] r[kiln.fleet.reconcile.stuck_escalation]
- [x] [serial] Add positive and negative pure core tests covering quorum rejection, drain-wait gating, `Degraded` halt precedence, exponential backoff bounds, `Stuck` escalation, and deterministic dry-run planning. r[kiln.fleet.reconcile.rolling_wave] r[kiln.fleet.reconcile.halt_on_degraded] r[kiln.fleet.reconcile.finalizer_backoff] r[kiln.fleet.reconcile.stuck_escalation]

## Phase 2: Fleet Shell Execution & Dry-Run Surfaces

- [ ] [serial] Wire `kiln-fleet` thin shell executor for `ReconcilePlan` actions (`AcquireDeployClaim`, `CordonHost`, `DrainWait`, `RunDeploy`, `UncordonHost`, and finalizer cleanup drivers) with persisted attempt failure counters. r[kiln.fleet.reconcile.rolling_wave] r[kiln.fleet.reconcile.finalizer_backoff]
- [x] [parallel] Expose read-only dry-run `GET /v1/reconcile/plan` endpoint, `kiln-fleet reconcile-plan` CLI subcommand, and `kiln_reconcile_plan` MCP tool with `ENTRY_POINTS` registration and zero side effects. r[kiln.fleet.reconcile.dry_run_plan]

## Phase 3: Integration & Verification

- [x] [serial] Add `kiln-fleet` HTTP/CLI/MCP integration tests verifying dry-run `reconcile-plan` matches executed wave order and never mutates claims, cordons, or machine state. r[kiln.fleet.reconcile.dry_run_plan]
- [ ] [serial] Run `cargo test -p onix-kiln-core --lib fleet::` and `cargo test -p kiln-fleet` and verify `onix-kiln-core` stays `#![no_std]`. r[kiln.fleet.reconcile.rolling_wave] r[kiln.fleet.reconcile.dry_run_plan]
