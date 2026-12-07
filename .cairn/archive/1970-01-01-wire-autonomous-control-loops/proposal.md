## Why

Kiln's pure `#![no_std]` cores (`kiln-build-graph`, `kiln-ci-core`, `kiln-fleet-core`) already implement exact affected-slice calculation, DAG step scheduling, failure triage, Mneme institutional-memory recall, speculative bisecting merge trains, swarm watchdog/failover, and DRF fair-share ranking, yet the live runtime shells still bypass them with hardcoded stubs and dead ends:
- `crates/kiln-web-service/src/jobrunner/runner.rs` hardcodes `slice_plan = None` in `run_job`, runs `profile.steps` in a serial `for` loop, supplies `RetryHistory::default()`, and ends step failures at an `eprintln!` log line instead of driving autonomous retry, rebase, or Mneme-enriched repair dispatch.
- `crates/kiln-fleet/src/delivery/queue/` only persists `kiln_review_core::merge_train::MergeTrainState` and fires passive command hooks without driving `kiln_ci_core::speculative_train` or an active merge-train loop.
- `crates/kiln-fleet/src/orchestrate/runner/cycle/mod.rs` initializes `ReconcileExecutor::new_dry_run(&config.machine)` instead of a real `DeployDriver`, never invokes `fleet_swarm_watchdog` or `fleet_swarm_failover`, and omits real `TenantQuota` enforcement via `kiln_fleet_core::fairness::rank_work_fair_share`.
- `crates/kiln-fleet/src/orchestrate/runner/effects/acquire.rs` hard-freezes all local dispatch with `"foreign swarm claims unavailable"` whenever external swarm reading fails, stalling the factory even on locally fenced units.

## What Changes

- Wire `kiln_build_graph::compute_affected_slice` (`plan_job_affected_slice`) and `kiln_ci_core::ci_scheduler` DAG step parallelism into `crates/kiln-web-service/src/jobrunner/runner.rs`, replacing `slice_plan = None` and the serial step `for` loop.
- Wire persistent `RetryHistory` lineage, `kiln_ci_core::failure_triage` (`triage_failed_job_with_mneme`), and `kiln_ci_core::mneme_recall` into `crates/kiln-web-service/src/jobrunner/` to auto-retry, auto-rebase, submit `EnrichedRepairDispatch` work to `kiln-fleet`, or escalate—replacing the `eprintln!` dead end.
- Wire `kiln_ci_core::speculative_train` (`SpeculativeTrain`, `BisectPlan`, `jj` + `branchfs` BLAKE3 stack identities) and an active bounded background merge-train driver into `crates/kiln-fleet/src/delivery/queue/`.
- Wire `fleet_swarm_watchdog`, `fleet_swarm_failover`, `kiln_fleet_core::fairness::rank_work_fair_share` with real `TenantQuota` / `TenantUsage` state, and a real `DeployDriver` (`SubprocessDeployDriver` / Aspen-Molten rollout coordination) into `crates/kiln-fleet/src/orchestrate/runner/cycle/`.
- Decouple foreign-swarm-claim read failures from hard-freezing local non-overlapping dispatch in `crates/kiln-fleet/src/orchestrate/runner/effects/acquire.rs` using bounded last-known-good snapshots and explicit degraded telemetry.
- Orchestrate wave gates and autonomous factory loops through typed Lattice workflows (`workflows/kiln-wave-gate.ncl`, `workflows/kiln-factory-loop.ncl`) over Aspen/Molten as the distributed multi-host execution and coordination backend (zero Python, zero POSIX).
- Enforce the Cross-Repo Rising-Tide Mandate: fix any upstream bugs or capability gaps in `OnixResearch/*` (`lattice`, `aspen`/`molten`, `mneme`, `branchfs`) directly upstream rather than adding local shims in `kiln`.

## Impact

Crates & Workflows: `crates/kiln-web-service`, `crates/kiln-fleet`, `crates/kiln-implementer`, `crates/kiln-ci-core`, `crates/kiln-fleet-core`, `crates/kiln-build-graph`, `crates/kiln-adapter-aspen`, `workflows/kiln-wave-gate.ncl`, `workflows/kiln-factory-loop.ncl`. Zero Python or POSIX anywhere in runtime or workflow paths.
