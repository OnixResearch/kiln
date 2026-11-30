## Phase 1: `iroh 1.5.0` Bump & Licensing

- [x] [serial] Update `LICENSES.md` with `n0-qlog 0.2.0` (`BSD-2-Clause`) and align `iroh = "=1.5.0"` (`default-features = false`, `features = ["portmapper", "tls-ring", "metrics", "qlog"]`) across `Cargo.toml`, `crates/kiln-adapter-iroh`, `crates/kiln-adapter-iroh-observe`, and `crates/kiln-hosted`. r[kiln.n0.iroh15.bump] r[kiln.n0.iroh15.core_isolation]
- [x] [parallel] Add `iroh-util = "=0.7.0"`, `iroh-tickets = "1.0.0"`, `iroh-mdns-address-lookup = "=0.6.1"`, `iroh-metrics = "1.0.3"`, and `n0-watcher = "1.0.1"` to `[workspace.dependencies]` and participating shell crates without adding any dependency to `onix-kiln-core`. r[kiln.n0.iroh15.core_isolation]

## Phase 2: Pooling, Pre-Accept Admission & Multi-ALPN Router

- [x] [serial] Migrate `crates/kiln-adapter-iroh/src/transport.rs`, `crates/kiln-adapter-iroh-observe/src/shell.rs`, and `crates/kiln-hosted/src/transport.rs` to `iroh::protocol::Router` wrapped with `iroh_util::AccessLimit` enforcing `Profile::admit_peer` before `accept()`. r[kiln.n0.iroh15.router_access] r[kiln.n0.iroh15.router_access.denied]
- [x] [parallel] Adopt `iroh_util::ConnectionPool` in `IrohClient` and `kiln-hosted` with named connection/idle bounds (`MAX_POOLED_CONNECTIONS`, `POOL_IDLE_TIMEOUT_MS`) and connection reuse tests. r[kiln.n0.iroh15.connection_pool] r[kiln.n0.iroh15.connection_pool.reuse]

## Phase 3: Observability, Tickets, mDNS & Readiness Fanout

- [x] [parallel] Wire `iroh-metrics` counters into `kiln_fleet::log::BoundedMetricRegistry` preserving `MAX_SERIES_PER_METRIC` / `__overflow__` folding, and wire `n0-watcher::Watchable<T>` for readiness state fanout. r[kiln.n0.iroh15.observability] r[kiln.n0.iroh15.observability.overflow]
- [x] [parallel] Enable `iroh/qlog` (`n0-qlog`) bounded trace recording (`MAX_QLOG_TRACE_BYTES`) in `kiln-adapter-iroh-observe` and `kiln-adapter-iroh`, keeping `zstd` off. r[kiln.n0.iroh15.qlog]
- [x] [parallel] Adopt `iroh-tickets` (`EndpointTicket`) with log/diagnostic redaction and opt-in `iroh-mdns-address-lookup` gated by explicit `Profile` admission (fail-closed off by default). r[kiln.n0.iroh15.tickets_mdns] r[kiln.n0.iroh15.tickets_mdns.opt_in_only]

## Phase 4: Verification

- [x] [serial] Run `cargo check -p onix-kiln-core --no-default-features` and positive/negative integration tests across `kiln-adapter-iroh`, `kiln-adapter-iroh-observe`, `kiln-hosted`, and `kiln-fleet`. r[kiln.n0.iroh15.core_isolation]
