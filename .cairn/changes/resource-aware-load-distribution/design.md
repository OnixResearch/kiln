# Design: Resource-Aware Auto Load Distribution & Queued Rebalancing

## Pure Core vs. Thin Shell

- **Pure core (`crates/kiln-adapter-herdr/src/placement.rs`)**:
  - `HostPressure { cpu_permille: u16, memory_permille: u16, gpu_permille: Option<u16>, observed_at_ms: u64 }` with explicit `validate()` (bounds `0..=1000`), `is_fresh(now_ms, stale_after_ms)` (rejecting future skew beyond `MAX_CLOCK_SKEW_MS` and stale readings), `exceeds_ceiling(&PressurePolicy)`, and deterministic integer `composite_score_permille()`.
  - `PressurePolicy` with named limits:
    - `DEFAULT_MAX_CPU_PERMILLE = 850`
    - `DEFAULT_MAX_MEMORY_PERMILLE = 900`
    - `DEFAULT_MAX_GPU_PERMILLE = 900`
    - `DEFAULT_PRESSURE_TTL_MS = 60_000`
    - `DEFAULT_REBALANCE_SCORE_MARGIN = 150`
    - `MAX_CLOCK_SKEW_MS = 5_000`
  - `parse_linux_proc_pressure(loadavg, meminfo, logical_cpus, nvidia_smi_csv, observed_at_ms)` parses raw Linux `/proc` and optional `nvidia-smi` text deterministically without spawning processes or touching disk.
  - `place_with_policy(inventory, occupancy, kind_preferences, now_ms, policy)`:
    - Rejects machines with fresh `HostPressure` exceeding any configured ceiling (`exceeds_ceiling`).
    - Rejects malformed `HostPressure` (`validate().is_err()`) fail-closed rather than trusting corrupted metrics; stale telemetry is ignored (falls back to slot utilization, or fails closed when `require_fresh_pressure` is true).
    - Computes deterministic integer score: `slot_utilization_permille + fresh_pressure_score_permille`, breaking ties by total active Kiln agents then machine label.
  - `evaluate_queued_rebalance(...)` checks whether a queued reservation's pinned host is draining, unavailable, slot-full, or above hard resource ceiling (mandatory rebalance), or strictly worse than an eligible peer by `>= policy.rebalance_margin` (proactive rebalance with hysteresis). Returns `Option<RebalanceDecision>` with an explicit `RebalanceReason`.
- **Thin shell (`crates/kiln-fleet/src/telemetry.rs`, `api.rs`, `dispatch.rs`)**:
  - Samples host resources on a bounded cadence (`PRESSURE_PROBE_INTERVAL_MS = 15_000`) with a strict timeout (`PRESSURE_PROBE_TIMEOUT = 2s`) and bounded output cap (`MAX_PRESSURE_PROBE_BYTES = 4_096`). Probe failures never stall dispatch; they simply omit fresh pressure for that machine.
  - Projects `pressure` (`cpu_permille`, `memory_permille`, `gpu_permille`, `observed_at_ms`, `fresh`, `overloaded`, `score_permille`) in `GET /v1/machines`.
  - In `Dispatcher::place()`, before deferring a queued reservation whose planned machine is draining, unavailable, full, or overloaded, attempts an automatic queued re-home via `evaluate_queued_rebalance` + `store.fleet_prepare_move` (reusing the exact same fenced reservation-move invariant as `POST /v1/placement/move`). Never interrupts or touches already-running sessions.
