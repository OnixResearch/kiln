## Async Transport Architecture (`kiln-http-shell`)

`crates/kiln-http-shell` retains its existing synchronous HTTP/1.1 parser for minimal loopback test fixtures behind default features and adds an `async-server` module backed by `tokio` and `hyper` (HTTP/1.1 + HTTP/2 `auto::Builder`):

- **Named Transport Bounds**:
  - `MAX_CONCURRENT_CONNECTIONS: usize = 16_384` (global semaphore-enforced connection admission; rejects excess with `503 Service Unavailable`)
  - `MAX_CONCURRENT_WATCH_STREAMS: usize = 10_240` (dedicated semaphore for long-lived SSE/watch streams so watch traffic cannot starve control-plane RPCs)
  - `HEADER_READ_TIMEOUT_MS: u64 = 5_000` and `IDLE_KEEPALIVE_TIMEOUT_MS: u64 = 30_000` (slowloris and idle connection reaper)
  - `WATCH_BROADCAST_CAPACITY: usize = 4_096` (aligned with `kiln_core::fleet::watch::MAX_WATCH_RING_EVENTS`)
  - `SQLITE_POOL_SIZE: usize = 8` and `SQLITE_ACQUIRE_TIMEOUT_MS: u64 = 5_000`
- **Request Router Abstraction**:
  - Services implement an async request adapter `AsyncServiceHandler` accepting bounded `HttpRequest` (or streaming request body capped at `HttpLimits::max_body_bytes`) and returning `HttpResponse` or `SseStreamHandle`.
  - Pure routing and state transitions remain synchronous calls into `kiln-core` wrapped by thin shell handlers.

## Broadcast Watch & SSE Fanout

- One shared `WatchHub` owns a `tokio::sync::broadcast::Sender<WatchFrame>` fed sequentially on committed state changes (carrying monotonic `resourceVersion` and periodic `Bookmark` heartbeats at `DEFAULT_WATCH_BOOKMARK_INTERVAL_MS`).
- Each SSE client (`GET /v1/watch` in `kiln-fleet` or `GET /api/events` in `kiln-web-service`) registers a `broadcast::Receiver`, optionally replays missed events from `kiln_core::fleet::watch::watch_since(since_rv)` before switching to live tail, and emits SSE frames via an async `hyper` streaming body with zero per-connection OS threads.
- If a slow client triggers `broadcast::error::RecvError::Lagged`, `WatchHub` immediately emits an explicit `resync_required` event (or HTTP `410` on initial `?since=` miss) and closes the stream cleanly rather than buffering unbounded memory.

## Bounded `spawn_blocking` SQLite Pool

- Synchronous `rusqlite::Connection` handles remain isolated behind `SqlitePool` (`tokio::sync::Semaphore` + `crossbeam`/`VecDeque` idle queue + `tokio::task::spawn_blocking`), preventing SQLite lock contention or WAL checkpoints from stalling Tokio reactor threads.
- Writes serialize through a single writer slot (`MAX_SQLITE_WRITERS = 1`) while reads scale across `SQLITE_POOL_SIZE` WAL-mode read-only connections.

## Five-Server Consolidation Plan

1. `crates/kiln-fleet/src/server.rs` (`kiln-fleet` API + `/v1/watch` SSE) replaces `MAX_CONNECTIONS = 32` blocking `TcpListener::incoming` threads with `kiln-http-shell` async multi-bind server.
2. `crates/kiln-web-service/src/server.rs` replaces the `ACCEPT_INTERVAL = 25ms` polling loop and `MAX_SSE_CONNECTIONS = 64` thread-pinned `SseHub` with `kiln-http-shell` async HTTP/1.1+HTTP/2 + `WatchHub`.
3. `crates/kiln-web-service/src/preview/service.rs` replaces its blocking `TcpListener` + `TcpStream` loop with `kiln-http-shell` async loopback server while retaining its `TempDir` and `MAX_HTTP_REQUEST` bounds.
4. `crates/kiln-hosted/src/bridge.rs` and `crates/kiln-hosted/src/service.rs` unify their HTTP control-plane listener onto `kiln-http-shell` async mode alongside the existing `iroh` QUIC transport (`transport.rs`).
5. `crates/kiln-http-shell` preserves `HttpLimits` parity across all five endpoints so `413 Payload Too Large`, `431 Request Header Fields Too Large`, `408 Request Timeout`, and `503 Busy` behave identically everywhere.
