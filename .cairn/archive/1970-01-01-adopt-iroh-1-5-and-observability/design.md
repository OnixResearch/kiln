## Architecture & Crate Placement

All Phase 1 crates remain strictly in imperative shells (`kiln-adapter-iroh`, `kiln-adapter-iroh-observe`, `kiln-hosted`, `kiln-fleet`, `kiln-cli`). Pure admission/profile policies and `onix-kiln-core` (`#![no_std]` + `alloc`) retain zero `iroh`, `noq`, `n0-watcher`, or `tokio` imports.

### Dependency Alignment (`iroh 1.5.0`)

- `Cargo.lock` already pins `iroh-base 1.5.0`, `iroh-dns 1.5.0`, `iroh-relay 1.5.0`, `noq 1.5.0`, `iroh-metrics 1.0.3`, and `n0-watcher 1.0.1`. Bumping `iroh` from `=1.1.0` to `=1.5.0` eliminates the `1.1.0` vs `1.5.0` split across the `iroh` cohort.
- Enable `iroh` features `["portmapper", "tls-ring", "metrics", "qlog"]` with `default-features = false` (keeping `tls-aws-lc-rs` and `fast-apple-datapath` off unless explicitly needed, and keeping `n0-qlog`'s `zstd` feature off to avoid `zstd-sys`).
- Record `n0-qlog 0.2.0` (`BSD-2-Clause`) in `LICENSES.md` prior to enabling `iroh/qlog`.

## Transport Pooling, Pre-Accept Admission & Multi-ALPN Router

- **Multi-ALPN `iroh::protocol::Router`**: Replace single-ALPN `Endpoint::accept()` loops in `kiln-adapter-iroh/src/transport.rs`, `kiln-adapter-iroh-observe/src/shell.rs`, and `kiln-hosted/src/transport.rs` with `iroh::protocol::Router::builder(endpoint)` registering distinct ALPN handlers (workflow, observation, future IRPC/blob pilots) with bounded graceful shutdown.
- **Pre-Accept `AccessLimit<P>` (`iroh-util 0.7.0`)**: Wrap each `ProtocolHandler` in `iroh_util::AccessLimit` (or equivalent pre-accept gate wired to `Profile::admit_peer`) so non-enrolled `EndpointId`s are rejected before `accept()` allocates stream state or enters handler logic. Keep `Profile` frame/deadline enforcement around accepted connections.
- **Bounded `ConnectionPool` (`iroh-util 0.7.0`)**: Replace per-request `endpoint.connect(...)` churn in `IrohClient` and `kiln-hosted` with `iroh_util::ConnectionPool` bounded by `MAX_POOLED_CONNECTIONS` and `POOL_IDLE_TIMEOUT_MS` so stale or failed connections are evicted deterministically.

## Observability (`iroh-metrics`, `n0-qlog`, `n0-watcher`)

- **`iroh-metrics` -> `BoundedMetricRegistry`**: Periodically or on-scrape project `iroh`'s internal transport, relay, and hole-punching counters from `iroh_metrics` into `kiln_fleet::log::BoundedMetricRegistry` via `record_counter` / `record_gauge`. Bounded series caps (`MAX_SERIES_PER_METRIC = 1_024`, `MAX_LABELS_PER_METRIC = 16`, `__overflow__` folding) prevent remote peer IDs or relay labels from causing unbounded metric cardinality.
- **`n0-qlog` Structured QUIC Telemetry**: When `qlog` trace capture is configured on `kiln-adapter-iroh-observe` or `kiln-adapter-iroh`, attach `noq`/iroh's qlog writer (`n0-qlog`) to emit bounded JSON-seq/qlog traces capped by `MAX_QLOG_TRACE_BYTES` and `MAX_QLOG_FILES`, failing closed or rotating cleanly when full without leaking endpoint secret keys.
- **`n0-watcher` Readiness Fanout**: Use `n0_watcher::Watchable<T>` in `kiln-fleet` and `kiln-adapter-iroh` for connection/relay/readiness state snapshots so slow UI or health readers always observe the latest state without `tokio::sync::mpsc` channel-full backpressure.

## Tickets & Opt-In LAN Discovery (`iroh-tickets`, `iroh-mdns-address-lookup`)

- **`iroh-tickets 1.0.0`**: Adopt `EndpointTicket` (and custom `Ticket` implementations where Kiln carries profile metadata) for worker enrollment and hosted onboarding in `kiln-cli`, `kiln-fleet`, `kiln-hosted`, and `kiln-adapter-iroh`. Because tickets carry unencrypted locators (node IDs, relay URLs, direct socket addresses), `Debug` wrappers and `kiln_fleet::log::scrub_secret_text` / swarm posting guards MUST redact raw ticket tokens when sensitive or diagnostic-only.
- **Opt-In LAN mDNS (`iroh-mdns-address-lookup 0.6.1`)**: Keep `presets::Minimal` as the fail-closed default. Only attach `MdnsAddressLookup` to `Endpoint::builder` when the explicit `Profile` enables LAN mDNS discovery (`allow_lan_mdns: true`), and enforce `Profile::admit_peer` on every discovered endpoint before dialing or accepting.
