## Why

Kiln currently pins `iroh = "=1.1.0"` across `kiln-adapter-iroh`, `kiln-adapter-iroh-observe`, and `kiln-hosted`, even though `Cargo.lock` already resolves `iroh-base`, `iroh-dns`, `iroh-relay`, `noq`, `noq-proto` at `1.5.0`, `iroh-metrics` at `1.0.3`, and `n0-watcher` at `1.0.1`. Meanwhile, our Iroh shell layers still pay per-request dial/close overhead, reject unauthorized peers only after `accept()` via `DENIED_CLOSE_CODE`, duplicate single-ALPN accept loops, pass raw JSON `EndpointAddr` payloads instead of compact tickets, hardcode `presets::Minimal` even for opt-in LAN deployments, and leave `noq/qlog` (`n0-qlog`) and `iroh-metrics` transport counters unexported.

## What Changes

- Bump `iroh` from `=1.1.0` to `1.5.0` (with `portmapper`, `tls-ring`, `metrics`, and `qlog`) across `crates/kiln-adapter-iroh`, `crates/kiln-adapter-iroh-observe`, and `crates/kiln-hosted` (or centralized via `[workspace.dependencies]`).
- Enable `iroh/qlog` (backed by `noq/qlog` -> `n0-qlog 0.2.0`, `BSD-2-Clause`, keeping `zstd` off) to emit bounded structured QUIC, hole-punch, and relay-fallback traces in `kiln-adapter-iroh-observe` and `kiln-adapter-iroh`.
- Export `iroh-metrics 1.0.3` transport/hole-punch/relay counters into `kiln-fleet/src/log.rs`'s `BoundedMetricRegistry` (enforcing `MAX_SERIES_PER_METRIC`, `MAX_LABELS_PER_METRIC`, and `__overflow__` folding).
- Adopt `iroh-util 0.7.0` for actor-managed `ConnectionPool` reuse and pre-accept `AccessLimit<P>` (`ProtocolHandler` `EndpointId` allowlisting before `accept()`), plus `iroh::protocol::Router` for multi-ALPN protocol dispatch.
- Adopt `iroh-tickets 1.0.0` (`EndpointTicket` and custom `Ticket` encoding) for compact worker/hosted onboarding with mandatory redaction in logs and swarm posts.
- Add strictly opt-in LAN mDNS address lookup via `iroh-mdns-address-lookup 0.6.1` gated by explicit `Profile::admit()` opt-in, and adopt `n0-watcher 1.0.1` (`Watchable<T>`) for readiness/connection-state fanout in shell crates.

## Impact

- **Crates**: `Cargo.toml` (`[workspace.dependencies]`), `LICENSES.md` (`n0-qlog` `BSD-2-Clause` entry), `crates/kiln-adapter-iroh`, `crates/kiln-adapter-iroh-observe`, `crates/kiln-hosted`, `crates/kiln-fleet`, and `crates/kiln-cli`.
- **Core/Shell boundary**: Zero `iroh`, `noq`, `n0-qlog`, `n0-watcher`, or async types enter `onix-kiln-core` (`#![no_std]` + `alloc` preserved).
- **Compatibility**: Aligns `iroh` with `iroh-base 1.5.0` / `noq 1.5.0` already in `Cargo.lock`; `tokio 1.53.3`, `rustls 0.23.46`, and `ed25519-dalek 3.0.0` (already pulled by `iroh`) satisfy all Phase 1 constraints without version bumps.
- **Testing**: Positive and negative conformance tests for `AccessLimit` pre-accept peer denial, `ConnectionPool` bounded reuse/eviction, `iroh/qlog` bounded trace capture, `iroh-metrics` -> `BoundedMetricRegistry` overflow safety, `EndpointTicket` redaction, opt-in-only mDNS admission, and multi-ALPN `Router` dispatch.
