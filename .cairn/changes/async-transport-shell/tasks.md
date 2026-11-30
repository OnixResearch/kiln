## Phase 1: Async Transport & Bounded Pool in `kiln-http-shell`

- [ ] [serial] Add `tokio` + `hyper` async HTTP/1.1 + HTTP/2 server runtime to `crates/kiln-http-shell` with `HttpLimits`, header/idle deadlines, graceful shutdown drain, and `#![forbid(unsafe_code)]`. r[kiln.transport.async.hyper_shell] r[kiln.transport.async.bounds]
- [ ] [parallel] Implement `WatchHub` over `tokio::sync::broadcast` with `MAX_CONCURRENT_WATCH_STREAMS` admission, replay-then-tail handoff, and lagged-client `resync_required` eviction. r[kiln.transport.async.watch_fanout] r[kiln.transport.async.watch_lagged]
- [ ] [parallel] Implement bounded `spawn_blocking` `SqlitePool` (`MAX_SQLITE_WRITERS = 1`, `SQLITE_POOL_SIZE` readers, `SQLITE_ACQUIRE_TIMEOUT_MS`) inside `kiln-http-shell` (or shared shell crate) so reactor threads never block on SQLite I/O. r[kiln.transport.async.sqlite_pool]

## Phase 2: Migrate the Five HTTP Server Loops

- [ ] [serial] Migrate `crates/kiln-fleet/src/server.rs` onto `kiln-http-shell` async mode and wire `/v1/watch` SSE to `WatchHub` without changing `kiln-core` (`no_std + alloc`). r[kiln.transport.async.hyper_shell] r[kiln.transport.async.core_sync]
- [ ] [serial] Migrate `crates/kiln-web-service/src/server.rs` (removing `ACCEPT_INTERVAL` polling and 64-stream `MAX_SSE_CONNECTIONS`) and `crates/kiln-web-service/src/preview/service.rs` onto `kiln-http-shell` async mode. r[kiln.transport.async.hyper_shell] r[kiln.transport.async.watch_fanout]
- [ ] [parallel] Migrate `crates/kiln-hosted` HTTP bridge/service listener onto `kiln-http-shell` async mode while preserving existing `iroh` QUIC `transport.rs` invariants. r[kiln.transport.async.hyper_shell]

## Phase 3: Scale, Slowloris, and Boundary Verification

- [ ] [serial] Add positive and negative integration tests covering 10,000+ concurrent SSE/watch subscribers, HTTP/2 stream multiplexing, slowloris `408` timeout, oversized header/body `431`/`413`, lagged subscriber eviction, and SQLite pool saturation `503`. r[kiln.transport.async.watch_fanout] r[kiln.transport.async.bounds] r[kiln.transport.async.sqlite_pool]
- [ ] [serial] Verify `cargo check -p onix-kiln-core --no-default-features` and `cargo test --workspace` pass with zero async runtime symbols in `kiln-core` and zero edits to `crates/kiln-web-service/src/*.js`. r[kiln.transport.async.core_sync]
