# Wire Autonomous Control Loops Specification Delta

## Purpose

Connect Kiln's already-implemented pure domain cores (`kiln-build-graph`, `kiln-ci-core`, `kiln-fleet-core`) into its live runtime loops (`jobrunner`, `delivery/queue`, `orchestrate/runner/cycle`, `effects/acquire`) and orchestrate wave/factory execution through typed Lattice workflows (`workflows/*.ncl`) over Aspen/Molten hosts, without Python/POSIX dependencies or local workarounds for upstream `OnixResearch/*` bugs.

## ADDED Requirements

### Requirement: Jobrunner affected-slice narrowing and DAG step parallelism

r[kiln.ci.jobrunner.slice_dag] `crates/kiln-web-service/src/jobrunner/runner.rs` MUST compute an exact `JobSlicePlan` via `kiln_build_graph::compute_affected_slice` (`plan_job_affected_slice`) for each job run with repository-relative changed paths (failing closed on graph cycles or escaping paths, and escalating to `FullRebuild` on root invalidators) and MUST execute admitted `kiln_ci_core::ci_scheduler` `StepPlan` nodes in bounded parallel dependency waves while honoring `StepEffectKind` capability admission and cancellation.

#### Scenario: Independent DAG steps run in parallel within the affected slice

r[kiln.ci.jobrunner.slice_dag.scenario]
- GIVEN a `BuildGraph` with two independent affected targets `A` and `B` and a root target `C` depending on both, plus an unaffected target `D`
- WHEN `run_job` executes a change touching only `A` and `B`
- THEN `D` MUST be skipped by `JobSlicePlan::Scoped`, `A` and `B` MUST execute concurrently up to the worker bound, and `C` MUST wait until both `A` and `B` succeed

### Requirement: Durable failure triage with Mneme recall and fleet repair dispatch

r[kiln.ci.jobrunner.triage_mneme] On non-zero step exit, timeout, or OOM, `crates/kiln-web-service/src/jobrunner/` MUST load persistent `RetryHistory` from durable attempt lineage (never hardcoded `RetryHistory::default()`), run `kiln_ci_core::failure_triage` and `kiln_ci_core::mneme_recall` (`triage_failed_job_with_mneme`), and execute the resulting `EnrichedJobTriageAction`—auto-retrying within `MAX_AUTO_RETRIES`, auto-rebasing on `StaleBase`, submitting an `EnrichedRepairDispatch` work item with its BLAKE3 `dispatch_digest` to `kiln-fleet`, or escalating when retries are exhausted—replacing the `eprintln!` dead end.

#### Scenario: Transient flake retries once then dispatches Mneme-enriched repair on deterministic failure

r[kiln.ci.jobrunner.triage_mneme.scenario]
- GIVEN a job step failing with an `InfraFlake` at `prior_attempts = 0` followed by a `DeterministicRegression` matching a stored `MnemeRepairMemoryEntry`
- WHEN `jobrunner` processes each failure
- THEN the `InfraFlake` MUST persist incremented `RetryHistory` and trigger `AutoRetry`, and the `DeterministicRegression` MUST submit a scoped `EnrichedRepairDispatch` work item to `kiln-fleet` bound to its `dispatch_digest` rather than exiting after `eprintln!`

### Requirement: Speculative bisecting merge-train driver

r[kiln.fleet.merge_train.speculative_driver] `crates/kiln-fleet/src/delivery/queue/` MUST drive an active bounded background merge-train loop backed by `kiln_ci_core::speculative_train::SpeculativeTrain` over `jj` + `branchfs` BLAKE3 `stack_identity` workspaces, advancing N-deep speculative stacks up to `MAX_TRAIN_DEPTH`, running `BisectPlan` binary search when an intermediate stack fails, landing confirmed passing prefixes `0..lo`, and re-speculating independent suffixes.

#### Scenario: Culprit candidate is bisected without stalling passing prefix

r[kiln.fleet.merge_train.speculative_driver.scenario]
- GIVEN three queued candidates `[c0, c1, c2]` in `SpeculativeTrain` where `c1` introduces a gate failure and `c0`, `c2` pass
- WHEN the active background merge-train driver processes the failing stack outcome
- THEN it MUST execute `BisectPlan`, land `c0` onto trunk, evict `c1` with `EvictionReason::GateFailed` or `IsolatedByBisect`, and re-speculate `c2` on the updated base

### Requirement: Autonomous fleet watchdog, failover, fair-share quotas, and real deploy driver

r[kiln.fleet.cycle.autonomous_control] `crates/kiln-fleet/src/orchestrate/runner/cycle/` MUST execute autonomous `fleet_swarm_watchdog` and `fleet_swarm_failover` passes on swarm runs, rank work candidates through `kiln_fleet_core::fairness::rank_work_fair_share` using persisted `TenantQuota` and `TenantUsage` state (never empty `&[]` quotas), and construct a real `DeployDriver` (`SubprocessDeployDriver` / Aspen-Molten rollout coordination) gated by `live_policy.autonomous_reconcile`, `DisruptionBudget`, and `<host> system` claims instead of defaulting to `ReconcileExecutor::new_dry_run`.

#### Scenario: Autonomous cycle recovers paused quota member, enforces tenant quota, and drives real reconcile

r[kiln.fleet.cycle.autonomous_control.scenario]
- GIVEN an active swarm run with a `PausedQuota` member, queued candidates across two tenants where tenant A is at its `TenantQuota` ceiling, and one drifted host with `autonomous_reconcile = true` and a live `<host> system` claim
- WHEN `Dispatcher::tick` runs
- THEN `fleet_swarm_watchdog` and `fleet_swarm_failover` MUST transition the `PausedQuota` member preserving `board_cursor` and `attempt_lineage`, `rank_work_fair_share` MUST defer tenant A and admit tenant B, and the real `DeployDriver` MUST execute the bounded rollout

### Requirement: Foreign swarm claim outage does not freeze local dispatch

r[kiln.fleet.dispatch.foreign_decouple] `crates/kiln-fleet/src/orchestrate/runner/effects/acquire.rs` MUST NOT unconditionally freeze all local dispatch with `"foreign swarm claims unavailable"` when `context.foreign` is `None`; when configured with a bounded stale-cache grace window, local dispatch MUST proceed for units cleanly fenced in `FleetClaimRegistry` using the last-known-good foreign snapshot while recording degraded swarm telemetry, refusing only scopes overlapping cached foreign claims or exceeding the staleness bound.

#### Scenario: Local fenced work dispatches during transient swarm-news outage

r[kiln.fleet.dispatch.foreign_decouple.scenario]
- GIVEN a live `FleetClaimRegistry` with no conflicting local claims, a recent cached foreign snapshot within the grace TTL, and a transient `swarm.refresh` error producing `context.foreign = None`
- WHEN `Dispatcher::claim_next` evaluates a non-overlapping local candidate
- THEN dispatch MUST proceed for that fenced unit while emitting degraded foreign-read telemetry, rather than freezing the entire queue

### Requirement: Lattice workflow orchestration, Aspen/Molten backend, and Rising-Tide upstream fixes

r[kiln.orch.lattice_aspen_loops] Wave gates and autonomous factory control loops MUST be orchestrated via typed Lattice workflows (`workflows/kiln-wave-gate.ncl`, `workflows/kiln-factory-loop.ncl`) verified by `lattice import` using pure Nushell/Nickel/Rust (zero Python or POSIX), executing multi-host realization and cluster coordination over Aspen/Molten (`kiln-adapter-aspen`, `molten-*`), and fixing any upstream bugs or capability gaps directly in `OnixResearch/*` per the Cross-Repo Rising-Tide Mandate.

#### Scenario: Typed Lattice factory loop orchestrates Aspen/Molten dispatch without Python or POSIX

r[kiln.orch.lattice_aspen_loops.scenario]
- GIVEN `workflows/kiln-wave-gate.ncl` and `workflows/kiln-factory-loop.ncl`
- WHEN validated with `lattice import` and executed against Aspen/Molten worker hosts
- THEN both workflows MUST import cleanly with zero Python or POSIX invocations and dispatch multi-host steps through Aspen/Molten without local workaround shims
