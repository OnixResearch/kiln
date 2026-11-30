## Pure Core Reconcilers (`kiln-core::fleet::reconciler`)

All reconciliation planning is pure, deterministic, `no_std + alloc`, and driven solely by `(snapshot, now_ms)`:

- **Named Constants & Bounds**:
  - `MAX_ROLLOUT_CONCURRENCY: usize = 1` (at most one host selected per wave)
  - `MAX_CLEANUP_ATTEMPTS: u32 = 5` (retry cap per finalizer action before escalating to `Stuck`)
  - `BASE_CLEANUP_BACKOFF_MS: u64 = 5_000` and `MAX_CLEANUP_BACKOFF_MS: u64 = 300_000` (exponential backoff `BASE * 2^attempt.min(...)`, capped at `MAX_CLEANUP_BACKOFF_MS`)
  - `DEFAULT_DRAIN_WAIT_MS: u64 = 300_000`
- **`RollingDriftReconciler`**:
  - Evaluates all managed machines with `classify_machine_drift` and active `FleetDisruptionBudget` rules.
  - **Immediate Halt Gate**: If *any* machine in the fleet is `MachineDriftState::Degraded`, emit `RolloutDirective::HaltRollout { degraded_hosts, reason }` and select zero targets.
  - **Single-Host Wave Selection**: If a deployment wave is already in progress (`Deploying`) or no host is `Drifted`, emit `Idle` / `ContinueWave` without starting a second host. Otherwise pick the deterministic lowest-lexicographical (or priority-ordered) `Drifted` candidate whose cordon/claim passes all `FleetDisruptionBudget` constraints (`max_unavailable`).
  - **Ordered Wave State Machine**: For the chosen host, emit the explicit phase step in order:
    1. `AcquireDeployClaim { host, scope: "<host> system", lease_ms }`
    2. `CordonHost { host, drain_deadline_ms }`
    3. `DrainWait { host, active_attempts, deadline_ms }` (waits until active attempts = 0 or drain deadline reached)
    4. `RunDeploy { host, target_rev, target_flake_ref }`
    5. `UncordonHost { host }` (only after `ObservedStatus` confirms `InSync` and `SmokePassed = True`)
- **`FinalizerReconciler`**:
  - Scans all `Terminating` attempts and evaluates each pending cleanup obligation across `{ WorktreePruned, ClaimReleased, HerdrPaneClosed, ArtifactUploaded }`.
  - Computes next eligible timestamp `last_attempt_ms + backoff_ms(failures)` with capped exponential backoff.
  - When `now_ms >= next_eligible_ms` and `failures < MAX_CLEANUP_ATTEMPTS`, emits `CleanupAction { attempt_id, kind, attempt_number, scheduled_at_ms }`.
  - Once `failures >= MAX_CLEANUP_ATTEMPTS`, transitions/marks the attempt `Stuck { attempt_id, failed_kind, last_error }` and emits `EscalateOperator { attempt_id, kind }` instead of scheduling further retries.

## Thin Shell Execution & Dry-Run Surface (`kiln-fleet`)

- **Dry-Run Plan**: `GET /v1/reconcile/plan`, `kiln-fleet reconcile-plan`, and MCP tool `kiln_reconcile_plan` invoke `plan_reconciliation(&snapshot, now_ms)` read-only with zero side effects and return the exact `ReconcilePlan { rollout: RolloutDirective, cleanups: Vec<CleanupDirective>, stuck: Vec<StuckAttempt>, halted: bool }`.
- **Reconciler Loop**: `kiln-fleet` executes one `ReconcilePlan` tick per `reconcile_interval_ms` when autonomous reconciliation is enabled, persisting action outcomes and failure counts back into `FleetState` (`SQLite`) before the next tick.
- **Safety Boundaries**: `RunDeploy` invokes `onix-deploy <host>` from canonical `onix-core` `main` via `bounded_exec`; `kiln-fleet` never deploys from dirty or feature branches and never overrides `HaltRollout` without explicit operator resume after the `Degraded` condition clears.
