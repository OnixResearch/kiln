# Bounded Infrastructure Shells Specification Delta

## Purpose

Standardize Kiln's imperative shell I/O, credential leasing, observability emission, bounded in-memory caching, safe filesystem traversal, and crash-safe artifact publication on OnixResearch's product-neutral foundation crates while keeping `kiln-core` purely `no_std + alloc`.

## ADDED Requirements

### Requirement: Outbound HTTP clients enforce bounded budgets and disable redirects

r[kiln.eco.infra.http] All outbound HTTP requests in `kiln-web-service`, `kiln-fleet`, `kiln-http-shell`, `kiln-adapter-github`, `kiln-adapter-gitea`, and `kiln-adapter-webhook` MUST execute through `bounded-http` with explicit connect/response deadlines, bounded request/response byte limits, strict authority validation, and redirects disabled by default.

#### Scenario: Oversize response or unexpected redirect fails closed

r[kiln.eco.infra.http.oversize]
- GIVEN an outbound `bounded-http` client configured with `max_response_bytes = 4_194_304` and `redirect_policy = None`
- WHEN an upstream server returns HTTP `302 Found` or streams a body exceeding `4_194_304` bytes
- THEN the client aborts the transfer before buffering the full payload and returns a typed `InfrastructureFailure` without following the redirect

#### Scenario: Deadline expiry maps to typed timeout failure

r[kiln.eco.infra.http.timeout]
- GIVEN an outbound `bounded-http` client configured with `connect_timeout_ms = 5_000` and `request_timeout_ms = 60_000`
- WHEN the peer stalls past the deadline
- THEN the client closes the socket and returns `PortFailure::TimedOut` with diagnostic context free of secrets

### Requirement: Forge and transport shells consume short-lived leased credentials

r[kiln.eco.infra.credentials] `kiln-forge-shell` and forge adapters MUST acquire short-lived, scope-pinned credential leases via `credential-broker` rather than holding unbounded ambient tokens, preserving BLAKE3 executable pinning, zeroized memory buffers, and constant-time MAC checks.

#### Scenario: Expired or unpinned credential lease fails closed before transport

r[kiln.eco.infra.credentials.expired]
- GIVEN a `CredentialLease` whose `expires_at_ms <= now_ms` or whose broker binary digest does not match the pinned BLAKE3 identity
- WHEN an adapter attempts to sign or authorize an outbound forge request
- THEN `credential-broker` rejects the lease with a domain/security error before any network connection is opened

#### Scenario: Resolved lease material is zeroized and redacted in diagnostics

r[kiln.eco.infra.credentials.redacted]
- GIVEN a valid `CredentialLease` issued for scope `"github:pull_request:write"`
- WHEN the lease is formatted with `Debug`, logged, or dropped
- THEN diagnostic output renders `[REDACTED]` regardless of secret length and the underlying buffer is zeroized on drop

### Requirement: Observability shells cap metric cardinality and scrub secrets

r[kiln.eco.infra.observability] `kiln-fleet/src/log.rs` and `kiln-adapter-opentelemetry` MUST emit logs and metrics through `bounded-observability` with fixed metric series caps, bounded sink buffers, and deterministic secret scrubbing aligned with `kiln-observe-core` redaction rules.

#### Scenario: Excess label cardinality folds into a bounded overflow bucket

r[kiln.eco.infra.observability.cardinality]
- GIVEN a `bounded-observability` counter configured with `MAX_SERIES_PER_METRIC = 1_024`
- WHEN callers record metrics with 1,500 distinct repository or attempt label values
- THEN series beyond `1_024` fold into the deterministic `__overflow__` bucket and increment the overflow counter without growing metric map memory

#### Scenario: Bearer tokens and secret patterns are scrubbed before emission

r[kiln.eco.infra.observability.redaction]
- GIVEN a structured log event or span attribute containing `"Authorization: Bearer ghp_secret123"`
- WHEN `bounded-observability` formats the JSONL line or OTLP batch
- THEN the token value is replaced with `[REDACTED]` before reaching stderr or any network exporter

### Requirement: Repository caches and tree walks enforce hard size and containment bounds

r[kiln.eco.infra.cache_tree] `kiln-fleet/src/repositories.rs` and `kiln-implementer` MUST replace unbounded `BTreeMap` caches and ad-hoc directory traversals with `bounded-cache` and `bounded-tree` enforcing entry/byte caps and root containment.

#### Scenario: Bounded cache evicts deterministically at capacity

r[kiln.eco.infra.cache_tree.evict]
- GIVEN a `bounded-cache` instance configured with `max_entries = 256` and `max_bytes = 16_777_216`
- WHEN a 257th repository manifest is inserted
- THEN the cache deterministically evicts an existing entry so neither `len` nor tracked byte weight exceeds the configured bound

#### Scenario: Tree walk rejects escaping symlinks and traversal overflow

r[kiln.eco.infra.cache_tree.traversal]
- GIVEN a candidate workspace tree containing a symlink pointing outside the canonical root or more entries than `max_entries`
- WHEN `bounded-tree` traverses the workspace
- THEN traversal fails closed with an explicit boundary error without following the escaping symlink or allocating past the bound

### Requirement: Artifact and control writes use crash-safe atomic file and bundle publication

r[kiln.eco.infra.publication] `kiln-fleet/src/controls.rs`, `kiln-fleet/src/capture.rs`, and `kiln-implementer` MUST publish durable files and multi-file candidate/receipt bundles via `durable-file-publication` and `durable-bundle-publication` with sibling staging, file + directory `fsync`, and BLAKE3 manifest verification.

#### Scenario: Failed staging write leaves existing target file untouched

r[kiln.eco.infra.publication.atomic]
- GIVEN an existing durable `controls.json` file at the target path
- WHEN `durable-file-publication` encounters an I/O write error or size-limit violation while writing the sibling temporary file
- THEN the temporary file is removed, no `rename` occurs, and the prior `controls.json` remains byte-for-byte intact

#### Scenario: Bundle publication verifies BLAKE3 manifest prior to directory swap

r[kiln.eco.infra.publication.bundle]
- GIVEN a captured candidate bundle (`tree/`, `candidate.tar`, `receipt.json`, `handoff.json`) staged by `kiln-fleet/src/capture.rs`
- WHEN `durable-bundle-publication` finalizes the bundle
- THEN every staged file is `fsync`ed, its BLAKE3 digest is verified against the bundle manifest, the staging directory is atomically renamed, and the parent directory is `fsync`ed before success is reported
