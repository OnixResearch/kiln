## Phase 1: Normalized Schema & Watch Log

- [x] [serial] Add DDL and indexes for `fleet_watch_log`, `fleet_claims`, `fleet_machine_specs`, `fleet_machine_statuses`, `fleet_cordons`, `fleet_taints`, `fleet_finalizers`, and `fleet_meta` in `crates/kiln-implementer/src/fleet.rs`. r[kiln.storage.normalized_tables]
- [x] [serial] Implement monotonic `rv` assignment, incremental row reads/writes, and bounded `MAX_WATCH_RING_EVENTS` pruning with `WatchError::TooOld` cursor checks on `fleet_watch_log`. r[kiln.storage.watch_log]

## Phase 2: Migration & Dual-Write Parity

- [x] [serial] Implement idempotent single-transaction backfill from `implementation_state` (`kind = 'fleet'`) into the normalized tables. r[kiln.storage.migration]
- [x] [parallel] Add `DualWriteMode` (`Enabled` / `NormalizedOnly`) and round-trip parity assertions comparing reconstructed `FleetState` against legacy blob state. r[kiln.storage.dual_write]

## Phase 3: WAL Writer & Safe Snapshot Observer

- [ ] [serial] Add `Implementer::open_wal` (with `journal_mode=WAL`, `synchronous=NORMAL`, bounded `wal_autocheckpoint`) in `crates/kiln-implementer/src/lib.rs` and wire `kiln-fleet` `store.rs` to use pooled WAL writers. (`Implementer::open_wal` implemented and verified; `kiln-fleet/src/store.rs` wiring pending follow-up.) r[kiln.storage.wal_writer]
- [x] [parallel] Implement `Implementer::open_read_only_snapshot` for consistent read-only observation of WAL-mode databases while preserving `Implementer::open_read_only` in-place WAL refusal (`sqlite_header_names_wal`). r[kiln.storage.read_only_snapshot]
- [x] [serial] Run positive and negative SQLite tests covering concurrent WAL writes, `TooOld` watch pruning, dual-write parity, migration idempotency, and `open_read_only` WAL refusal vs snapshot observer success. r[kiln.storage.read_only_snapshot.refusal] r[kiln.storage.watch_log.too_old]
