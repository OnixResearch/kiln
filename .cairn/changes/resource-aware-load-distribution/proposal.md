# Proposal: Resource-Aware Auto Load Distribution & Queued Rebalancing

## Why

Kiln currently places Herdr work solely by counting occupied agent slots (`MachineLoad::Available(KindCounts)`). Two gaps follow:

1. A host with a free slot can still be CPU-, memory-, or GPU-saturated (for example, running heavy compilation, local LLM inference, or non-Kiln workloads) and still receive new dispatches ahead of a quieter peer.
2. When a machine starts draining, goes unavailable, or exceeds resource ceilings, queued reservations already pinned to that machine stall indefinitely until an operator manually submits a `POST /v1/placement/move`.

Live migration of already-running workloads remains gated on Cloud Hypervisor guests + Aspen fencing (`move-running-guest-workloads`, whose Kiln-side tasks are already complete while Aspen #15 and Lattice reconnect are external prerequisites). Closing resource-aware dispatch and automatic queued-reservation rebalancing inside Kiln delivers immediate auto-distribution across all enrolled Herdr hosts.

## What Changes

- Add typed, bounded `HostPressure` (CPU load-per-core permille, memory used permille, optional GPU utilization/VRAM permille, and observation timestamp) and `PressurePolicy` (named ceilings, freshness TTL, and rebalance hysteresis margin) in `crates/kiln-adapter-herdr`.
- Extend pure placement (`place_with_policy`) to refuse hosts whose fresh telemetry exceeds hard ceilings and rank eligible hosts by composite slot + resource pressure rather than raw slot count alone, while keeping `place()` backwards-compatible when no telemetry is present.
- Add pure `evaluate_queued_rebalance` to decide when a queued reservation should automatically re-home off a draining, unavailable, full, or overloaded machine (or onto a strictly healthier peer beyond hysteresis margin) without touching already-running sessions.
- Add a thin, bounded imperative shell (`crates/kiln-fleet/src/telemetry.rs`) that samples `/proc/loadavg`, `/proc/meminfo`, logical cores, and optional `nvidia-smi` locally or via `ssh_target` on a bounded cadence/timeout, attaches live pressure to `Occupancy` and `GET /v1/machines`, and runs automatic queued-reservation rebalancing inside `Dispatcher::tick`.

## Impact

`crates/kiln-adapter-herdr/src/placement.rs`, `crates/kiln-adapter-herdr/src/lib.rs`, `crates/kiln-fleet/src/telemetry.rs`, `crates/kiln-fleet/src/api.rs`, `crates/kiln-fleet/src/dispatch.rs`, `crates/kiln-fleet/src/placement.rs`, and `crates/kiln-fleet/src/lib.rs`.
