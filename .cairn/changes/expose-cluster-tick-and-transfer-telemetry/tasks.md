## Implementation Tasks

- [ ] [serial] Add `tick_ms: u64`, `leadership_transfers_sent: u64`, and `leadership_transfers_accepted: u64` to `ClusterTelemetry` in `crates/kiln-fleet/src/orchestrate/plane/cluster/mod.rs` and populate them from `RaftDriver` in `crates/kiln-fleet/src/orchestrate/plane/cluster/driver.rs` using saturating counters.
- [ ] [serial] Add unit test coverage in `crates/kiln-fleet/src/orchestrate/plane/cluster/tests.rs` verifying `tick_ms` matches configured tick duration and that `leadership_transfers_sent` / `leadership_transfers_accepted` increment cleanly across a preferred-leader transfer.
- [ ] [serial] Verify `cargo test --locked -p kiln-fleet --lib orchestrate::plane::cluster::` and `CARGO_INCREMENTAL=0 cargo clippy --locked -p kiln-fleet --all-targets -- -D warnings` pass with zero warnings, and commit the change cleanly in the attempt worktree.
