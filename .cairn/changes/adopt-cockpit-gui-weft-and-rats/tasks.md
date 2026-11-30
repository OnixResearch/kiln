## Phase 1: `kiln-cockpit-gui` Sync & `weft` / `docking-layout` Foundation

- [x] [serial] Bump `OnixResearch/kiln-cockpit-gui` dependency on `kiln-ui-core` from `cd3bde4d` to `main` (`b65f0da1+`) and align snapshot/watch/finalizer DTOs. r[kiln.eco.ui.cockpit_gui_sync]
- [x] [parallel] Wire `GET /v1/snapshot` hydration, `GET /v1/watch?since=<rv>` delta streaming, and `410 Gone` (`resync_required`) recovery into `kiln-cockpit-gui`. r[kiln.eco.ui.cockpit_gui_sync] r[kiln.eco.ui.cockpit_gui_sync.resync_410]
- [x] [parallel] Add drift badges, cordon reason, taint count, finalizer status views, and the read-only `GET /v1/reconcile/plan` dry-run panel to `kiln-cockpit-gui`. r[kiln.eco.ui.cockpit_gui_ops] r[kiln.eco.ui.cockpit_gui_ops.dry_run_readonly]

## Phase 2: Deterministic Runtime & Cross-Surface Tiling

- [x] [serial] Integrate `weft` Elm-style runtime with typed `UiEffect` plans and immutable replay graphs beneath `crates/kiln-ui-core` (`#![no_std]` + `alloc`) and verify replay determinism tests. r[kiln.eco.ui.weft_runtime] r[kiln.eco.ui.weft_runtime.replay_determinism]
- [x] [parallel] Adopt `docking-layout` as the framework-neutral panel tiling/docking engine shared by `kiln-cockpit-gui`, `kiln cockpit` TUI, and `rats` WASM with responsive viewport tier tests. r[kiln.eco.ui.docking_layout] r[kiln.eco.ui.docking_layout.responsive_tiers]

## Phase 3: `#67`/`#68` Rats/Meteorite Migration & JS Retirement

- [ ] [serial] Port cohorts 1–6 in `docs/console-port-inventory.json` to the `rats` / Meteorite WASM console backed by `kiln-ui-core` + `/v1/watch` with zero new features added to `crates/kiln-web-service/src/*.js`. r[kiln.eco.ui.rats_migration] r[kiln.eco.ui.rats_migration.freeze_preserved]
- [ ] [parallel] Verify `FreshnessGuard` stale/disconnected watch gating, `#66` visual/interaction parity, and `console-port-inventory` checks across all cohorts before retiring the 27,344 LOC of frozen vanilla JS. r[kiln.eco.ui.rats_migration.freshness_gate] r[kiln.eco.ui.rats_migration.freeze_preserved]
- [ ] [serial] Run `cargo test --locked -p kiln-ui-core`, WASM target build (`wasm32-unknown-unknown`), `kiln-cockpit-gui` integration tests, and `tests/console-inventory.test.mjs`. r[kiln.eco.ui.weft_runtime] r[kiln.eco.ui.rats_migration]
