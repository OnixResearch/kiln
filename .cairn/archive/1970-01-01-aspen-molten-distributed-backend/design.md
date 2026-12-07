# Design: Aspen/Molten Distributed Backend

## Context

`OnixResearch/aspen` has decomposed its runtime into pure `#![no_std]` + `alloc` kernels (`molten-raft-core`, `molten-coordination-core`, `molten-dataspace-core`, `molten-job-dag-core`, `molten-capability-authority-core`, `molten-protocol-session-core`, `molten-service-fsm-core`) paired with the capability-rooted node boundary in `molten-node-host`. Kiln's `runtime/kiln-aspen-host` and `crates/kiln-adapter-aspen` were still pinned to `22f8ded2`, leaving `port-aspen-host-to-current-molten` blocked and forcing `kiln-hosted` (`SELECTED_MOLTEN_REVISION`) to refuse retained guest placement fencing (`fence-guest-placement-ownership`) and live multi-host dispatch.

## Goals and Non-Goals

- **Goals**:
  - Establish Aspen/Molten as Kiln's first-class distributed systems backend for consensus, coordination, distributed job DAG realization, dataspace eventing, capability authority, and cross-host guest mobility.
  - Orchestrate multi-host fleet scaling and verification through typed Lattice workflows (`workflows/kiln-distributed-aspen.ncl`), enforcing zero Python and zero POSIX (`sh`/`bash`).
  - Eliminate shared static worker credentials (`local:worker`) in favor of short-lived, revocable per-worker capability tokens.
  - Enforce the Cross-Repo Rising-Tide Mandate so any upstream `OnixResearch/aspen` or `OnixResearch/lattice` gap is fixed upstream with regression tests.
- **Non-Goals**:
  - Embedding Tokio, Redb, or filesystem I/O inside pure `#![no_std]` crates (`kiln-core`, `kiln-ci-core`, `kiln-fleet-core`, `molten-*-core`).
  - Maintaining parallel legacy SSH/JSON polling loops once Molten coordination and job-DAG paths are active.

## Decisions

### Decision: Map Kiln Distributed Subsystems Directly to Molten Kernels

| Kiln Distributed Responsibility | Molten Upstream Crate | Integration Boundary |
|---|---|---|
| Raft voter groups, leader read index, snapshots | `molten-raft-core` (`admission`, `model`, `transition`, `ports`) | `crates/kiln-fleet` + `runtime/kiln-aspen-host` |
| Distributed locks, leases, fencing tokens, service roster | `molten-coordination-core` (`committed`, `gatekeeping`, `roster`, `tokens`) | `crates/kiln-fleet` + `crates/kiln-hosted/src/guest_move.rs` |
| Turn-committed eventing, facets, causal dataspace routing | `molten-dataspace-core` (`dataspace`, `turn`, `value`, `spine`) | `crates/kiln-adapter-aspen` + `runtime/kiln-aspen-host` |
| Distributed CI job DAG planning, port routing, offload | `molten-job-dag-core` (`graph`, `intake`, `ordering`, `offload`) | `crates/kiln-adapter-aspen` + `crates/kiln-web-service/src/jobrunner` |
| Per-worker short-lived UCAN tokens & attenuation | `molten-capability-authority-core` (`credential::tokens`, `delegation`, `actions`) | `crates/kiln-web-service/src/auth/mod.rs` |
| Sans-I/O protocol sessions & service supervision | `molten-protocol-session-core`, `molten-service-fsm-core`, `molten-node-host` | `runtime/kiln-aspen-host` + `crates/kiln-adapter-aspen` |

### Decision: Per-Worker Attenuated Capability Authority Over Static `local:worker`

`crates/kiln-web-service/src/auth/mod.rs` (`Credentials::authenticate`) currently checks a single shared `worker` `TokenVerifier` loaded from `profile.worker_token_file` and maps all valid tokens to `Principal { id: "local:worker", role: Role::Worker, .. }`. We replace that shared static secret with per-worker short-lived capability tokens minted and attenuated via `molten-capability-authority-core::credential::tokens` and `delegation`. Each token binds worker identity, host (`britton-desktop`, `aspen3`, `aspen1`, or MicroVM instance ID), allowed actions (`claim`, `heartbeat`, `log_chunk`, `report_result`), and a bounded TTL, while remaining verifiable offline in constant time with revocation check support.

### Decision: Lattice Workflows as the Multi-Host Elastic Autoscaling Driver

`workflows/kiln-distributed-aspen.ncl` declares a typed Lattice DAG matching Lattice's Nickel workflow contract (`Port`, `Node`, `Edge`, `NodeConfig`, `Trigger`, `Meta`, `Workflow`). It consumes fleet queue depth and host capacity telemetry from `kiln-fleet-core::{autoscaler, placement}`, triggers Molten-coordinated scale-up/scale-down across `britton-desktop`, `aspen3`, `aspen1`, and Cloud Hypervisor MicroVMs, and validates guest placement fencing (`AspenPlacementFencePort`) using Nushell (`.nu`) and Rust CLI invocations only.

### Decision: Cross-Repo Rising-Tide Mandate

Any missing trait, mismatched `preserves`/`serde_json` pin, projection error, or Lattice contract limitation discovered while porting `kiln-aspen-host` or validating `workflows/kiln-distributed-aspen.ncl` MUST be resolved directly in `/home/brittonr/git/OnixResearch/aspen` or `/home/brittonr/git/OnixResearch/lattice` with an upstream regression test before updating Kiln's pinned revision.

## Risks / Trade-offs

- **Journal and Value-Store Format Changes**: Moving from Molten `22f8ded2` to current Molten may alter packed Preserves schemas; `kiln-aspen-host` startup MUST reject mismatched profile revisions fail-closed (`ASPEN_REVISION` == `SELECTED_MOLTEN_REVISION` == linked revision).
- **Clock Skew Across Hosts**: Lease and UCAN token TTL checks across `britton-desktop`, `aspen3`, and `aspen1` depend on `molten-coordination-core::chronology` monotonic anchors; clock samples outside admitted drift bounds must fail closed.

## Verification Strategy

- `nickel typecheck workflows/kiln-distributed-aspen.ncl` and `lattice import workflows/kiln-distributed-aspen.ncl`.
- `cargo test --locked` across `kiln-adapter-aspen`, `kiln-hosted`, `kiln-web-service`, `kiln-fleet`, and `kiln-conformance`.
- `runtime/kiln-aspen-host` full suite (`cargo test --workspace --all-targets --all-features`) and regenerated producer/consumer Preserves fixtures under `fixtures/aspen/runtime/`.
- Cross-host Molten Raft + coordination + UCAN expiry/revocation integration tests across simulated `britton-desktop`, `aspen3`, `aspen1`, and MicroVM workers.
