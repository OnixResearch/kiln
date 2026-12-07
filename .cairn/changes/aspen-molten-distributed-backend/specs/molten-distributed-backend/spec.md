# Aspen/Molten Distributed Backend Specification Delta

## Purpose

Promote Aspen/Molten from a stale pinned host prototype to Kiln's first-class distributed systems backend for consensus, coordination, distributed job DAG realization, dataspace eventing, per-worker capability authority, and Lattice-orchestrated multi-host autoscaling across `britton-desktop`, `aspen3`, `aspen1`, and Cloud Hypervisor MicroVMs.

## ADDED Requirements

### Requirement: Ported Aspen host and adapter cohort match current Molten

r[kiln.aspen_molten.host_cohort_port] `runtime/kiln-aspen-host`, `crates/kiln-adapter-aspen`, `crates/kiln-hosted` (`SELECTED_MOLTEN_REVISION`), `config/aspen-runtime-profile.ncl`, `config/contracts.ncl`, and `fixtures/aspen/runtime/` MUST port cleanly to current `OnixResearch/aspen` (`molten-node-host`, `molten-service-fsm-core`, `molten-protocol-session-core`), unblocking `port-aspen-host-to-current-molten` and rejecting any mismatched cohort revision fail-closed.

#### Scenario: Ported cohort passes native admission and rejects stale revision pins

r[kiln.aspen_molten.host_cohort_port.scenario]
- GIVEN `runtime/kiln-aspen-host` and `crates/kiln-adapter-aspen` linked against the selected current Molten revision with regenerated Preserves fixtures
- WHEN startup admission validates `ASPEN_REVISION`, `SELECTED_MOLTEN_REVISION`, and `config/aspen-runtime-profile.ncl`
- THEN an aligned profile admits `molten-node-host` and `molten-service-fsm-core` supervision, while any profile naming `22f8ded2` or another stale revision fails closed before binding

### Requirement: Distributed fleet consensus and coordination use Molten Raft and coordination kernels

r[kiln.aspen_molten.consensus_coordination] Distributed fleet consensus, fenced claims/leases, host placement, and retained guest mobility (`crates/kiln-hosted/src/guest_move.rs`, `crates/kiln-fleet`) MUST execute via `molten-raft-core` and `molten-coordination-core` primitives rather than ad-hoc SSH or JSON polling.

#### Scenario: Concurrent cross-host claim and guest placement fence resolve via Molten Raft

r[kiln.aspen_molten.consensus_coordination.scenario]
- GIVEN a 3-voter `molten-raft-core` consensus group spanning `britton-desktop`, `aspen3`, and `aspen1` with active `molten-coordination-core` leases
- WHEN two hosts contend on overlapping claim units or a retained guest move requests `fence-guest-placement-ownership`
- THEN `molten-coordination-core` issues strictly monotonic fencing tokens from committed Raft state and refuses stale-fence mutations without SSH/JSON polling

### Requirement: Distributed CI job DAGs and eventing use Molten job-dag and dataspace kernels

r[kiln.aspen_molten.job_dag_dataspace] Distributed CI job DAG realization, checked port routing, remote closure offload, and dataspace turn eventing MUST execute on `molten-job-dag-core` and `molten-dataspace-core` with canonical packed Preserves identities.

#### Scenario: Distributed CI job DAG routes ready steps and rolls back failed dataspace turns

r[kiln.aspen_molten.job_dag_dataspace.scenario]
- GIVEN a multi-host CI job DAG admitted by `molten-job-dag-core` (`intake`, `ordering`, `offload`) publishing step observations to `molten-dataspace-core`
- WHEN a remote worker executes an admitted step and a subsequent step triggers a turn fault
- THEN committed step outputs retain deterministic BLAKE3 identities while the faulted turn rolls back cleanly without emitting uncommitted dataspace facts

### Requirement: Per-worker short-lived capability tokens replace static shared worker secret

r[kiln.aspen_molten.capability_auth] `crates/kiln-web-service/src/auth/mod.rs` MUST replace the static shared `local:worker` 64-hex bearer token with per-worker short-lived, attenuated UCAN capability tokens backed by `molten-capability-authority-core`, binding worker identity, host target, permitted actions, and expiration.

#### Scenario: Expired, revoked, or over-privileged worker token is denied

r[kiln.aspen_molten.capability_auth.scenario]
- GIVEN a worker token minted via `molten-capability-authority-core` for `worker:aspen3-vm-01` scoped to `jobrunner.log_chunk` with a bounded TTL
- WHEN the worker attempts an ungranted operator/deploy route, presents a revoked delegation, or submits a request after TTL expiry
- THEN `Credentials::authenticate` denies the request fail-closed and never falls back to a shared `local:worker` principal

### Requirement: Elastic multi-host autoscaling is orchestrated by typed Lattice workflow

r[kiln.aspen_molten.lattice_elastic_autoscale] Elastic scaling and placement across `britton-desktop`, `aspen3`, `aspen1`, and Cloud Hypervisor MicroVMs MUST be driven by `kiln-fleet-core::{autoscaler, placement}` and the typed Lattice workflow `workflows/kiln-distributed-aspen.ncl` (pure Rust, Nushell, Nickel, and Nix; zero Python or POSIX), applying the Cross-Repo Rising-Tide Mandate to any upstream `OnixResearch/aspen` or `OnixResearch/lattice` gap.

#### Scenario: Lattice workflow scales MicroVM workers across Aspen hosts under backlog pressure

r[kiln.aspen_molten.lattice_elastic_autoscale.scenario]
- GIVEN `workflows/kiln-distributed-aspen.ncl` imported cleanly via `lattice import` and pending CI/agent backlog exceeding local `britton-desktop` capacity
- WHEN the Lattice workflow evaluates `kiln-fleet-core::autoscaler` and `molten-coordination-core` host inventory
- THEN it places bounded MicroVM workers onto `aspen3` and `aspen1` within host FDB/capacity limits and drains idle guests cleanly when backlog subsides
