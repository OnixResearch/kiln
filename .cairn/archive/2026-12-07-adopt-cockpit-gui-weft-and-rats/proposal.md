> [!NOTE]
> **RETIRED / SUPERSEDED (2026-12-07):** Invalidated by commit `508406ab` (UI nuke — retirement of embedded web UI, Cockpit WASM, and Rio terminal surfaces). Superseded by Kiln's headless Lattice workflows (`workflows/*.ncl`) + Aspen/Molten control-plane architecture. See `RETIREMENT.md`.

## Why

Kiln's interactive steering surfaces—the native `iced` desktop GUI (`OnixResearch/kiln-cockpit-gui`), the terminal cockpit (`crates/kiln-cli/src/cockpit.rs`), and the `#67`/`#68` Rats/Meteorite web console (`crates/kiln-web-service`)—currently diverge in both state-machine currency and layout/runtime plumbing:

- **`kiln-cockpit-gui` lags `kiln-ui-core`**: `kiln-cockpit-gui` is pinned to an older `kiln-ui-core` revision (`cd3bde4d`) before `b65f0da1+` added unified `/v1/snapshot` hydration (`CockpitSnapshot`), `/v1/watch` incremental `WatchDelta` parsing, machine `drift_state` / `cordon_reason` / `taint_count` fields, `FinalizerSnapshot` models, and `/v1/reconcile/plan` projection support.
- **No shared deterministic UI runtime or tiling engine**: `kiln-ui-core` implements bespoke layout (`SplitTree`) and reducer plumbing instead of converging onto shared `weft` (deterministic Elm-style runtime with typed effect plans and immutable replay graphs) and `docking-layout` (framework-neutral panel tiling/docking across `iced`, WASM, and Ratatui).
- **27,344 LOC of frozen vanilla JS still served**: `crates/kiln-web-service/src/*.js` remains frozen to bug-fixes-only under `docs/console-port-inventory.md`, yet `#67`/`#68` (Rats/Meteorite WASM console backed by `kiln-ui-core` + `/v1/watch`) has not yet completed all 6 rollout cohorts to retire those 27,344 LOC.

## What Changes

- **Sync `kiln-cockpit-gui` (`iced` desktop client)**:
  - Bump `kiln-cockpit-gui`'s `kiln-ui-core` dependency pin from `cd3bde4d` to `main` (`b65f0da1+`).
  - Wire one-pass `GET /v1/snapshot` hydration, incremental `GET /v1/watch?since=<rv>` long-poll/SSE delta application (with `410 Gone` `resync_required` recovery), drift/cordon/taint/finalizer views, and a read-only `GET /v1/reconcile/plan` dry-run panel into the `iced` GUI without duplicating Kiln safety or scheduling policy.
- **Adopt `weft` deterministic runtime**:
  - Integrate `weft`'s Elm-style `Event -> State -> (EffectPlan, Frame)` runtime with immutable replay graphs beneath `kiln-ui-core` (`WorkspaceState::reduce`), enabling deterministic time-travel debugging and parity replay across desktop GUI, WASM console, and TUI.
- **Adopt `docking-layout` across all three surfaces**:
  - Converge `kiln-ui-core::layout`, `kiln-cockpit-gui` (`iced`), `kiln cockpit` (TUI), and Rats/Meteorite WASM onto framework-neutral `docking-layout` panel tiling/docking while keeping `kiln-ui-core` strictly `no_std + alloc` and free of DOM, terminal, or windowing dependencies.
- **Complete `#67`/`#68` `rats` WASM console & retire frozen vanilla JS**:
  - Port all 6 route cohorts in `docs/console-port-inventory.md` / `console-port-inventory.json` onto the Rats/Meteorite WASM console driven by `kiln-ui-core` (`weft` + `docking-layout`) and `/v1/watch` SSE deltas, respecting the strict vanilla-JS freeze (zero new features in `crates/kiln-web-service/src/*.js`) until parity gates pass and the 27,344 LOC of frozen JS can be deleted.

## Impact

- **Crates & repos**: `crates/kiln-ui-core/src/`, `crates/kiln-cli/src/cockpit.rs`, `crates/kiln-web-service/src/`, `docs/console-port-inventory.{md,json}`, and external ecosystem repos `OnixResearch/kiln-cockpit-gui`, `weft`, `docking-layout`, and `rats` (Meteorite).
- **Vanilla-JS freeze**: Zero new vanilla-JS routes, panels, or features in `crates/kiln-web-service/src/*.js`; existing CSS, SVG geometry, font stacks, and route identities stay authoritative per `docs/console-port-inventory.md`.
- **Core/Shell boundary**: `kiln-ui-core` remains `#![no_std]` (`extern crate alloc`, `#![forbid(unsafe_code)]`) with zero I/O, DOM, `iced`, or Ratatui dependencies; Kiln retains all CI/fleet authority and `FreshnessGuard` / `Unknown` mutation blocks.
- **Testing**: `weft` replay determinism tests, `docking-layout` responsive viewport tier tests, `kiln-ui-core` WASM & snapshot/watch parser tests, `kiln-cockpit-gui` `/v1/snapshot` + `/v1/watch` + `/v1/reconcile/plan` integration tests, and `console-port-inventory` / `#66` parity checks.
