# Autonomous Factory Reconcilers Specification Delta

## Purpose

Provide pure, deterministic `RollingDriftReconciler` and `FinalizerReconciler` state machines in `kiln-core::fleet::reconciler` plus thin shell execution and dry-run planning in `kiln-fleet` so host drift rollouts and terminating attempt cleanups proceed safely without breaking fleet quorum or leaking resources.

## ADDED Requirements

### Requirement: RollingDriftReconciler advances at most one drifted host through safe wave phases

r[kiln.fleet.reconcile.rolling_wave] `RollingDriftReconciler` MUST enforce `FleetDisruptionBudget` quorum, select at most one `Drifted` host per wave, and emit actions strictly in the order `AcquireDeployClaim -> CordonHost -> DrainWait -> RunDeploy -> UncordonHost`, never emitting `RunDeploy` while active non-tolerating attempts remain un-drained or quorum would be violated.

#### Scenario: Single drifted host advances through ordered wave phases within FDB quorum

r[kiln.fleet.reconcile.wave_order]
- GIVEN `aspen1` and `aspen3` are `Drifted` under a `FleetDisruptionBudget` with `max_unavailable = 1` and neither is cordoned
- WHEN `RollingDriftReconciler` plans the next wave
- THEN it selects exactly one host and emits `AcquireDeployClaim` before `CordonHost`, waits in `DrainWait` while attempts remain active, emits `RunDeploy` only after drain completes, and emits `UncordonHost` only after `InSync` is observed

### Requirement: RollingDriftReconciler halts immediately when any fleet host is Degraded

r[kiln.fleet.reconcile.halt_on_degraded] If any managed host in the fleet is classified `Degraded`, `RollingDriftReconciler` MUST immediately emit `HaltRollout` and MUST NOT select any host for `CordonHost` or `RunDeploy`.

#### Scenario: Degraded canary halts remaining drifted hosts

r[kiln.fleet.reconcile.degraded_halts]
- GIVEN `aspen3` is `Degraded` and `aspen1` is `Drifted`
- WHEN `RollingDriftReconciler` evaluates the fleet snapshot
- THEN it emits `HaltRollout` naming `aspen3` and emits zero deploy or cordon actions for `aspen1`

### Requirement: FinalizerReconciler schedules bounded exponential-backoff cleanup and escalates stuck attempts

r[kiln.fleet.reconcile.finalizer_backoff] `FinalizerReconciler` MUST schedule pending cleanup actions across `{ WorktreePruned, ClaimReleased, HerdrPaneClosed, ArtifactUploaded }` for `Terminating` attempts using capped exponential backoff (`BASE_CLEANUP_BACKOFF_MS * 2^failures`, capped at `MAX_CLEANUP_BACKOFF_MS`) without performing I/O in `kiln-core`.

#### Scenario: Exhausting MAX_CLEANUP_ATTEMPTS escalates attempt to operator Stuck

r[kiln.fleet.reconcile.stuck_escalation]
- GIVEN a `Terminating` attempt has failed `WorktreePruned` `MAX_CLEANUP_ATTEMPTS` consecutive times
- WHEN `FinalizerReconciler` evaluates the attempt at `now_ms`
- THEN it stops scheduling automatic retries for that obligation and transitions the attempt to `Stuck` with an operator escalation directive

### Requirement: Dry-run reconcile plan is exposed read-only over HTTP, CLI, and MCP

r[kiln.fleet.reconcile.dry_run_plan] `kiln-fleet` MUST expose the pure `ReconcilePlan` read-only via `GET /v1/reconcile/plan`, `kiln-fleet reconcile-plan`, and the `kiln_reconcile_plan` MCP tool without mutating `FleetState` or triggering shell side effects.

#### Scenario: Dry-run plan returns deterministic rollout and cleanup actions with zero side effects

r[kiln.fleet.reconcile.dry_run_pure]
- GIVEN a fleet state with drifted hosts and terminating attempts at `head_rv = 17`
- WHEN an operator calls `GET /v1/reconcile/plan`, `kiln-fleet reconcile-plan`, or `kiln_reconcile_plan`
- THEN all three surfaces return the identical deterministic `ReconcilePlan` and `head_rv` remains `17` with zero claims, cordons, or subprocesses executed
