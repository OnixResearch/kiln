# Web Relational Storage Specification Delta

## Purpose

Replace `kiln-web-service`'s monolithic `service_state WHERE id=1` JSON blob with normalized relational SQLite tables, enable append-only batched log-chunk ingestion without full-DB rewrites or per-chunk `FULL` fsync, drop `Mutex<Engine>` prior to network/provider I/O, and lazy-verify retained blobs on read rather than hashing all retained bytes on startup.

## ADDED Requirements

### Requirement: Web service state persists in normalized relational SQLite tables

r[kiln.storage.web_relational_tables] `crates/kiln-web-service/src/engine/model/disk/db.rs` and `readonly.rs` MUST store CI engine state in normalized schema-v2 relational tables (`service_meta`, `enrolled_projects`, `runs`, `run_logs`, `artifacts`, `notifications`, `feeds`, `requests`, `fanouts`, `audit_events`) instead of a single-row `service_state WHERE id=1` JSON blob, and MUST deterministically migrate existing `user_version = 1` databases inside one `IMMEDIATE` transaction.

#### Scenario: Schema v1 database migrates losslessly to schema v2 relational tables

r[kiln.storage.web_relational_tables.scenario]
- GIVEN an existing `service.sqlite` at `user_version = 1` containing enrolled projects, active runs, log chunks, artifacts, runbook notifications, and feed subscriptions inside `service_state WHERE id=1`
- WHEN `Store::open` opens the database under the schema-v2 migration path
- THEN `PRAGMA user_version` advances to `2`, all entities populate their corresponding normalized tables with exact field parity, and subsequent mutations update only affected rows

### Requirement: Log-chunk ingestion is append-only and batched without full-DB rewrites

r[kiln.storage.web_batched_log_ingest] `crates/kiln-web-service/src/engine/model/media/logio.rs` (`upload_log` / `admit_log_chunk`) MUST ingest validated log chunks via append-only `INSERT` into `run_logs` using bounded group-commit batching under WAL mode, without serializing `DurableState` JSON or forcing `PRAGMA synchronous=FULL` fsync per individual log chunk.

#### Scenario: High-rate log chunk uploads append in O(1) per chunk without full-DB serialization

r[kiln.storage.web_batched_log_ingest.scenario]
- GIVEN an active run with 1,000 existing log chunks across its nodes
- WHEN a worker streams 64 consecutive `upload_log` chunks
- THEN each chunk validates cursor/BLAKE3 continuity and appends via targeted `run_logs` batch inserts without encoding or rewriting the rest of the database or issuing 64 separate `FULL` fsync barriers

### Requirement: Engine mutex is never held across network or provider I/O

r[kiln.storage.web_lock_free_io] `crates/kiln-web-service` (`engine/model/life/poll.rs`, `server/boot/loops.rs`, `server/dispatch/coreapi/engine.rs`, and `media/logio.rs`) MUST release `std::sync::Mutex<Engine>` before executing any provider RPC (`recover_dispatch`, `reconcile`, `observe`), fleet HTTP call (`live_claims`), feed fetch, or notification delivery, re-acquiring the lock solely for short in-memory admission and SQLite commit.

#### Scenario: Slow provider or feed RPC does not block concurrent HTTP reads on Engine

r[kiln.storage.web_lock_free_io.scenario]
- GIVEN `run_engine_poll_loop` or `run_feed_refresh_loop` initiates a provider `observe` or `feeds::fetch` call taking 500ms
- WHEN an operator client issues `GET /api/session` or `GET /api/runs` concurrently during that 500ms window
- THEN the concurrent HTTP read acquires `Mutex<Engine>` immediately without waiting for the slow network call

### Requirement: Retained artifacts and logs are lazy-verified on read rather than O(total bytes) at startup

r[kiln.storage.web_lazy_blob_verify] `load_and_verify_state` in `crates/kiln-web-service/src/engine/model/disk/db.rs` MUST reconcile directory index metadata on startup in $O(\text{runs})$ time without reading and BLAKE3-hashing every retained artifact and log byte on disk, deferring full cryptographic content verification to read time (`read_retained` / `verify_retained`) and failing closed on mismatch.

#### Scenario: Startup latency stays bounded and corrupted blob fails closed when read

r[kiln.storage.web_lazy_blob_verify.scenario]
- GIVEN a service state directory holding 500 MiB of retained log chunks and artifacts across completed runs, with one unreferenced-on-startup log file corrupted on disk
- WHEN `Store::open` starts the service
- THEN startup completes without hashing the 500 MiB payload, and a subsequent read of the corrupted log chunk fails closed with HTTP `503` (`log_content_conflict`)
