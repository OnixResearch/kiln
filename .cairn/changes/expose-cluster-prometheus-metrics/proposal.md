## Why

`GET /v1/health` exposes Raft consensus telemetry (`term`, `commit_index`, `has_quorum`, `tick_ms`, `leadership_transfers_sent`, and `leadership_transfers_accepted`), but `GET /v1/metrics` (Prometheus text exposition in `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs`) only exports fleet-store gauges. Prometheus scrapers and Grafana alerts therefore cannot track Raft term churn, quorum loss, commit lag, or §3.10 leadership transfer counters from `/v1/metrics`.

## What Changes

- Add an optional `cluster: Option<ClusterMetrics>` field to `MetricsCounts` in `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs`, populated when `self.cluster()` is enabled via `node.telemetry().ok()`.
- When `counts.cluster` is `Some(...)`, emit six Prometheus metrics in `format_metrics_text`:
  - `kiln_fleet_cluster_term` (gauge)
  - `kiln_fleet_cluster_commit_index` (gauge)
  - `kiln_fleet_cluster_has_quorum` (gauge, `1` when true else `0`)
  - `kiln_fleet_cluster_tick_ms` (gauge)
  - `kiln_fleet_cluster_leadership_transfers_sent_total` (counter)
  - `kiln_fleet_cluster_leadership_transfers_accepted_total` (counter)
- When `counts.cluster` is `None` (standalone mode), omit the `kiln_fleet_cluster_*` series so standalone `/v1/metrics` output stays backward-compatible.
- Add unit tests in `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs` covering both standalone (`cluster: None`) and clustered (`cluster: Some(...)`) formatting.

## Impact

- Additive, backward-compatible Prometheus exposition on `GET /v1/metrics` when Raft clustering is enabled.
- Strictly scoped to `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs`.
