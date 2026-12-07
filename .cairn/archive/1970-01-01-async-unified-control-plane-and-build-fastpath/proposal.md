## Why

Kiln's control plane and build pipeline carry major transport serialization, polling overhead, and workspace compilation drag:
1. `kiln-web-service` still runs production HTTP in `crates/kiln-web-service/src/server/boot/runtime.rs` via a 25ms-poll (`ACCEPT_INTERVAL`) 1-thread-per-request synchronous TCP/TLS loop while `AsyncWeb` sits unused in `server/wire/asyncnet/mod.rs`. Blocking cutover are: `shell_request_to_internal` stripping real request headers (`origin`, `content-type`, GitHub webhook headers, proxy headers) and `api_response_to_shell` double-decoding/re-encoding JSON (`convert.rs` + `kiln-http-shell`), `pump_cockpit_sse_stream` calling blocking `pulse::collect_pulse_snapshot` directly on Tokio reactor threads (`asyncsse.rs`), and `run_engine_poll_loop`/`run_feed_refresh_loop` (`loops.rs`) setting `poll_failed` + `context.stop` to terminate the entire service on any single loop error.
2. `kiln-fleet` spawns a separate Tokio runtime and isolated `WatchHub` per listen address in `servers.rs` (`spawn_async_runtime`), publishes generic `{method, path, status}` payloads only from HTTP 2xx writes (`dispatch.rs`) while dropping dispatcher mutations (`cycle/mod.rs::notify_watch`), forces `kiln-web-service` to poll `/v1/version` + `/v1/snapshot` every 100ms–1000ms (`poll.rs`), and runs `Dispatcher::run` serially in one single-threaded `tick()` loop.
3. The repository retains ~239K LOC of unused `vendor/ucan/vendor/` (`verified-logic`), obsolete `vendor/detect-coding-agent`, and duplicate `vendor/cairn-kiln-core`; downstream crates still compile against the monolithic `onix-kiln-core` facade instead of the narrow `#![no_std]` split cores; `pulse/mod.rs` and `kiln-cli/src/ops_tools/` hardcode `/home/brittonr/...` paths; and `flake.nix` (2,939 lines) rebuilds dependencies redundantly per output without shared artifact caching.

## What Changes

- **Production `AsyncWeb` Cutover (`kiln-web-service` & `kiln-http-shell`)**:
  - Fix `kiln_http_shell::HttpRequest` / `HttpResponse` and `convert.rs` to preserve bounded request headers losslessly and pass raw JSON bytes through without double JSON decode/encode (applying the Cross-Repo Rising-Tide Mandate to `kiln-http-shell` and any upstream crate gaps).
  - Offload blocking `pulse::collect_pulse_snapshot` calls in `asyncsse.rs` onto `BlockingPool` / `tokio::task::spawn_blocking`.
  - Replace fail-stop termination in `loops.rs` with bounded exponential backoff, structured fault isolation, and health reporting.
  - Cut production `kiln-web-service` (`runtime.rs`) onto `AsyncWeb` (`tokio` + `hyper` + TLS 1.3).
- **Unified `kiln-fleet` Runtime, Typed `/v1/watch` Delta Streaming & Concurrent Dispatcher**:
  - Share ONE multi-threaded Tokio runtime and ONE `WatchHub` across all listen addresses in `kiln-fleet/src/service/cmd/host/servers.rs` and `service/net/asyncrt.rs`.
  - Publish typed `fleet_watch_log` delta payloads (`rv`, `kind`, `resource`, `key`, `observed_ms`, `payload`) from both HTTP mutations and `Dispatcher` mutations (`dispatch.rs`, `cycle/mod.rs`).
  - Replace `kiln-web-service` snapshot polling (`server/bus/poll.rs`) with persistent `/v1/watch?format=sse&stream=live` delta streaming and cursor-based `ResyncRequired` recovery.
  - Split serial `Dispatcher::run` (`cycle/mod.rs`) into concurrent bounded tasks (expiry/sweep, swarm claim mirror, cairn auto-import, autonomous reconcile, and Herdr/Aspen dispatch) coordinated via Aspen/Molten (`molten-coordination-core` / `molten-raft-core`) and orchestrated through typed Lattice workflows (`workflows/*.ncl`).
- **Vendor Amputation, Split-Core Migration, Portable Paths & Modular `flake.nix`**:
  - Remove dead `vendor/ucan/vendor/`, obsolete `vendor/detect-coding-agent`, and duplicate `vendor/cairn-kiln-core`.
  - Migrate downstream workspace crates off `onix-kiln-core` onto narrow split cores (`kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, `kiln-review-core`, `kiln-types`).
  - Replace hardcoded `/home/brittonr/...` defaults in `crates/kiln-web-service/src/pulse/mod.rs` and `crates/kiln-cli/src/ops_tools/` with portable XDG/environment/workspace discovery.
  - Modularize `flake.nix` into focused Nix modules with shared `cargoArtifacts` caching for fast incremental builds and CI realization.

## Impact

Crates: `crates/kiln-http-shell`, `crates/kiln-web-service`, `crates/kiln-fleet`, `crates/kiln-cli`, `crates/kiln-core`, `crates/kiln-conformance`, all downstream crates migrating off `onix-kiln-core`, `vendor/`, `flake.nix`, and `workflows/*.ncl`. Coordinates upstream fixes in `OnixResearch/molten`, `OnixResearch/lattice`, `OnixResearch/cairn`, and `OnixResearch/ucan` under the Rising-Tide Mandate. Zero Python or POSIX shells.
