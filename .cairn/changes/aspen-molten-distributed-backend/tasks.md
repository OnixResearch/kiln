## 1. Cohort Port & Molten Upstream Alignment (Unblocking `port-aspen-host-to-current-molten`)

- [x] [serial] Audit API deltas between Molten `22f8ded2` and current `OnixResearch/aspen` (`molten-node-host`, `molten-service-fsm-core`, `molten-protocol-session-core`, `molten-dataspace-core`); fix any missing upstream primitives or pin mismatches in `OnixResearch/aspen` with regression tests under the Cross-Repo Rising-Tide Mandate. r[kiln.aspen_molten.host_cohort_port]
- [x] [serial] Port `runtime/kiln-aspen-host` and `crates/kiln-adapter-aspen` to current Molten, update `ASPEN_REVISION`, `SELECTED_MOLTEN_REVISION` (`crates/kiln-hosted/src/microvm/retained.rs`), `config/aspen-runtime-profile.ncl`, `config/contracts.ncl`, and regenerate `fixtures/aspen/runtime/` producer fixtures. r[kiln.aspen_molten.host_cohort_port] r[kiln.aspen_molten.host_cohort_port.scenario]

## 2. Molten Consensus, Coordination & Job DAG Realization

- [ ] [parallel] Replace ad-hoc SSH/JSON polling for distributed fleet claims, fencing tokens, host placement, and retained guest moves (`crates/kiln-fleet`, `crates/kiln-hosted/src/guest_move.rs`) with `molten-raft-core` and `molten-coordination-core` primitives. r[kiln.aspen_molten.consensus_coordination] r[kiln.aspen_molten.consensus_coordination.scenario]
- [ ] [parallel] Wire distributed CI job DAG realization, port routing, and turn-committed dataspace eventing in `crates/kiln-adapter-aspen` and `crates/kiln-web-service/src/jobrunner` onto `molten-job-dag-core` and `molten-dataspace-core`. r[kiln.aspen_molten.job_dag_dataspace] r[kiln.aspen_molten.job_dag_dataspace.scenario]

## 3. Capability Authority & Lattice Elastic Autoscaling

- [ ] [parallel] Replace static shared `local:worker` 64-hex bearer tokens in `crates/kiln-web-service/src/auth/mod.rs` with short-lived, attenuated, per-worker UCAN capability tokens backed by `molten-capability-authority-core`, including expiry and revocation enforcement tests. r[kiln.aspen_molten.capability_auth] r[kiln.aspen_molten.capability_auth.scenario]
- [x] [serial] Implement `workflows/kiln-distributed-aspen.ncl` (pure Nickel + Nushell, zero Python/POSIX) driving `kiln-fleet-core::{autoscaler, placement}` across `britton-desktop`, `aspen3`, `aspen1`, and MicroVMs; fix any upstream Lattice schema gaps in `OnixResearch/lattice` under the Rising-Tide Mandate and verify with `lattice import workflows/kiln-distributed-aspen.ncl`. r[kiln.aspen_molten.lattice_elastic_autoscale] r[kiln.aspen_molten.lattice_elastic_autoscale.scenario]
