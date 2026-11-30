## Why

Kiln currently runs five separate hand-rolled blocking `std::net::TcpListener` + thread-per-connection HTTP/1.x server loops across `crates/kiln-fleet/src/server.rs` (`MAX_CONNECTIONS = 32`), `crates/kiln-web-service/src/server.rs` (`ACCEPT_INTERVAL = 25ms`, `MAX_SSE_CONNECTIONS = 64`, `MAX_SSE_SUBSCRIBER_QUEUE = 64`), `crates/kiln-web-service/src/preview/service.rs`, and `crates/kiln-hosted` (`bridge.rs` / `service.rs`). Thread-pinned SSE connections cap live dashboard and fleet watch subscribers at 64 streams, waste OS threads sleeping on `ACCEPT_INTERVAL`, duplicate request parsing and timeout enforcement outside `crates/kiln-http-shell`, and block SQLite writers across request threads.

## What Changes

- Add an opt-in async HTTP/1.1 + HTTP/2 server runtime to `crates/kiln-http-shell` built on `tokio` + `hyper` with bounded header/body limits (`HttpLimits`), slowloris/idle connection deadlines, graceful drain on shutdown, and zero `unsafe` code (`#![forbid(unsafe_code)]`).
- Replace the 64-connection thread-pinned SSE queues with a shared `tokio::sync::broadcast` watch/SSE fanout hub in `kiln-http-shell` wired to `kiln-core::fleet::watch` (`resourceVersion` + `Bookmark` + `410 resync_required`), scaling to `MAX_CONCURRENT_WATCH_STREAMS = 10_000+` concurrent connections with lagged-receiver slow-client eviction.
- Introduce a bounded `spawn_blocking` SQLite connection pool (`DEFAULT_SQLITE_POOL_SIZE`, `SQLITE_ACQUIRE_TIMEOUT_MS`) so async request handlers never stall Tokio reactor worker threads on synchronous SQLite queries or `PRAGMA` / WAL checkpoints.
- Migrate all five server entry points (`kiln-fleet/src/server.rs`, `kiln-web-service/src/server.rs`, `kiln-web-service/src/preview/service.rs`, `kiln-web-service/examples/explore.rs` / `projected-runtime.rs` harnesses where applicable, and `kiln-hosted` HTTP bridge/service listener) onto the shared `kiln-http-shell` async transport while preserving 100% pure synchronous `no_std + alloc` semantics inside `kiln-core`.

## Impact

- **Crates**: `crates/kiln-http-shell`, `crates/kiln-fleet`, `crates/kiln-web-service`, `crates/kiln-hosted`, and `crates/kiln-adapter-webhook` (kept compatible with sync or async `kiln-http-shell` modes).
- **Core/Shell boundary**: Zero `tokio`, `hyper`, async traits, clocks, or I/O dependencies enter `crates/kiln-core` (`no_std + alloc` remains unchanged).
- **Vanilla-JS freeze**: Zero edits to frozen `crates/kiln-web-service/src/*.js`; existing `/api/events` and `/v1/watch` wire contracts stay backward-compatible.
- **Testing**: Connection-scale harness (`>= 10_000` concurrent SSE/watch subscribers), slowloris/oversized-header rejection, lagged subscriber `resync_required` eviction, HTTP/2 multiplexing, and `kiln-core` pure test suite preservation.
