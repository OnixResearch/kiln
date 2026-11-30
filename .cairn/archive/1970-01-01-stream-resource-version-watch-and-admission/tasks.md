## Phase 1: Pure Core Watch Ring & Validating Admission

- [x] [serial] Implement monotonic `head_rv`, bounded `WatchRing`, `watch_since`, and `WatchEvent` (`Added | Modified | Deleted | Bookmark`) in `crates/kiln-core/src/fleet/` (`no_std + alloc`). r[kiln.fleet.watch.monotonic]
- [x] [serial] Implement unified `admit_mutation` pipeline (`crates/kiln-core/src/fleet/admission.rs`) with structured `AdmissionRejection` and `expected_resource_version` CAS. r[kiln.fleet.admission.pipeline]
- [x] [serial] Add positive and negative core tests for resume ordering, ring eviction (`TooOld`), CAS conflicts, and zero-effect denial. r[kiln.fleet.watch.resume] r[kiln.fleet.watch.too_old] r[kiln.fleet.admission.deny]

## Phase 2: SSE Watch Endpoint & Client Consumers

- [x] [serial] Expose `GET /v1/watch?since=<rv>` in `kiln-fleet` and proxy through `kiln-web-service` `/api/events` with periodic `Bookmark` frames and HTTP `410` handling. r[kiln.fleet.watch.resume] r[kiln.fleet.watch.too_old]
- [x] [parallel] Update `kiln-cockpit-gui` and `kiln cockpit` TUI to apply incremental deltas and reconnect from the last `Bookmark` `rv` (falling back to full list on `410`). r[kiln.fleet.watch.monotonic]

## Phase 3: Verification

- [x] [serial] Run `cargo test -p onix-kiln-core --lib fleet::`, `cargo test -p kiln-fleet`, `cargo test -p kiln-web-service`, and `kiln-cockpit-gui` unit tests. r[kiln.fleet.admission.pipeline]
