## Normalized SQLite Schema (`crates/kiln-implementer/src/fleet.rs`)

Schema migration (`SCHEMA_VERSION >= 2`) creates indexed relational tables alongside `implementation_state`:
- `fleet_watch_log (rv INTEGER PRIMARY KEY, kind TEXT NOT NULL, resource TEXT NOT NULL, resource_key TEXT NOT NULL, observed_ms INTEGER NOT NULL, payload_json TEXT)` with index on `(resource, rv)` and `(observed_ms)`.
- `fleet_claims (claim_id TEXT PRIMARY KEY, target TEXT NOT NULL, scope_path TEXT NOT NULL, state TEXT NOT NULL, fence INTEGER NOT NULL, expires_ms INTEGER NOT NULL, holder_tool TEXT NOT NULL, payload_json TEXT NOT NULL)` with indexes on `(state, expires_ms)` and `(target, scope_path, state)`.
- `fleet_machine_specs (host TEXT PRIMARY KEY, spec_generation INTEGER NOT NULL, target_rev TEXT NOT NULL, payload_json TEXT NOT NULL)`.
- `fleet_machine_statuses (host TEXT PRIMARY KEY, observed_generation INTEGER NOT NULL, observed_rev TEXT, updated_ms INTEGER NOT NULL, payload_json TEXT NOT NULL)`.
- `fleet_cordons (host TEXT PRIMARY KEY, cordoned INTEGER NOT NULL, updated_ms INTEGER NOT NULL, payload_json TEXT NOT NULL)`.
- `fleet_taints (host TEXT NOT NULL, taint_key TEXT NOT NULL, taint_effect TEXT NOT NULL, payload_json TEXT NOT NULL, PRIMARY KEY (host, taint_key, taint_effect))`.
- `fleet_finalizers (attempt_id TEXT PRIMARY KEY, status TEXT NOT NULL, attempt_count INTEGER NOT NULL, next_retry_ms INTEGER NOT NULL, payload_json TEXT NOT NULL)` with index on `(status, next_retry_ms)`.

## Monotonic `rv` & Watch Log Retention

- Every committed fleet mutation appends a row to `fleet_watch_log` in the same SQLite `IMMEDIATE` transaction as the mutated normalized table row(s), using SQLite's monotonic `INTEGER PRIMARY KEY` (`rv`) so `rv` increments strictly without deserializing prior watch history.
- Retention pruning deletes rows where `rv <= head_rv - MAX_WATCH_RING_EVENTS` (or configured bound), recording `oldest_retained_rv` in a lightweight `fleet_meta` key-value table so `read_watch_since(cursor_rv)` still returns `WatchError::TooOld` deterministically even when `fleet_watch_log` is empty or pruned.

## Dual-Write Migration & Compatibility

- On opening an existing database that contains `implementation_state` (`kind = 'fleet'`) and empty normalized tables, a single `IMMEDIATE` transaction backfills all 7 normalized tables and `fleet_meta` (`migrated_from_blob = 1`).
- While `DualWriteMode::Enabled` is active during rollout, mutations write normalized tables first and also refresh the legacy `"fleet"` row (or bounded summary), allowing read verification tests to assert exact equivalence between `FleetState` reconstructed from normalized tables and legacy blob state before switching to `DualWriteMode::NormalizedOnly`.

## WAL Hot Writer & Snapshot Read-Only Observer

- Hot writer pools (`Implementer::open_wal` / `PooledConnection` used by `kiln-fleet`) configure:
  - `PRAGMA journal_mode = WAL;`
  - `PRAGMA synchronous = NORMAL;`
  - `PRAGMA wal_autocheckpoint = 1000;`
  - `PRAGMA busy_timeout = BUSY_TIMEOUT_MS;`
- `Implementer::open_read_only(path, enrollment)` keeps its existing `sqlite_header_names_wal` guard: opening a live WAL-mode file directly with `SQLITE_OPEN_READ_ONLY` is explicitly refused so read-only callers never create `-wal` or `-shm` sidecar files on disk.
- A new `Implementer::open_read_only_snapshot(source_path, snapshot_dir, enrollment)` (or `snapshot_to_rollback_copy`) uses SQLite's online backup API (or reads a writer-checkpointed rollback-journal snapshot file) into an isolated temporary rollback-journal database opened with `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, ensuring zero sidecar writes near `source_path` and consistent snapshot reads even under active WAL writes.
