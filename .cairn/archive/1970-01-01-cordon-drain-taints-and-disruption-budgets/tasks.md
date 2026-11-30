## Phase 1: Pure Core Scheduling & Disruption Budgets

- [x] [serial] Implement `CordonState`, `MachineTaint`, `WorkToleration`, `FleetDisruptionBudget`, and pure admission predicates in `crates/kiln-core/src/fleet/` (`no_std + alloc`). r[kiln.fleet.cordon.no_schedule] r[kiln.fleet.taints.match] r[kiln.fleet.fdb.admit]
- [x] [serial] Add positive and negative unit tests covering cordon skip, taint accept/reject/evict, and FDB quorum rejection. r[kiln.fleet.cordon.skip] r[kiln.fleet.taints.reject] r[kiln.fleet.fdb.reject]

## Phase 2: Fleet Shell & Typed Nickel Config

- [x] [serial] Add `disruption_budgets` and static machine `taints` schema to `config/fleet.ncl` and `crates/kiln-fleet` loader. r[kiln.fleet.fdb.admit] r[kiln.fleet.taints.match]
- [x] [serial] Expose `POST /v1/machines/{host}/{cordon,uncordon,taints}` and enforce FDB checks on whole-machine claims and cordons in `crates/kiln-fleet/src/api.rs`. r[kiln.fleet.cordon.no_schedule] r[kiln.fleet.fdb.reject]

## Phase 3: Deployer Integration & Verification

- [x] [serial] Wire automatic cordon -> drain wait -> deploy -> smoke -> uncordon into `tools/onix-deploy` with unit tests. r[kiln.fleet.cordon.no_schedule]
- [x] [serial] Run `cargo test -p onix-kiln-core --lib fleet::`, `cargo test -p kiln-fleet`, and `test_onix_deploy.py`. r[kiln.fleet.fdb.admit]
