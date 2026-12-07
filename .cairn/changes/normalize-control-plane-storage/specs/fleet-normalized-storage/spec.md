# Fleet Normalized Storage Specification Delta

## Purpose

Complete relational normalization of `FleetState` in `crates/kiln-implementer/src/fleet.rs`, eliminate whole-table `DELETE FROM` + re-insert churn and monolithic `"fleet"` JSON blob dual-writes on every mutation/touched hook, and replicate committed row deltas over Aspen/Molten under Lattice-orchestrated verification.

## ADDED Requirements

### Requirement: All FleetState entities persist in normalized indexed SQLite tables

r[kiln.storage.fleet_full_normalization] `crates/kiln-implementer/src/fleet.rs` and `crates/kiln-implementer/src/lib.rs` MUST persist `sessions`, `decisions`, `swarms` (runs, members, and board posts), and `disruption_budgets` in dedicated indexed SQLite tables (`fleet_sessions`, `fleet_decisions`, `fleet_swarms`, `fleet_swarm_members`, `fleet_swarm_posts`, `fleet_disruption_budgets`) alongside existing normalized tables, and MUST treat `fleet_watch_log` + `fleet_meta` as the canonical watch store without serializing a duplicate `WatchRing` array.

#### Scenario: Remaining FleetState entities round-trip cleanly from normalized tables

r[kiln.storage.fleet_full_normalization.scenario]
- GIVEN an `Implementer` database containing active sessions, raised decisions, multi-member swarm runs with board posts, disruption budgets, and `fleet_watch_log` events
- WHEN `FleetState` is reloaded in a fresh `Implementer` transaction without reading `implementation_state` `"fleet"`
- THEN every session, decision, swarm run, member, board post, disruption budget, and watch `head_rv` reconstructs with exact field equality

### Requirement: Normalized fleet persistence executes targeted row-delta SQL

r[kiln.storage.fleet_row_delta] `sync_normalized_fleet_tables` in `crates/kiln-implementer/src/fleet.rs` MUST apply targeted `INSERT`, `UPDATE`, and `DELETE` statements keyed strictly to the entity primary keys dirtied by the transaction, and MUST NOT execute unconditional whole-table `DELETE FROM` + full re-insert across unmodified rows.

#### Scenario: Single claim touched mutation updates only the affected claim row

r[kiln.storage.fleet_row_delta.scenario]
- GIVEN a fleet database populated with 500 claims, 50 sessions, and 100 decisions
- WHEN a `touched` or `renew` mutation updates one claim row
- THEN SQLite executes row-targeted SQL affecting only that `claim_id` row in `fleet_claims`, inserts one `fleet_watch_log` row, updates `fleet_meta`, and touches zero unrelated rows in any other `fleet_*` table

### Requirement: Monolithic fleet JSON blob dual-write is retired from hot mutation paths

r[kiln.storage.retire_blob_dual_write] Hot fleet mutations and `touched` hooks MUST persist solely to normalized `fleet_*` tables without serializing or rewriting the monolithic `implementation_state` (`kind = 'fleet'`) JSON blob; legacy blob reads MUST be restricted to one-time idempotent migration backfill on pre-migration databases.

#### Scenario: Fleet mutations succeed with zero writes to implementation_state fleet blob

r[kiln.storage.retire_blob_dual_write.scenario]
- GIVEN an initialized normalized fleet database with `DualWriteMode::Enabled` retired from runtime mutations
- WHEN `claim`, `touched`, `decision`, and `swarm` mutations execute
- THEN zero `UPDATE` or `INSERT` statements target `implementation_state` for `kind = 'fleet'` and `fleet_meta` records the monotonic `head_rv`

### Requirement: Multi-host fleet state deltas replicate through Aspen/Molten

r[kiln.storage.aspen_replication] Committed normalized fleet row deltas and causal `head_rv` watermarks MUST replicate across participating hosts through the Aspen/Molten distributed backend (`kiln-adapter-aspen` backed by `molten-raft-core` and `molten-dataspace-core`), orchestrated by Lattice workflows (`workflows/*.ncl`), with any upstream Molten or Cairn protocol gaps fixed directly in `OnixResearch/*`.

#### Scenario: Peer host converges on committed row deltas without full snapshot transfer

r[kiln.storage.aspen_replication.scenario]
- GIVEN a two-host Aspen/Molten cluster (`britton-desktop` and `aspen3`) replicating normalized fleet state at `head_rv = 42`
- WHEN a claim renewal and session update commit on the leader at `head_rv = 43`
- THEN only the causal row deltas for `rv = 43` replicate through Molten to the peer without serializing or shipping a full `FleetState` JSON blob
