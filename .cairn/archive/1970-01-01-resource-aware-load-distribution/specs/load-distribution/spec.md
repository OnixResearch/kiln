# Resource-Aware Auto Load Distribution & Queued Rebalancing Specification Delta

## Purpose

Extend Kiln's Herdr placement and fleet dispatcher with bounded host resource pressure telemetry, fail-closed ceiling enforcement, composite slot-plus-pressure ranking, and automatic fenced rebalancing of queued reservations without interrupting already-running sessions.

## ADDED Requirements

### Requirement: Pure host pressure model and Linux proc/GPU parser enforce named bounds

r[kiln.fleet.pressure.model] `crates/kiln-adapter-herdr/src/placement.rs` MUST define `HostPressure` (`cpu_permille`, `memory_permille`, optional `gpu_permille`, `observed_at_ms`), `PressurePolicy` with named limits (`DEFAULT_MAX_CPU_PERMILLE = 850`, `DEFAULT_MAX_MEMORY_PERMILLE = 900`, `DEFAULT_MAX_GPU_PERMILLE = 900`, `DEFAULT_PRESSURE_TTL_MS = 60_000`, `DEFAULT_REBALANCE_SCORE_MARGIN = 150`, `MAX_CLOCK_SKEW_MS = 5_000`), and pure `parse_linux_proc_pressure` requiring zero process or filesystem I/O.

### Requirement: Pure placement enforces resource ceilings and ranks hosts by composite pressure score

r[kiln.fleet.pressure.placement] `place_with_policy` MUST refuse malformed `HostPressure` fail-closed, exclude machines whose fresh telemetry exceeds any configured ceiling, rank eligible machines deterministically by `slot_utilization_permille + fresh_pressure_score_permille` (breaking ties by active agents then machine label), and preserve backwards-compatible `place()` fallback when telemetry is absent.

#### Scenario: Saturated host above hard CPU, memory, or GPU ceiling is excluded

r[kiln.fleet.pressure.placement.ceiling]
- GIVEN a host with free agent slots whose fresh `HostPressure` exceeds `max_cpu_permille`, `max_memory_permille`, or `max_gpu_permille`
- WHEN `place_with_policy` selects placement for a queued reservation
- THEN the overloaded host is excluded in favor of an eligible quieter peer (or placement fails closed if none qualify)

### Requirement: Pure queued rebalance planner re-homes queued reservations with hysteresis

r[kiln.fleet.pressure.rebalance] `evaluate_queued_rebalance` MUST emit a `RebalanceDecision` with an explicit `RebalanceReason` when a queued reservation's pinned host is draining, unavailable, slot-full, or above hard ceilings, or when an eligible peer improves composite score by at least `rebalance_margin`, while never targeting already-running sessions.

#### Scenario: Sub-margin score differences do not thrash queued reservations

r[kiln.fleet.pressure.rebalance.hysteresis]
- GIVEN a queued reservation pinned to a healthy, non-overloaded host and a peer whose composite score advantage is strictly less than `DEFAULT_REBALANCE_SCORE_MARGIN`
- WHEN `evaluate_queued_rebalance` evaluates the reservation
- THEN it returns `None` and leaves the reservation pinned

### Requirement: Bounded telemetry shell samples host pressure and projects it on GET /v1/machines

r[kiln.fleet.pressure.probe_shell] `crates/kiln-fleet/src/telemetry.rs` MUST sample local or `ssh_target` `/proc` and optional `nvidia-smi` metrics under bounded cadence (`PRESSURE_PROBE_INTERVAL_MS = 15_000`), timeout (`PRESSURE_PROBE_TIMEOUT = 2s`), and output byte cap (`MAX_PRESSURE_PROBE_BYTES = 4_096`), attach live pressure to `MachineObservation` and `GET /v1/machines`, and omit failed probes without stalling dispatch.

### Requirement: Fleet dispatcher performs pressure-aware placement and fenced automatic queued re-homing

r[kiln.fleet.pressure.dispatch_rehome] `crates/kiln-fleet/src/dispatch.rs` MUST use pressure-aware `choose_machine` and invoke `evaluate_queued_rebalance` + `store.fleet_prepare_move` to automatically re-home eligible queued reservations off draining, unavailable, full, or overloaded hosts without interrupting running sessions.
