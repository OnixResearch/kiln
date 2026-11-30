# Async Transport Shell Specification Delta

## Purpose

Unify Kiln's duplicated blocking `TcpListener` HTTP servers onto one bounded async HTTP/1.1 + HTTP/2 shell in `kiln-http-shell` supporting 10,000+ concurrent SSE/watch streams while keeping `kiln-core` strictly synchronous and `no_std + alloc`.

## ADDED Requirements

### Requirement: Shared async HTTP/1.1 + HTTP/2 shell serves all HTTP endpoints

r[kiln.transport.async.hyper_shell] `kiln-http-shell` MUST provide an async HTTP/1.1 + HTTP/2 server runtime built on `tokio` and `hyper` with `#![forbid(unsafe_code)]`, and `kiln-fleet`, `kiln-web-service` (main and preview servers), and `kiln-hosted` HTTP listeners MUST run on this shared shell rather than hand-rolled `TcpListener` + `thread::spawn` + `ACCEPT_INTERVAL` loops.

#### Scenario: HTTP/2 multiplexing and HTTP/1.1 keep-alive share one listener

r[kiln.transport.async.bounds]
- GIVEN a server running on `kiln-http-shell` async mode with `HttpLimits`, `HEADER_READ_TIMEOUT_MS`, and `MAX_CONCURRENT_CONNECTIONS`
- WHEN a client opens an HTTP/2 multiplexed stream or sends HTTP/1.1 keep-alive requests, and a peer sends stalled or oversized headers exceeding `HEADER_READ_TIMEOUT_MS` or `max_header_bytes`
- THEN valid requests succeed on the shared listener while stalled or oversized connections fail closed with HTTP `408` or `431` without blocking other clients

### Requirement: Broadcast watch fanout scales past 10,000 concurrent SSE streams with bounded memory

r[kiln.transport.async.watch_fanout] `WatchHub` MUST fan out committed watch and console events via `tokio::sync::broadcast` without spawning one OS thread per subscriber, supporting at least `10,000` concurrent SSE streams (`MAX_CONCURRENT_WATCH_STREAMS >= 10_240`).

#### Scenario: Lagged SSE subscriber is evicted cleanly without unbounded buffering

r[kiln.transport.async.watch_lagged]
- GIVEN `WatchHub` is configured with bounded ring capacity `WATCH_BROADCAST_CAPACITY`
- WHEN a slow subscriber falls more than `WATCH_BROADCAST_CAPACITY` events behind the publisher
- THEN `WatchHub` emits an explicit `resync_required` event frame and closes only that slow stream while healthy subscribers continue receiving frames uninterrupted

### Requirement: Synchronous SQLite persistence runs on a bounded blocking pool

r[kiln.transport.async.sqlite_pool] Async handlers MUST execute all SQLite operations through a bounded `spawn_blocking` `SqlitePool` (`MAX_SQLITE_WRITERS = 1`, `SQLITE_POOL_SIZE` readers, `SQLITE_ACQUIRE_TIMEOUT_MS`) so reactor threads never block on disk or lock I/O.

#### Scenario: Pool saturation fails closed instead of stalling Tokio workers

r[kiln.transport.async.sqlite_timeout]
- GIVEN all SQLite read slots are held past `SQLITE_ACQUIRE_TIMEOUT_MS`
- WHEN an async handler requests a database read
- THEN `SqlitePool::acquire` returns a timeout error mapped to HTTP `503` while non-DB health and watch heartbeats continue responding on the async reactor

### Requirement: Core state machine remains strictly synchronous and no_std

r[kiln.transport.async.core_sync] `kiln-core` MUST remain `#![no_std]` with `alloc` only and MUST NOT import `tokio`, `hyper`, async runtimes, or I/O types as part of async transport adoption.

#### Scenario: Pure core compiles and passes tests without std or tokio

r[kiln.transport.async.core_no_std]
- GIVEN the workspace after migrating all five HTTP servers to `kiln-http-shell` async mode
- WHEN `cargo check -p onix-kiln-core --no-default-features` and core unit tests execute
- THEN `onix-kiln-core` builds cleanly with zero async runtime dependencies
