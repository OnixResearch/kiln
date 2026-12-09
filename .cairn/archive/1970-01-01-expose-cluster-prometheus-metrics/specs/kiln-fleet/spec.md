# kiln-fleet Specification

## Purpose

Expose Raft cluster telemetry (`term`, `commit_index`, `has_quorum`, `tick_ms`, `leadership_transfers_sent`, `leadership_transfers_accepted`) on `GET /v1/metrics` in Prometheus text format when clustering is active.

## Requirements

### Requirement: Deterministic core behavior
r[cairn.developer_experience.expose_cluster_prometheus_metrics.core] The system MUST format cluster Prometheus metrics deterministically from `ClusterMetrics` without mutating coordinator state or failing standalone metrics requests.

#### Scenario: Evaluate core behavior
r[cairn.developer_experience.expose_cluster_prometheus_metrics.core.evaluate]
- GIVEN `MetricsCounts` with `cluster: Some(ClusterMetrics { .. })`
- WHEN `format_metrics_text` renders Prometheus exposition
- THEN all six `kiln_fleet_cluster_*` series are emitted with matching `# HELP`, `# TYPE`, and numeric values
- AND `MetricsCounts` with `cluster: None` omits all `kiln_fleet_cluster_*` series

### Requirement: Operator CLI surface
r[cairn.developer_experience.expose_cluster_prometheus_metrics.cli] The system MUST expose the cluster metrics through `GET /v1/metrics`.

#### Scenario: Use operator surface
r[cairn.developer_experience.expose_cluster_prometheus_metrics.cli.use]
- GIVEN a clustered `kiln-fleet` coordinator serving `GET /v1/metrics`
- WHEN an operator or Prometheus scraper fetches `/v1/metrics`
- THEN the response includes the active Raft term, commit index, quorum gauge, tick interval, and leadership transfer counters

### Requirement: Verification coverage
r[cairn.developer_experience.expose_cluster_prometheus_metrics.verification] The system MUST verify both clustered and standalone Prometheus rendering with unit tests and clean clippy checks.

#### Scenario: Run verification
r[cairn.developer_experience.expose_cluster_prometheus_metrics.verification.run]
- GIVEN unit tests in `crates/kiln-fleet/src/service/endpoints/nodes/stats/gauges.rs`
- WHEN focused tests and workspace clippy run on `kiln-fleet`
- THEN both standalone and clustered assertions pass with zero warnings
