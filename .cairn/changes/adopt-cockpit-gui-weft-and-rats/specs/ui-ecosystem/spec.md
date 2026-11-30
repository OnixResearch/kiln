# Cockpit GUI, Weft, Docking-Layout, and Rats WASM Ecosystem Specification Delta

## Purpose

Converge Kiln's desktop (`kiln-cockpit-gui`), web (`#67`/`#68` Rats/Meteorite WASM), and terminal (`kiln cockpit`) steering surfaces onto shared OnixResearch UI infrastructure (`weft`, `docking-layout`, `rats`) and current `kiln-ui-core` (`b65f0da1+`), while strictly honoring the `crates/kiln-web-service/src/*.js` vanilla-JS freeze until full cohort parity retires all 27,344 LOC.

## ADDED Requirements

### Requirement: kiln-cockpit-gui syncs with kiln-ui-core main and /v1/snapshot + /v1/watch

r[kiln.eco.ui.cockpit_gui_sync] `kiln-cockpit-gui` MUST update its `kiln-ui-core` pin from `cd3bde4d` to `main` (`b65f0da1+`), hydrate initial state from `GET /v1/snapshot`, and apply incremental `GET /v1/watch?since=<rv>` deltas rather than polling full endpoints on every tick.

#### Scenario: Watch cursor lag returns 410 Gone and triggers snapshot resync

r[kiln.eco.ui.cockpit_gui_sync.resync_410]
- GIVEN `kiln-cockpit-gui` holds a stale watch cursor `rv = 12` evicted from `kiln-fleet`'s bounded delta log
- WHEN `GET /v1/watch?since=12` returns HTTP `410 Gone` with `resync_required`
- THEN `kiln-cockpit-gui` discards incremental delta state, fetches one `GET /v1/snapshot`, and resumes `/v1/watch` from the fresh snapshot `rv`

### Requirement: kiln-cockpit-gui surfaces drift, cordon, taint, finalizer, and dry-run reconcile plan views

r[kiln.eco.ui.cockpit_gui_ops] `kiln-cockpit-gui` MUST render machine `drift_state`, `cordon_reason`, `taint_count`, `FinalizerSnapshot` health, and a dry-run `/v1/reconcile/plan` panel powered by `kiln-ui-core` models without embedding duplicate scheduling or safety policy in `iced` widgets.

#### Scenario: Reconcile plan panel executes read-only dry-run observation

r[kiln.eco.ui.cockpit_gui_ops.dry_run_readonly]
- GIVEN an operator opens or refreshes the Reconcile Plan panel in `kiln-cockpit-gui`
- WHEN the GUI queries `GET /v1/reconcile/plan`
- THEN it displays the ordered candidate actions and disruption-budget status without mutating claims, cordons, or machine specs

### Requirement: weft provides a deterministic Elm-style runtime with replay graphs

r[kiln.eco.ui.weft_runtime] Kiln steering shells MUST drive `kiln-ui-core` through `weft`'s deterministic Elm-style reducer runtime, producing typed `UiEffect` plans and an immutable replay graph while keeping pure state transitions `#![no_std]` + `alloc` with zero side effects.

#### Scenario: Replaying an event log reproduces identical frames and effect plans

r[kiln.eco.ui.weft_runtime.replay_determinism]
- GIVEN a recorded `weft` replay graph containing `UiEvent` inputs (key chords, resizes, and `WatchDelta` frames)
- WHEN the replay runner steps through the sequence from the initial state on any target (`iced`, WASM, or TUI)
- THEN every step produces byte-identical `WorkspaceFrame` outputs and `UiEffect` plans without performing I/O

### Requirement: docking-layout unifies panel tiling across desktop GUI, WASM, and TUI

r[kiln.eco.ui.docking_layout] `kiln-ui-core`, `kiln-cockpit-gui`, `kiln cockpit`, and `rats` WASM MUST use `docking-layout` for framework-neutral panel tiling, docking, and focus traversal while keeping `kiln-ui-core` free of `iced`, `ratatui`, or DOM crate dependencies.

#### Scenario: Viewport shrink collapses BSP splits into a single stack preserving focus

r[kiln.eco.ui.docking_layout.responsive_tiers]
- GIVEN a multi-pane desktop layout with an active focused `BufferUri`
- WHEN the viewport width transitions below `1024px`
- THEN `docking-layout` collapses the BSP split tree into a single scrollable stack while preserving the active focused `BufferUri` and restoring the prior split proportions upon widening

### Requirement: Rats/Meteorite WASM console completes #67/#68 and retires frozen vanilla JS

r[kiln.eco.ui.rats_migration] The `#67`/`#68` `rats` / Meteorite WASM console backed by `kiln-ui-core` + `/v1/watch` MUST port all 6 route cohorts in `docs/console-port-inventory.json` to retire the 27,344 LOC of frozen `crates/kiln-web-service/src/*.js`, while adding zero new features or routes to `crates/kiln-web-service/src/*.js`.

#### Scenario: Vanilla-JS freeze holds throughout cohort migration until parity retirement

r[kiln.eco.ui.rats_migration.freeze_preserved]
- GIVEN cohorts 1 through 6 are being ported to `rats` WASM
- WHEN any console capability or route is upgraded or delivered
- THEN zero new vanilla-JS modules, destinations, or features are added to `crates/kiln-web-service/src/*.js`, and frozen JS modules are deleted only after `console-port-inventory` and `#66` parity gates pass

#### Scenario: Stale or disconnected /v1/watch stream engages FreshnessGuard

r[kiln.eco.ui.rats_migration.freshness_gate]
- GIVEN the `rats` WASM console loses its `/v1/watch` SSE connection or a buffer exceeds `FreshnessGuard`'s staleness window
- WHEN an operator triggers a state-mutating verb on a buffered target
- THEN `kiln-ui-core` blocks the mutation with an explicit stale/disconnected reason and disables destructive actions until fresh observation arrives
