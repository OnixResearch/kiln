## `kiln-cockpit-gui` Synchronization (`cd3bde4d` -> `b65f0da1+`)

- Update `OnixResearch/kiln-cockpit-gui` to track `kiln-ui-core` at `main` (`b65f0da1+`), consuming `CockpitSnapshot`, `WatchDelta`, `FinalizerSnapshot`, `MachineSnapshot` (`drift_state`, `cordon_reason`, `taint_count`), and `ReconcilePlan` types directly rather than custom client DTOs.
- **Startup & Delta Loop**:
  - Issue one `GET /v1/snapshot` on connect to hydrate `machines`, `claims`, `work`, `panes`, `finalizers`, and initial `rv`.
  - Stream incremental updates via `GET /v1/watch?since=<rv>` (SSE or bounded long-poll) applying `Added` / `Modified` / `Deleted` / `Bookmark` frames in `rv` order; on HTTP `410 Gone` (`resync_required`), clear delta state and re-hydrate from `GET /v1/snapshot`.
- **Operator Views & Dry-Run Reconcile Panel**:
  - Surface machine drift badges (`in_sync`, `drifted`, `degraded`, `unknown`), active `cordon_reason`, static/dynamic `taint_count`, and stuck/pending `FinalizerSnapshot` rows in the `iced` cockpit views.
  - Add a read-only **Reconcile Plan** panel backed by `GET /v1/reconcile/plan` showing ordered `RollingDriftReconciler` / `FinalizerReconciler` dry-run steps, disruption-budget headroom, and halt reasons without issuing side-effecting mutations automatically.

## Deterministic Elm Runtime (`weft`)

- Adopt `weft` inside `kiln-ui-core` / shell adapters as the deterministic Elm-style interactive runtime:
  - Every user gesture, resize, SSE `WatchDelta`, and async completion enters as a pure `UiEvent` value.
  - `weft` records an immutable replay graph of `(StateHash, UiEvent, EffectPlan, FrameHash)` nodes so any operator session or failing UI trace can be replayed deterministically offline.
  - Side effects (`HttpFetch`, `OpenWatchStream`, `CopyClipboard`, `SubmitCommand`) are emitted only as typed `UiEffect` plans executed by the thin shell (`iced`, Rats WASM, or Ratatui), never inside reducers.
  - Keep `weft`'s core traits compatible with `#![no_std]` + `alloc` and `#![forbid(unsafe_code)]` inside `crates/kiln-ui-core`.

## Framework-Neutral Panel Tiling (`docking-layout`)

- Replace ad-hoc split geometry calculations across `kiln-cockpit-gui`, `kiln cockpit` TUI, and Rats WASM with `docking-layout`:
  - `kiln-ui-core::layout` maps `WorkspaceState` pane declarations (`BufferUri`, `PaneId`, `ViewportTier`) into a `docking-layout` tree with deterministic focus restoration and split-ratio clamping.
  - Each shell renders the solved layout geometry natively: `iced` pane grids in `kiln-cockpit-gui`, CSS grid / Meteorite containers in Rats WASM, and terminal `Rect` splits in `kiln cockpit` TUI.
  - Narrow viewports (`<1024px`) collapse multi-pane BSP splits into a single navigable stack while keeping active buffer selection and `Layer2Overlay` focus intact.

## Rats / Meteorite WASM Console & JS Retirement (`rats`)

- Implement all 6 cohorts recorded in `docs/console-port-inventory.md` and `docs/console-port-inventory.json` inside the `#67`/`#68` `rats` / Meteorite WASM frontend:
  - Feed `/v1/watch` / `/api/events` SSE deltas and browser input events into `kiln-ui-core` + `weft` and render `WorkspaceFrame` + `docking-layout` geometry into Meteorite's DOM reconciler.
  - Preserve authoritative CSS tokens (`identity.css`, `catalog.css`, `web.css`), SVG viewboxes/paths, font stacks, deep-link URL state, `FreshnessGuard` (30s stale gate + `Unknown` rerun block), and fail-closed operator authority gates.
  - Enforce the vanilla-JS freeze: zero new routes, panels, or features in `crates/kiln-web-service/src/*.js`. Each cohort only flips from legacy JS to `rats` WASM after passing `console-port-inventory.test.mjs`, `#66` parity checks, and `live-console-ui` Nix checks; once all 6 cohorts pass, delete all 27,344 LOC of `crates/kiln-web-service/src/*.js`.
