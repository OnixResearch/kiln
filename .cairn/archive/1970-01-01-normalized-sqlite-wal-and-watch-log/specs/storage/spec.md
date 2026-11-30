# Normalized SQLite Storage, WAL Mode, and Watch Log Specification Delta

## Purpose

Eliminate `O(N)` full-blob rewrites of `FleetState` in `crates/kiln-implementer` by storing fleet domains and watch events in normalized indexed SQLite tables with monotonic `rv` keys, safe dual-write migration, WAL hot-writer concurrency, and snapshot-safe read-only observation.

## ADDED Requirements

### Requirement: Fleet state is stored in normalized indexed SQLite tables

r[kiln.storage.normalized_tables] `crates/kiln-implementer/src/fleet.rs` MUST persist claims, machine specs, machine statuses, cordons, taints, finalizers, and watch events in dedicated indexed SQLite tables (`fleet_watch_log`, `fleet_claims`, `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_cordons`, `fleet_taints`, `fleet_finalizers`) so single-entity mutations update only the affected row(s) and `fleet_watch_log` within one `IMMEDIATE` transaction.

### Requirement: Watch log enforces monotonic rv primary keys and bounded retention

r[kiln.storage.watch_log] `fleet_watch_log` MUST assign strictly monotonic `rv INTEGER PRIMARY KEY` values across committed mutations and enforce bounded retention (`MAX_WATCH_RING_EVENTS`), returning `WatchError::TooOld` when a caller resumes from a pruned cursor.

#### Scenario: Resuming past pruned watch rows returns TooOld without partial data

r[kiln.storage.watch_log.too_old]
- GIVEN `fleet_watch_log` has committed events up to `rv = 5000` and pruned events with `rv <= 904`
- WHEN a consumer queries `read_watch_since(cursor_rv = 500)`
- THEN the store returns `WatchError::TooOld { cursor_rv: 500, oldest_rv: 905, current_head_rv: 5000 }`

### Requirement: Legacy blob databases migrate cleanly with dual-write verification

r[kiln.storage.migration] Opening an existing database containing an `implementation_state` (`kind = 'fleet'`) blob MUST deterministically backfill the normalized tables once inside an `IMMEDIATE` transaction without losing claims, specs, statuses, cordons, taints, finalizers, or watch head `rv`.

r[kiln.storage.dual_write] When configured in `DualWriteMode::Enabled`, mutations MUST update both normalized tables and the legacy `implementation_state` `"fleet"` row atomically so legacy readers and parity checks observe identical state.

### Requirement: WAL hot writer coexists with sidecar-safe read-only snapshot observation

r[kiln.storage.wal_writer] `crates/kiln-implementer/src/lib.rs` MUST provide a WAL-mode opener (`PRAGMA journal_mode = WAL`, `PRAGMA synchronous = NORMAL`, bounded `wal_autocheckpoint`) for hot `kiln-fleet` writer pools.

r[kiln.storage.read_only_snapshot] Read-only observers inspecting a WAL-mode database MUST read through a point-in-time snapshot (`open_read_only_snapshot`) materialized into an isolated rollback-journal copy opened with `SQLITE_OPEN_READ_ONLY` and `PRAGMA query_only = ON`, without blocking writers or creating `-wal`/`-shm` sidecars next to the source database.

#### Scenario: Direct open_read_only continues to refuse in-place WAL files

r[kiln.storage.read_only_snapshot.refusal]
- GIVEN a fleet SQLite database opened by `kiln-fleet` in WAL mode
- WHEN a caller invokes `Implementer::open_read_only(path, enrollment)` directly on the live WAL database path
- THEN `Implementer::open_read_only` refuses the open before SQLite touches disk, preserving zero `-wal`/`-shm` sidecar creation, while `Implementer::open_read_only_snapshot` succeeds cleanly
