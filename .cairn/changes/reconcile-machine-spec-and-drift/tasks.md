## Phase 1: Pure Core Model

- [ ] [serial] Add `MachineSpec`, `MachineObservedStatus`, `MachineCondition`, and `classify_machine_drift` to `crates/kiln-core/src/fleet/` (`no_std + alloc`). r[kiln.fleet.machine_drift.classify]
- [ ] [serial] Add positive and negative core tests covering `InSync`, `Drifted`, `Degraded`, stale `Unknown`, and generation CAS validation. r[kiln.fleet.machine_drift.drifted] r[kiln.fleet.machine_drift.degraded]

## Phase 2: Fleet Shell & Endpoints

- [ ] [serial] Persist `machine_specs` and `machine_status` in `kiln-fleet` SQLite and expose `POST /v1/machines/{host}/{spec,status}` with `expected_generation` HTTP 409 conflict handling. r[kiln.fleet.machine_drift.cas] r[kiln.fleet.machine_drift.cas.conflict]
- [ ] [parallel] Extend `kiln-fleet` telemetry probe and `onix-deploy` post-switch reporting to emit live `system_path` and `observed_rev`. r[kiln.fleet.machine_drift.classify]

## Phase 3: Cockpit Projection & Verification

- [ ] [parallel] Surface machine drift badges and condition summaries in `kiln-web-service` `/cockpit` (zero JS edits), `kiln cockpit` TUI, and `kiln-cockpit-gui`. r[kiln.fleet.machine_drift.classify]
- [ ] [serial] Run `cargo test -p onix-kiln-core --lib fleet::`, `cargo test -p kiln-fleet`, and WASM check for `kiln-ui-core`. r[kiln.fleet.machine_drift.cas]
