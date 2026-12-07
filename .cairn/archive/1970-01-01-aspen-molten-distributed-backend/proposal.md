# Aspen/Molten Distributed Backend

## Why

Kiln's current Aspen integration (`runtime/kiln-aspen-host` and `crates/kiln-adapter-aspen`) is pinned to stale Molten commit `22f8ded26ca1907c29948e08b53f35df23080733` (captured in `.cairn/changes/port-aspen-host-to-current-molten`), blocking multi-host consensus, retained guest placement fencing, and distributed CI realization. Meanwhile, fleet worker authentication in `crates/kiln-web-service/src/auth/mod.rs` relies on a static shared `local:worker` 64-hex bearer token, and cross-host execution still falls back to ad-hoc SSH/JSON polling rather than Molten's `#![no_std]` distributed systems kernels and typed Lattice orchestration.

## What Changes

- **Port to Current Aspen/Molten (Unblocking `port-aspen-host-to-current-molten`)**: Upgrade `runtime/kiln-aspen-host`, `crates/kiln-adapter-aspen`, `crates/kiln-hosted` (`SELECTED_MOLTEN_REVISION` in `src/microvm/retained.rs` and `src/guest_move.rs`), `config/aspen-runtime-profile.ncl`, `config/contracts.ncl`, and `fixtures/aspen/runtime/` to link current `OnixResearch/aspen` Molten crates (`molten-node-host`, `molten-service-fsm-core`, `molten-protocol-session-core`) with aligned `preserves` and `serde_json` cohorts.
- **First-Class Molten Distributed Systems Backend**: Route distributed fleet consensus, fenced claims/leases, host placement, and cross-host workload mobility onto `molten-raft-core` and `molten-coordination-core`, and realize distributed CI job DAGs and dataspace event streams via `molten-job-dag-core` and `molten-dataspace-core`, eliminating ad-hoc SSH/JSON polling.
- **Per-Worker Capability Tokens**: Replace the static shared `local:worker` 64-hex secret in `crates/kiln-web-service/src/auth/mod.rs` with short-lived, attenuated, per-worker UCAN capability tokens issued and verified via `molten-capability-authority-core`.
- **Lattice-Orchestrated Elastic Multi-Host Autoscaling**: Wire elastic capacity scaling and node placement across `britton-desktop`, `aspen3`, `aspen1`, and Cloud Hypervisor MicroVMs through `kiln-fleet-core::{autoscaler, placement}` and a typed Lattice workflow `workflows/kiln-distributed-aspen.ncl` (pure Rust, Nushell, Nickel, and Nix; zero Python or POSIX).
- **Cross-Repo Rising-Tide Mandate**: Whenever porting `kiln-aspen-host` / `kiln-adapter-aspen` or integrating `workflows/kiln-distributed-aspen.ncl` exposes an upstream bug, API mismatch, or missing primitive in `OnixResearch/aspen` or `OnixResearch/lattice`, fix it upstream in that repository with regression tests rather than introducing local workarounds in Kiln.

## Impact

- Crates & Runtimes: `runtime/kiln-aspen-host`, `crates/kiln-adapter-aspen`, `crates/kiln-aspen-extension`, `crates/kiln-hosted`, `crates/kiln-fleet`, `crates/kiln-fleet-core`, `crates/kiln-web-service` (`src/auth/mod.rs`), `crates/kiln-conformance`.
- Config, Fixtures & Workflows: `config/aspen-runtime-profile.ncl`, `config/contracts.ncl`, `config/stack-profiles.ncl`, `fixtures/aspen/runtime/`, `workflows/kiln-distributed-aspen.ncl`.
- Upstream Coordination: `OnixResearch/aspen` (`crates/molten-*`) and `OnixResearch/lattice` under the Cross-Repo Rising-Tide Mandate.
