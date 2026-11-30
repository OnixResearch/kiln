## Phase 1: Workspace Wiring & HTTP / Credential Shells

- [ ] [serial] Add `bounded-http`, `credential-broker`, `bounded-observability`, `bounded-cache`, `bounded-tree`, `durable-file-publication`, and `durable-bundle-publication` to root `Cargo.toml` workspace dependencies (preserving `unsafe_code = "forbid"` and workspace clippy lints). r[kiln.eco.infra.http] r[kiln.eco.infra.credentials]
- [ ] [parallel] Migrate `crates/kiln-http-shell`, `crates/kiln-fleet/src/client.rs`, `crates/kiln-web-service/src/fleet.rs`, `crates/kiln-adapter-github`, `crates/kiln-adapter-gitea`, and `crates/kiln-adapter-webhook` outbound HTTP calls onto `bounded-http` with strict size/timeout/no-redirect policies. r[kiln.eco.infra.http] r[kiln.eco.infra.http.oversize] r[kiln.eco.infra.http.timeout]
- [ ] [parallel] Replace `crates/kiln-forge-shell` `SecretSpec` invocation with `credential-broker` leased credentials across `kiln-adapter-github`, `kiln-adapter-gitea`, and `crates/kiln-forge-shell`, retaining constant-time HMAC and zeroized debug redaction. r[kiln.eco.infra.credentials] r[kiln.eco.infra.credentials.expired] r[kiln.eco.infra.credentials.redacted]

## Phase 2: Observability, Caches, Tree Walks & Durable Publication

- [ ] [parallel] Adopt `bounded-observability` in `crates/kiln-fleet/src/log.rs` and `crates/kiln-adapter-opentelemetry` (and align projection hooks with `crates/kiln-observe-core` bounds) to enforce metric cardinality caps and token redaction. r[kiln.eco.infra.observability] r[kiln.eco.infra.observability.cardinality] r[kiln.eco.infra.observability.redaction]
- [ ] [parallel] Replace unbounded `BTreeMap` caches and ad-hoc directory walks in `crates/kiln-fleet/src/repositories.rs` and `crates/kiln-implementer` with `bounded-cache` and `bounded-tree`. r[kiln.eco.infra.cache_tree] r[kiln.eco.infra.cache_tree.evict] r[kiln.eco.infra.cache_tree.traversal]
- [ ] [parallel] Replace ad-hoc temp-file + `fs::rename` writes in `crates/kiln-fleet/src/controls.rs`, `crates/kiln-fleet/src/capture.rs`, and `crates/kiln-implementer` with `durable-file-publication` and `durable-bundle-publication`. r[kiln.eco.infra.publication] r[kiln.eco.infra.publication.atomic] r[kiln.eco.infra.publication.bundle]

## Phase 3: Conformance & Workspace Verification

- [ ] [serial] Add positive and negative conformance tests for all five foundation layers (oversize bodies, redirects, expired leases, cardinality overflow, secret scrubbing, cache eviction, escaping symlinks, failed staging writes leaving prior targets intact). r[kiln.eco.infra.http.oversize] r[kiln.eco.infra.credentials.expired] r[kiln.eco.infra.observability.redaction] r[kiln.eco.infra.cache_tree.traversal] r[kiln.eco.infra.publication.atomic]
- [ ] [serial] Run `cargo test -p kiln-http-shell -p kiln-forge-shell -p kiln-observe-core -p kiln-adapter-opentelemetry -p kiln-adapter-github -p kiln-adapter-webhook -p kiln-implementer -p kiln-fleet -p kiln-web-service` and `cargo test -p kiln-adapter-gitea` (explicit excluded adapter verification) plus `cargo clippy --workspace --all-targets`. r[kiln.eco.infra.http] r[kiln.eco.infra.publication.bundle]
