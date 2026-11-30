## Architecture Overview

All five shared infrastructure primitives sit strictly in Kiln's imperative shell layer and map failures into existing `kiln-provider-api` (`PortFailure::Domain`, `PortFailure::TimedOut`, `PortFailure::Infrastructure`) or `kiln-fleet`/`kiln-implementer` typed error boundaries. Core state machines in `kiln-core` never import any of these crates.

## 1. Outbound HTTP (`bounded-http`)

- **Targets**: `crates/kiln-web-service/src/fleet.rs` (proxy upstream client), `crates/kiln-fleet/src/client.rs` (`ApiClient`), `crates/kiln-adapter-github`, `crates/kiln-adapter-gitea`, `crates/kiln-adapter-webhook`, routed through `crates/kiln-http-shell`.
- **Policy & Bounds**:
  - `HttpClientPolicy` requires explicit `connect_timeout`, `request_timeout`, `max_request_bytes`, `max_response_bytes`, `max_header_bytes`, and `redirect_policy = RedirectPolicy::None` by default.
  - Authority parsing rejects embedded userinfo (`user@host`), control characters, whitespace, and non-configured schemes before opening a socket.
  - Streaming response reader enforces `max_response_bytes` before JSON deserialization, returning `PortFailure::Infrastructure` (`http_response_too_large`) on overflow and `PortFailure::TimedOut` on deadline expiry.

## 2. Credential Brokering (`credential-broker`)

- **Targets**: `crates/kiln-forge-shell/src/lib.rs`, `crates/kiln-adapter-github`, `crates/kiln-adapter-gitea`, `crates/kiln-adapter-webhook`.
- **Lease Model**:
  - Replaces static `SecretSpec` CLI invocations with `CredentialBroker::acquire(LeaseRequest { coordinate, audience, scope, max_ttl_ms, reason })` returning a `CredentialLease { lease_id, material: Zeroizing<Vec<u8>>, expires_at_ms, pinned_digest }`.
  - Enforces BLAKE3 pinning of broker helper/config, validates non-empty bounded access reasons, rejects expired or over-TTL leases before any network socket is opened, and preserves `ResolvedSecret`-equivalent `Debug` redaction (`[REDACTED]`).
  - `kiln-forge-shell::webhook` constant-time HMAC-SHA256 verification and Git/forge identifier validators remain intact and consume lease bytes via `Zeroizing`.

## 3. Observability & Redaction (`bounded-observability`)

- **Targets**: `crates/kiln-fleet/src/log.rs` (JSONL stderr emitter), `crates/kiln-adapter-opentelemetry`, and shell adapters projecting `kiln-observe-core` views.
- **Cardinality & Scrubbing**:
  - `MetricRegistry` enforces `MAX_SERIES_PER_METRIC` and `MAX_LABEL_VALUE_BYTES`; unseen label combinations past the cap fold deterministically into `__overflow__` and increment a bounded drop/overflow counter rather than allocating unbounded `BTreeMap` keys.
  - `RedactingFormatter` scrubs bearer tokens, `SecretSpec` payloads, `ghp_`/`github_pat_` tokens, and `Authorization`/`X-Api-Key` headers deterministically prior to stderr JSONL or OTLP export.
  - Sink queues are fixed-capacity ring buffers; saturation drops newest/oldest according to configured `DropPolicy` and surfaces explicit drop counts without blocking critical reconciler threads.

## 4. Bounded Caches & Tree Walks (`bounded-cache`, `bounded-tree`)

- **Targets**: `crates/kiln-fleet/src/repositories.rs` (repository/manifest cache & tree discovery) and `crates/kiln-implementer` (candidate/workspace inspection).
- **Bounds**:
  - `BoundedCache<K, V>` enforces `max_entries` and `max_estimated_bytes` with deterministic LRU/clock eviction and zero `unsafe_code`.
  - `BoundedTreeWalk` enforces `max_depth`, `max_entries`, `max_path_bytes`, canonical containment within `root`, and explicit rejection of symlinks escaping `root` or cyclic directory links before reading file bytes.

## 5. Atomic File & Bundle Publication (`durable-file-publication`, `durable-bundle-publication`)

- **Targets**: `crates/kiln-fleet/src/controls.rs` (`controls.json` persistence), `crates/kiln-fleet/src/capture.rs` (exported tree + `candidate.tar` + `receipt.json` + `handoff.json`), `crates/kiln-implementer` (exported candidate/receipt artifacts).
- **Crash-Safe Protocol**:
  - `publish_file_atomic(target, bytes, mode)`: creates a `0600`/`0644` sibling temporary file in the same directory, writes all bytes, invokes `file.sync_all()`, atomically calls `fs::rename`, and calls `sync_all()` on the parent directory handle.
  - `publish_bundle_atomic(target_dir, entries)`: stages all files in a staging sibling directory, computes a deterministic BLAKE3 bundle manifest, `fsync`s every entry and staging directory, atomically renames the staging directory into `target_dir`, and `fsync`s the parent directory.
  - On any pre-rename error (write failure, size-bound exceeded, manifest mismatch), the staging artifact is unlinked and any prior `target` remains byte-for-byte intact.
