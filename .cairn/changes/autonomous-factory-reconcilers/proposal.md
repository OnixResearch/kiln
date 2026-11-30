## Why

Kiln now models machine drift (`kiln-core::fleet::drift`), cordon/drain and `FleetDisruptionBudget` safety (`kiln-core::fleet::scheduling`), and attempt lifecycle finalizers (`kiln-core::fleet::finalizers`), yet reconciliation remains manual: operators still decide when to deploy drifted hosts (`britton-desktop`, `aspen3`, `aspen1`, `britton-air`), when to cordon/drain before `onix-deploy`, and how to retry or escalate stuck cleanup obligations. Without deterministic pure reconcilers, autonomous rollouts risk breaking fleet quorum or silently dropping leaked worktrees, claims, and Herdr panes.

## What Changes

- Add `crates/kiln-core/src/fleet/reconciler.rs` (`kiln-core::fleet::reconciler`, pure `no_std + alloc`) implementing two deterministic level-triggered reconcilers:
  - `RollingDriftReconciler`: inspects `MachineDriftState`, `FleetDisruptionBudget` quorum, active attempts, and deployment state; selects at most one `Drifted` host per wave; emits the ordered action sequence `AcquireDeployClaim -> CordonHost -> DrainWait -> RunDeploy -> UncordonHost`; and halts rollout immediately (`HaltRollout`) whenever any fleet host enters `Degraded`.
  - `FinalizerReconciler`: scans `Terminating` attempts and schedules exponential-backoff cleanup actions (`WorktreePruned`, `ClaimReleased`, `HerdrPaneClosed`, `ArtifactUploaded`), escalating the attempt to operator `Stuck` once `MAX_CLEANUP_ATTEMPTS` is exhausted.
- Wire thin shell execution in `crates/kiln-fleet` (owning clocks, `onix-deploy` subprocesses, claim API calls, worktree GC, Herdr pane teardown, and artifact upload) with dry-run observability via `GET /v1/reconcile/plan`, `kiln-fleet reconcile-plan`, and the `kiln_reconcile_plan` MCP tool.

## Impact

- **Crates**: `crates/kiln-core/src/fleet/reconciler.rs`, `crates/kiln-core/src/fleet/mod.rs`, `crates/kiln-fleet/src/` (reconciler tick runner, HTTP route, CLI subcommand, MCP tool, and `ENTRY_POINTS` registration).
- **Core/Shell boundary**: 100% of rollout ordering, disruption-budget quorum checks, halt triggers, exponential backoff math, and `Stuck` escalation live in pure `no_std + alloc` `kiln-core`; `kiln-fleet` executes the returned `ReconcileAction` list without duplicating policy.
- **Safety invariants**: Never deploys two hosts concurrently when `FleetDisruptionBudget` permits only one unavailable host; never runs `onix-deploy` while a host is `Degraded` or before `DrainWait` clears active work; never executes destructive actions in dry-run `plan` mode.
- **Testing**: Pure core unit & adversarial tests (single-host wave selection, FDB quorum refusal, `Degraded` immediate `HaltRollout`, exponential backoff schedule, `MAX_CLEANUP_ATTEMPTS` -> `Stuck` escalation, dry-run parity) plus `kiln-fleet` HTTP/CLI/MCP integration tests.
