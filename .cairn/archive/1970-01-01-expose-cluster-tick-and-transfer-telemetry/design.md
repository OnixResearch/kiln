## Context

`ClusterTelemetry` in `crates/kiln-fleet/src/orchestrate/plane/cluster/mod.rs` is serialized into `GET /v1/health`. `RaftDriver` in `crates/kiln-fleet/src/orchestrate/plane/cluster/driver.rs` already maintains saturating frame counters (`frames_received`, `frames_rejected`, `frames_dropped`, `frames_unauthenticated`) and already handles sending and accepting `WirePayload::TransferLeadership`.

## Decisions

- **Saturating counters**: Increment `leadership_transfers_sent` on the non-preferred leader immediately when emitting `WirePayload::TransferLeadership`, and increment `leadership_transfers_accepted` on the preferred voter immediately when preconditions pass and `ElectionTimeout` is triggered. Never use unchecked `+ 1`.
- **Exact tick reporting**: Report `tick_ms: u64` from `u64::try_from(settings.tick.as_millis()).unwrap_or(u64::MAX)` (consistent with workspace safety denies: no `as` casts, no `.unwrap()`).
- **Minimal blast radius**: Keep all edits strictly inside `crates/kiln-fleet/src/orchestrate/plane/cluster/` (`mod.rs`, `driver.rs`, `tests.rs`) and pass `cargo test --locked -p kiln-fleet --lib orchestrate::plane::cluster::` and `CARGO_INCREMENTAL=0 cargo clippy --locked -p kiln-fleet --all-targets -- -D warnings`.
