## Why

`ClusterTelemetry` (published under `control_plane.cluster` in `GET /v1/health`) exposes `preferred_leader`, `term`, `role`, and `commit_index`, but omits the active Raft `tick_ms` interval and counters for Raft §3.10 `TransferLeadership` handoffs (`leadership_transfers_sent` and `leadership_transfers_accepted`). Operators and automated readiness checks currently have to scrape systemd unit flags and journald logs to confirm a voter's live tick interval and whether preferred-leader transfers occurred.

## What Changes

- Add `tick_ms: u64`, `leadership_transfers_sent: u64`, and `leadership_transfers_accepted: u64` to `ClusterTelemetry` in `crates/kiln-fleet/src/orchestrate/plane/cluster/mod.rs`.
- Track `leadership_transfers_sent` and `leadership_transfers_accepted` using saturating arithmetic in `crates/kiln-fleet/src/orchestrate/plane/cluster/driver.rs` whenever `WirePayload::TransferLeadership` is sent or accepted, and populate `tick_ms` from `ClusterSettings::tick.as_millis()`.
- Add unit tests in `crates/kiln-fleet/src/orchestrate/plane/cluster/tests.rs` verifying `tick_ms`, `leadership_transfers_sent`, and `leadership_transfers_accepted` are surfaced accurately in `ClusterTelemetry` before and after a preferred-leader handoff.

## Impact

- Additive, backward-compatible JSON fields on `GET /v1/health` (`control_plane.cluster`).
- Scoped strictly to `crates/kiln-fleet/src/orchestrate/plane/cluster`.
