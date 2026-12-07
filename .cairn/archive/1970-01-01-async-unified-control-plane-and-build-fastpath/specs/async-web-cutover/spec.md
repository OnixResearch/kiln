# Async Web Cutover Specification Delta

## Purpose

Cut production `kiln-web-service` over from the 25ms-poll synchronous thread-per-request listener (`runtime.rs`) to `AsyncWeb` after fixing `convert.rs` header fidelity and JSON double-encoding, offloading blocking `pulse` collection onto `spawn_blocking`, and isolating background loop faults with backoff instead of crashing the server.

## ADDED Requirements

### Requirement: Production kiln-web-service serves HTTP/1.1 and HTTP/2 via AsyncWeb

r[kiln.transport.web_async_cutover] `crates/kiln-web-service/src/server/boot/runtime.rs` MUST serve production traffic through `AsyncWeb` (`kiln-http-shell` `tokio` + `hyper` with TLS 1.3 and bounded `BlockingPool` / `WatchHub`) rather than the 25ms-poll (`ACCEPT_INTERVAL`) synchronous `TcpListener` + `std::thread` loop.

#### Scenario: Concurrent HTTP/2 and SSE connections run without thread-per-connection overhead

r[kiln.transport.web_async_cutover.scenario]
- GIVEN `kiln-web-service` booted in production via `run_with_options`
- WHEN 256 concurrent SSE clients and multiplexed HTTP/2 API requests connect simultaneously
- THEN all connections terminate over TLS 1.3 through `AsyncWeb` with bounded Tokio reactor tasks and zero 25ms `ACCEPT_INTERVAL` polling delays

### Requirement: Async request/response bridge preserves bounded headers and raw JSON bytes

r[kiln.transport.shell_header_passthrough] `shell_request_to_internal` and `api_response_to_shell` in `crates/kiln-web-service/src/server/wire/asyncnet/convert.rs` (backed by `kiln-http-shell`) MUST preserve real bounded HTTP request headers (`origin`, `content-type`, `x-github-delivery`, `x-github-event`, `x-hub-signature-256`, `x-kiln-proxy-key`, `x-kiln-principal`, etc.) without synthesizing fake headers, and MUST forward pre-serialized JSON response bytes without decoding to `serde_json::Value` and re-encoding.

#### Scenario: Signed webhook headers and pre-serialized JSON payloads pass losslessly

r[kiln.transport.shell_header_passthrough.scenario]
- GIVEN an incoming `POST /api/webhooks/github/...` request carrying `x-github-delivery`, `x-github-event`, `x-hub-signature-256`, `origin`, and `content-type` headers, and a `GET /api/runs` JSON response buffer
- WHEN `AsyncWeb` dispatches both through `convert.rs`
- THEN `route_signed_trigger` receives the exact incoming headers untouched and `GET /api/runs` writes the serialized JSON bytes once without intermediate `serde_json::Value` parse/re-emit

### Requirement: Blocking pulse telemetry runs off Tokio reactor threads

r[kiln.transport.async_sse_offload] `pump_cockpit_sse_stream` in `crates/kiln-web-service/src/server/wire/asyncsse.rs` MUST execute `crate::pulse::collect_pulse_snapshot` on `BlockingPool` or `tokio::task::spawn_blocking` so `/proc`, `/sys/class/drm`, receipt directory scans, and bounded subprocess probes never stall Tokio reactor workers.

#### Scenario: Slow subprocess telemetry probe leaves async HTTP reactor unblocked

r[kiln.transport.async_sse_offload.scenario]
- GIVEN an active `GET /api/cockpit/events` SSE subscriber where `collect_pulse_snapshot` blocks in `spawn_blocking` for 400ms
- WHEN concurrent `/api/health` and `/api/runs` requests arrive on the Tokio reactor
- THEN all reactor requests complete immediately without waiting for the blocked pulse snapshot

### Requirement: Background engine and feed loops isolate errors with bounded backoff

r[kiln.transport.background_loop_isolation] `run_engine_poll_loop` and `run_feed_refresh_loop` in `crates/kiln-web-service/src/server/boot/loops.rs` MUST handle transient poll, provider, or feed errors using bounded exponential backoff and degraded-status telemetry rather than setting `poll_failed` + `context.stop` and shutting down the HTTP server.

#### Scenario: Transient feed or provider outage degrades gracefully instead of killing the server

r[kiln.transport.background_loop_isolation.scenario]
- GIVEN a running `kiln-web-service` whose upstream feed or provider endpoint returns transient errors for three consecutive cycles
- WHEN `run_engine_poll_loop` and `run_feed_refresh_loop` observe those failures
- THEN both loops record degraded telemetry, back off exponentially up to a bounded ceiling, keep the `AsyncWeb` HTTP server online, and recover automatically when the upstream responds
