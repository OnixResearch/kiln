## Why

`crates/kiln-implementer/src/fleet.rs` currently serializes the entire `FleetState` struct—claims, sessions, decisions, swarms, machine specs, statuses, cordons, taints, disruption budgets, finalizers, and the 4,096-entry `WatchRing`—as a single monolithic JSON blob row (`FLEET_STATE_KIND = "fleet"`) inside `implementation_state`. Every single fleet mutation deserializes, rewrites, and re-serializes the entire blob under a rollback-journal immediate transaction, causing `O(N)` write amplification, unnecessary contention on hot paths (`claims`, `machine_statuses`, `watch`), and blocking `open_read_only` inspection when paired with high-frequency writers.

## What Changes

- Normalize fleet state in `crates/kiln-implementer/src/{lib,fleet}.rs` from the single `implementation_state` JSON blob into indexed SQLite tables:
  - `fleet_watch_log` (monotonic `rv INTEGER PRIMARY KEY`, `kind`, `resource`, `resource_key`, `observed_ms`, `payload_json`)
  - `fleet_claims` (`claim_id PRIMARY KEY`, scope/target/path indexes, `state`, `fence`, `expires_ms`, payload)
  - `fleet_machine_specs` (`host PRIMARY KEY`, `spec_generation`, `target_rev`, payload)
  - `fleet_machine_statuses` (`host PRIMARY KEY`, `observed_generation`, `observed_rev`, `updated_ms`, payload)
  - `fleet_cordons` (`host PRIMARY KEY`, `cordoned`, `updated_ms`, payload)
  - `fleet_taints` (`host`, `taint_key`, `effect`, payload, indexed by `(host, taint_key)`)
  - `fleet_finalizers` (`attempt_id PRIMARY KEY`, `state`, `next_retry_ms`, payload)
- Add monotonic `rv` allocation and bounded retention pruning on `fleet_watch_log` matching `kiln_core::fleet::watch` semantics (`MAX_WATCH_RING_EVENTS`, `WatchError::TooOld` when `cursor_rv` precedes the oldest retained `rv`).
- Add one-shot schema migration plus bounded dual-write compatibility mode (`implementation_state` `"fleet"` row + normalized tables) so rolling upgrades and legacy rollback-journal observers remain consistent until dual-write is retired.
- Enable SQLite WAL mode (`PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, bounded `wal_autocheckpoint`) for the hot fleet writer (`kiln-fleet`), paired with a snapshot-based read-only observer path that preserves `Implementer::open_read_only` safety (never creating `-wal`/`-shm` sidecars on read-only DB paths).

## Impact

- **Crates**: `crates/kiln-implementer/src/{lib,fleet,observation}.rs`, `crates/kiln-fleet/src/store.rs`.
- **Core/Shell boundary**: Pure transition and watch semantics stay in `kiln-core::fleet`; `kiln-implementer` owns SQLite schema, transactions, WAL configuration, and migration.
- **Safety**: `Implementer::open_read_only` continues to refuse raw in-place WAL opens that could materialize `-wal`/`-shm` files, while snapshot-based read-only observation reads a consistent point-in-time snapshot safely.
- **Testing**: Positive and negative SQLite migration, dual-write parity, monotonic `rv` watch pagination, WAL concurrent reader/writer, and `open_read_only` refusal + snapshot observer tests.
