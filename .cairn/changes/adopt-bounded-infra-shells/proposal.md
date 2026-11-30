## Why

Kiln's shell crates currently re-implement outbound HTTP transport, secret resolution, structured logging/redaction, in-memory caches, filesystem tree walks, and atomic file writes independently across `kiln-web-service`, `kiln-fleet`, `kiln-implementer`, `kiln-forge-shell`, `kiln-observe-core`, and the forge/telemetry adapters (`kiln-adapter-github`, `kiln-adapter-gitea`, `kiln-adapter-webhook`, `kiln-adapter-opentelemetry`). Each bespoke shell duplicates subtle security and reliability edge cases: unchecked response sizes, inconsistent redirect/timeout behavior, long-lived static token grabs instead of leased credentials, unbounded `BTreeMap` caches, ad-hoc `fs::rename` without parent-directory `fsync`, and unbounded telemetry label cardinality.

## What Changes

- Replace bespoke outbound HTTP clients in `kiln-web-service/src/fleet.rs` (`reqwest::blocking::Client`), `kiln-fleet/src/client.rs` (raw `TcpStream` HTTP/1.1 parser), `kiln-adapter-github`, `kiln-adapter-gitea` (`ureq`), and `kiln-adapter-webhook` with the shared `bounded-http` crate (hosted behind `kiln-http-shell` / adapter shells).
- Replace `kiln-forge-shell`'s direct `SecretSpec` subprocess wrapper (`resolve_secret`) with `credential-broker` short-lived, scope-pinned leased credentials while preserving zeroized buffers, BLAKE3 executable pinning, and constant-time MAC verification.
- Replace duplicated structured logging, secret scrubbing, and OTLP metric/trace projection in `kiln-fleet/src/log.rs`, `kiln-observe-core`, and `kiln-adapter-opentelemetry` with `bounded-observability` (cardinality-capped metrics, deterministic redaction, bounded sink queues).
- Replace unbounded `BTreeMap`/`BTreeSet` caches and ad-hoc directory walks in `kiln-fleet/src/repositories.rs` and `kiln-implementer` with `bounded-cache` and `bounded-tree` (bounded entry/byte capacities, symlink-escape rejection, depth/entry caps).
- Replace ad-hoc temp-file write + `fs::rename` sequences in `kiln-implementer`, `kiln-fleet/src/controls.rs`, and `kiln-fleet/src/capture.rs` with `durable-file-publication` and `durable-bundle-publication` (write-temp, `fsync` file, atomic rename, `fsync` parent dir, BLAKE3 bundle manifest verification).

## Impact

- **Crates**: `Cargo.toml` workspace dependencies, `crates/kiln-http-shell`, `crates/kiln-forge-shell`, `crates/kiln-observe-core`, `crates/kiln-adapter-opentelemetry`, `crates/kiln-adapter-github`, `crates/kiln-adapter-gitea`, `crates/kiln-adapter-webhook`, `crates/kiln-fleet`, `crates/kiln-implementer`, `crates/kiln-web-service`.
- **Core/Shell boundary**: All new dependencies sit strictly in imperative shells (`kiln-core` remains `no_std + alloc` with zero I/O or OS dependencies); `kiln-observe-core` keeps pure projection logic decoupled from `bounded-observability` sink emission.
- **Vanilla-JS freeze**: Zero edits to frozen `crates/kiln-web-service/src/*.js`.
- **Testing**: Positive and negative conformance tests covering oversize HTTP bodies, disallowed redirects, expired/unpinned credential leases, metric cardinality overflow, log token redaction, cache eviction, symlink-escaping tree walks, and crash-safe atomic file/bundle publication.
