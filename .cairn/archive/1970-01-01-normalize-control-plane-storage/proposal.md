## Why

Kiln's control-plane persistence still performs full-table rewrites and monolithic JSON blob serialization on routine mutations and polls:
1. `crates/kiln-implementer/src/fleet.rs` normalizes 6 entity domains (`fleet_claims`, `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_pauses`, `fleet_taints`, `fleet_finalizers`) plus `fleet_watch_log`, yet leaves `sessions`, `decisions`, `swarms`, `disruption_budgets`, and `watch` inside the `FleetState` blob, executes `DELETE FROM` + full-table re-insert in `sync_normalized_fleet_tables`, and defaults to `DualWriteMode::Enabled`—rewriting the entire `implementation_state` `"fleet"` JSON row on every mutation and `touched` hook.
2. `crates/kiln-web-service/src/engine/model/disk/db.rs` and `media/logio.rs` persist all `DurableState` inside one `service_state WHERE id=1` JSON blob (`UPDATE service_state SET state=?1 WHERE id=1`), forcing a full-DB JSON rewrite and `PRAGMA synchronous=FULL` fsync on every single log chunk (`admit_log_chunk`), while holding `Mutex<Engine>` across synchronous network/provider I/O (`refresh`, `poll`, `runbooks`, `feeds`) and hashing every retained artifact and log blob ($O(\text{total bytes})$) on startup in `load_and_verify_state`.
3. `GET /v1/snapshot` (`crates/kiln-fleet/src/service/endpoints/nodes/bundle.rs` and `leases/backlog/view.rs`) serializes up to 100 expired claims (~76 KB) and full `work.ranked`/`work.blocked` payloads (~334 items / ~333 KB) inline on every control-plane poll.

## What Changes

- **Complete Fleet Relational Normalization & Delta SQL (`kiln-implementer`)**:
  - Normalize the remaining `FleetState` entities into dedicated indexed SQLite tables (`fleet_sessions`, `fleet_decisions`, `fleet_swarms`, `fleet_swarm_members`, `fleet_swarm_posts`, `fleet_disruption_budgets`) and make `fleet_watch_log` + `fleet_meta` the sole watch-ring store.
  - Replace `DELETE FROM` + full-table re-insert in `sync_normalized_fleet_tables` with targeted row-delta SQL (`INSERT` / `UPDATE` / `DELETE` scoped strictly to mutated entity keys).
  - Retire `DualWriteMode::Enabled` monolithic `"fleet"` JSON blob rewrites from hot mutation and `touched` paths, retaining only a one-time idempotent legacy-blob migration on pre-v2 databases.
- **Relational Web Engine Storage & Lock-Free I/O (`kiln-web-service`)**:
  - Replace the single-row `service_state WHERE id=1` blob with normalized relational SQLite tables (`runs`, `run_logs`, `artifacts`, `notifications`, `feeds`, plus supporting state tables) and deterministic schema-v1 to schema-v2 migration.
  - Convert log-chunk ingestion in `media/logio.rs` to append-only batched `run_logs` inserts without full-DB JSON serialization or per-chunk `FULL` fsync.
  - Refactor `Engine` call sites (`loops.rs`, `life/poll.rs`, `coreapi/engine.rs`, `media/logio.rs`) to drop `Mutex<Engine>` before all network/provider I/O.
  - Replace $O(\text{total bytes})$ startup retained-blob hashing in `load_and_verify_state` with lazy BLAKE3 verification on read (`read_retained` / `verify_retained`).
- **Slim & Paginated `GET /v1/snapshot` (`kiln-fleet`)**:
  - Slim default `GET /v1/snapshot` responses to omit inline `expired_claims` and full `work` item blobs, exposing compact counts/cursors and explicit paginated routes (`/v1/claims?state=expired&cursor=...`, `/v1/work?cursor=...&limit=...`).
- **Lattice Orchestration, Aspen/Molten Replication & Rising-Tide Mandate**:
  - Orchestrate schema migration parity, compaction, and multi-host verification gates through typed Lattice workflows (`workflows/*.ncl`).
  - Replicate committed normalized row deltas and causal watch cursors across hosts via Aspen/Molten (`molten-raft-core` / `molten-dataspace-core` through `kiln-adapter-aspen` and `kiln-adapter-mantle`) instead of shipping monolithic JSON snapshots.
  - Fix any upstream SQLite/replication/Cairn gaps directly in `OnixResearch/*` (`molten`, `cairn`, `lattice`) under the Cross-Repo Rising-Tide Mandate rather than adding local workarounds.

## Impact

Crates: `crates/kiln-implementer`, `crates/kiln-fleet`, `crates/kiln-fleet-core`, `crates/kiln-web-service`, `crates/kiln-adapter-aspen`, `crates/kiln-adapter-mantle`, `crates/kiln-conformance`, and `workflows/*.ncl`. Upstream coordination with `OnixResearch/aspen`, `OnixResearch/cairn`, and `OnixResearch/lattice`. Zero Python or POSIX shells.
