# Iroh 1.5.0 & Observability Specification Delta

## Purpose

Upgrade Kiln's Iroh transport shells from `iroh = "=1.1.0"` to `1.5.0` and adopt `iroh-util`, `iroh-tickets`, opt-in `iroh-mdns-address-lookup`, `iroh-metrics`, `n0-watcher`, `iroh/qlog` (`n0-qlog`), and `iroh::protocol::Router` while preserving `onix-kiln-core`'s pure `no_std + alloc` boundary.

## ADDED Requirements

### Requirement: Workspace Iroh cohort aligns on iroh 1.5.0 within shell crates

r[kiln.n0.iroh15.bump] `kiln-adapter-iroh`, `kiln-adapter-iroh-observe`, and `kiln-hosted` MUST depend on `iroh = "=1.5.0"` with `default-features = false` and explicit `portmapper`, `tls-ring`, `metrics`, and `qlog` features, and `LICENSES.md` MUST record `n0-qlog` (`BSD-2-Clause`).

### Requirement: Core crate remains strictly isolated from Iroh and n0 shell dependencies

r[kiln.n0.iroh15.core_isolation] `onix-kiln-core` MUST remain `#![no_std]` with `alloc` only and MUST NOT depend directly or transitively on `iroh`, `iroh-util`, `iroh-tickets`, `iroh-mdns-address-lookup`, `iroh-metrics`, `n0-watcher`, or `n0-qlog`.

### Requirement: Multi-ALPN Router enforces pre-accept peer admission and bounded pooling

r[kiln.n0.iroh15.router_access] Iroh server endpoints MUST dispatch protocols via `iroh::protocol::Router` wrapped with `iroh_util::AccessLimit` (or an equivalent pre-accept `ProtocolHandler` gate) enforcing `Profile::admit_peer` before accepting QUIC streams.

#### Scenario: Unauthorized peer is rejected prior to stream acceptance

r[kiln.n0.iroh15.router_access.denied]
- GIVEN an `iroh::protocol::Router` configured with `AccessLimit` admitting only enrolled `EndpointId`s from `Profile`
- WHEN a non-enrolled remote peer dials any registered ALPN
- THEN the connection is rejected before `accept()` delivers streams to the application handler and `Error::PeerDenied` (or protocol refusal) is recorded

r[kiln.n0.iroh15.connection_pool] Outbound `IrohClient` and `kiln-hosted` transport callers MUST reuse connections through `iroh_util::ConnectionPool` bounded by named `MAX_POOLED_CONNECTIONS` and `POOL_IDLE_TIMEOUT_MS` limits.

#### Scenario: Repeated exchanges reuse pooled connection and evict closed entries

r[kiln.n0.iroh15.connection_pool.reuse]
- GIVEN an `IrohClient` backed by `iroh_util::ConnectionPool`
- WHEN multiple sequential `exchange` calls target the same admitted remote `EndpointId` within `POOL_IDLE_TIMEOUT_MS`
- THEN requests reuse the active QUIC connection without dialing a new endpoint handshake per call, and closed connections are evicted on next acquire

### Requirement: Iroh metrics, qlog traces, and readiness fanout integrate with bounded observability

r[kiln.n0.iroh15.observability] `kiln-fleet` and Iroh shell adapters MUST project `iroh-metrics` transport/hole-punch/relay counters into `kiln_fleet::log::BoundedMetricRegistry` and fan out readiness state via `n0_watcher::Watchable<T>` without dropping reactor frames on slow readers.

#### Scenario: High-cardinality peer labels fold into BoundedMetricRegistry overflow bucket

r[kiln.n0.iroh15.observability.overflow]
- GIVEN a `BoundedMetricRegistry` configured with `MAX_SERIES_PER_METRIC`
- WHEN Iroh transport metrics are recorded across more distinct peer or relay label sets than `MAX_SERIES_PER_METRIC`
- THEN excess series fold deterministically into `OVERFLOW_LABEL_VALUE` (`"__overflow__"`) without unbounded memory growth

r[kiln.n0.iroh15.qlog] `kiln-adapter-iroh-observe` and `kiln-adapter-iroh` MUST support `iroh/qlog` (`n0-qlog`, without `zstd`) trace emission bounded by `MAX_QLOG_TRACE_BYTES` when trace capture is explicitly enabled.

### Requirement: Tickets redact sensitive locators and mDNS remains strictly opt-in

r[kiln.n0.iroh15.tickets_mdns] Onboarding and control-plane endpoints MUST exchange compact `iroh-tickets` (`EndpointTicket`) locators redacted from logs/swarm posts, and LAN mDNS discovery (`iroh-mdns-address-lookup`) MUST remain disabled by default unless explicitly opted in by the admitted `Profile`.

#### Scenario: Default minimal profile refuses LAN mDNS discovery broadcasts

r[kiln.n0.iroh15.tickets_mdns.opt_in_only]
- GIVEN a `Profile` constructed with default discovery settings (`allow_lan_mdns = false`)
- WHEN `bind_endpoint` constructs the `iroh::Endpoint`
- THEN `iroh-mdns-address-lookup` is not attached to the endpoint and no LAN mDNS advertisements are emitted
