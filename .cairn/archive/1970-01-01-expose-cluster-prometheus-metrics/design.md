## Context

`crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs` implements `Service::metrics`, `Service::collect_metrics_counts`, and `format_metrics_text`. `Service::cluster(&self)` returns `Option<&ClusterCoordinator>`, whose `.telemetry()` method returns `Result<ClusterTelemetry, RaftClusterError>`.

## Decisions

- **Small dedicated `ClusterMetrics` struct**: Extract the six numeric/boolean fields (`term`, `commit_index`, `has_quorum`, `tick_ms`, `leadership_transfers_sent`, `leadership_transfers_accepted`) into a small `ClusterMetrics` struct inside `gauges.rs` so formatting and unit tests stay concise and decoupled from unrelated `ClusterTelemetry` fields.
- **Standalone preservation**: Only emit `kiln_fleet_cluster_*` series when `counts.cluster` is `Some(...)`. If `self.cluster()` is `None` or `.telemetry()` returns `Err(_)`, store `None` without failing `/v1/metrics`.
- **Workspace safety compliance**: No `unsafe`, `.unwrap()`, `.expect()`, indexing, or `panic!`; keep edits strictly inside `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs` and verify with `cargo test --locked -p kiln-fleet --lib gateway::nodes::stats::` and `CARGO_INCREMENTAL=0 cargo clippy --locked -p kiln-fleet --all-targets -- -D warnings`.
