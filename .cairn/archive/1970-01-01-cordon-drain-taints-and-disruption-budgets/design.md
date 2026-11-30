## Pure Core Design (`kiln-core::fleet`)

1. **Taint/Toleration Matching**:
   - `TaintEffect`: `NoSchedule | PreferNoSchedule | NoExecute`
   - `TolerationOperator`: `Equal | Exists`
   - Pure predicate `machine_tolerates(taints: &[MachineTaint], tolerations: &[WorkToleration]) -> SchedulingMatch` (`Admit`, `DeferSoft`, `RejectHard(TaintKey)`).
   - Automatic pressure taint synthesis in pure core: when `pressure.memory_pct >= MEMORY_EVICT_PCT` or `cpu_pct >= CPU_SHED_PCT`, synthesize `pressure=memory:NoSchedule` / `pressure=cpu:PreferNoSchedule` deterministically from named config bounds.

2. **Cordon & Drain State Machine**:
   - `Cordon` transitions a host to `NoSchedule` immediately and returns `DrainStatus { active_attempts, drained: bool }`.
   - `Uncordon` restores scheduling only when host readiness is not `Degraded`.

3. **Fleet Disruption Budget (FDB)**:
   - Configured via typed Nickel in `config/fleet.ncl` (e.g. `aspen-agents: { hosts = ["aspen1", "aspen3"], max_unavailable = 1 }`).
   - Pure predicate `admit_disruption(budget, unavailable_hosts, candidate_host) -> Result<(), DisruptionBudgetViolation>` invoked during `ClaimCommand::Acquire` for whole-machine claims and `Cordon` commands, returning HTTP `409` with the blocking budget name and currently unavailable hosts.
