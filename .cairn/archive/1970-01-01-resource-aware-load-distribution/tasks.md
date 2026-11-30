# Tasks: Resource-Aware Auto Load Distribution & Queued Rebalancing

- [x] [serial] Implement pure `HostPressure`, `PressurePolicy`, `parse_linux_proc_pressure`, `place_with_policy`, and `evaluate_queued_rebalance` in `crates/kiln-adapter-herdr/src/placement.rs` and re-export in `lib.rs`. r[kiln.fleet.pressure.model] r[kiln.fleet.pressure.placement] r[kiln.fleet.pressure.rebalance]
- [x] [parallel] Add positive and negative unit tests in `crates/kiln-adapter-herdr` covering `/proc` + GPU parsing, pressure tie-breaking, hard ceiling rejection, stale/malformed telemetry, and queued rebalance hysteresis. r[kiln.fleet.pressure.placement.ceiling] r[kiln.fleet.pressure.rebalance.hysteresis]
- [x] [serial] Add thin bounded host probe shell `crates/kiln-fleet/src/telemetry.rs` and wire live `HostPressure` into `MachineObservation`, `GET /v1/machines`, and `Dispatcher::tick`. r[kiln.fleet.pressure.probe_shell]
- [x] [serial] Wire pressure-aware `choose_machine` and automatic queued-reservation rebalancing into `crates/kiln-fleet/src/dispatch.rs`. r[kiln.fleet.pressure.dispatch_rehome]
- [x] [parallel] Add positive and negative integration tests in `crates/kiln-fleet` verifying `GET /v1/machines` pressure projection and automatic queued rebalancing off draining/overloaded machines. r[kiln.fleet.pressure.probe_shell] r[kiln.fleet.pressure.dispatch_rehome]
- [x] [serial] Verify `cargo test -p kiln-adapter-herdr -p kiln-fleet`, `cargo clippy --no-deps --lib -- -D warnings`, and `cargo fmt --check`. r[kiln.fleet.pressure.model] r[kiln.fleet.pressure.dispatch_rehome]
