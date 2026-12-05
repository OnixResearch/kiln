# Console port inventory

<!-- r[related kiln.web.console_inventory] -->
The live console served by `kiln-web-service` is the reference for its port to
Rats/Meteorite ([#68](https://github.com/OnixResearch/kiln/issues/68)). It stays
the default entry point, and its CSS, assets, icon geometry and font policy stay
authoritative, until each route cohort passes its own port gate.
[`console-port-inventory.json`](console-port-inventory.json) (schema
`kiln.console-inventory.v1`) records what defines each surface today.
`tests/console-inventory.test.mjs` checks it against the served console and runs
in the `live-console-ui` Nix check.

> **Vanilla-JS Frontend Freeze:** `crates/kiln-web-service/src/*.js` is frozen to
> bug-fixes-only while `#67`/`#68` (Rats/Meteorite) remains the target UI
> architecture. Do not introduce new vanilla-JS routes or features; RSS/Atom
> repository feeds remain opt-in and hidden from the default console navigation
> unless explicitly configured.

## What a route records

| Field | Meaning | Checked against |
| --- | --- | --- |
| `page`, `number` | Destination key and section number | The register in `ui.js` (`KilnUi.destinations`); every registered destination appears exactly once |
| `cohort` | Rollout cohort | The declared cohorts; each holds at least one route, and `runs` is in the first |
| `panel` | Page container | `<section data-panel="…">` in `web.html`; top-level pages also need a rail link |
| `modules` | Renderer and supporting scripts, with the global each defines | Served by `server.rs`, loaded by `web.html` or by the named loader module, `window.<global> =` in the module, and dispatch from `web.js` for a renderer global |
| `node_tests` | Node tests that load the module | The test file exists and loads that module |
| `stylesheets` | Page stylesheets beyond the shared ones | Served by `server.rs` and linked by `web.html` |
| `api` | API paths the page's modules request | Named as a path string by one of its modules |
| `url_state` | Route parameters parsed for the page's renderer | `params.get("…")` in `web.js` `readRoute` |
| `states` | States the port's parity cases must exercise where fixtures support them | The inventory's state vocabulary |

Shell components (brand mark, navigation rail, top bar, command palette, page
header, notice, confirmation dialog and sign-in) record their DOM anchors, owner
module and stylesheets; classes the owner creates at run time must appear in the
owner and in a listed stylesheet. `identity.css`, `catalog.css` and `web.css` are
shared by every route.

A failing check names the entry and the missing reference, for example
`route source: module source-tree.js does not exist`. Update the inventory in the
same change that adds, removes or renames a destination, panel, module, global,
stylesheet, anchor, API path or Node test.

For **Delivery & Cairn** (2.1), inventory both read-only workspace GET routes and
the shared campaign inbox/command paths used solely for inbox-admitted answer
and issue actions. Its URL state records repository, change, expanded unit,
search, lane, blocker and open-decision filters, and List/Board view. The
inventory is a description of the served console, not a new command surface:
the canonical campaign owner still admits every decision command separately.

For **Fleet & Workers** (3.1), live updates arrive over the shared
multiplexed `/api/events` SSE stream (`fleet` frames) backed by a single
coordinator watcher in `kiln-web-service`. The `/api/fleet/*` paths carry the
machine slot census, visible-only live `herdr` pane reads, dispatch pause/resume,
and operator claim/attempt/decision commands. The fleet service remains the
authority for every command.

## Cohorts

| Order | Cohort | Routes |
| --- | --- | --- |
| 1 | Runs pilot and shared shell | 0.0 Guide, 1.1 Factory, 2.2 Runs & Evidence |
| 2 | Work and planning | 1.2 Attention (incl. Requests & triage), 2.1 Delivery & Cairn (incl. Issues, Planning, Saved views), 3.1 Fleet & Workers |
| 3 | Code review | 2.3 Code Review & Queue |
| 4 | Projects and source | 2.2 CI projects / CI project / Runbooks, 3.2 System & Source |
| 5 | Workers and inventories | 3.1 Worker targets |
| 6 | Receipts, feeds, administration and the rest | 2.2 Patchgate receipts / Evidence, 3.2 Activity / Feeds / Automation / Operations / Raw collaboration history, 4.4 Settings |

Overview and the Guide join the first cohort because they are the shell's landing
and orientation surfaces. The order follows #68's rollout list; it does not
qualify any route.

## Recorded coverage

Every route's renderer is covered by Node module tests in addition to Rust route
tests and live console rails:
- `tests/live-console-ui.test.mjs` loads `ui.js`, `source.js`, `receipts.js`, `workers.js`, `runbooks.js`, `cairn.js`, and `code-review.js`.
- `tests/inventory-ui.test.mjs` loads `inventory.js`.
- `tests/preview-compare.test.mjs` loads `preview-review.js`.
- `tests/work-views.test.mjs` loads `work-board.js`.
- `tests/web-module.test.mjs` loads `web.js` (Guide, Overview, Runs, CI projects, Activity, Feeds, Evidence, Automation, Operations, Raw collaboration history, Settings).
- `tests/fleet-ui.test.mjs` loads `fleet.js` (Fleet & Workers coordinator, machine census, claims/attempt controls, Fair-Admission & SSE handling).
- `tests/work-module.test.mjs` loads `work.js` and `work-evidence.js` (Issues, Inbox, Planning, Triage, Saved views).
- `tests/project-ui.test.mjs` loads `project.js` (CI project).

Browser-level rails (the service smoke, the Bombadil exploration and the
explorer's named examples) complement these Node module tests for full end-to-end
visual parity through #66 before porting a cohort.

## Preservation rules

- Keep the existing CSS and assets authoritative during the first port; token or
  schema cleanup is separate work.
- Action emphasis uses `--primary` (ink and paper), never identity red. Failure
  keeps its own danger color and unknown stays visibly distinct. The brand door
  is lit only from the current admitted running-work observation.
- Keep the exact font stacks and SVG paths, viewboxes and strokes. A different
  default font, a nearest-match icon, a wrapper layout or a stock component
  treatment is a visual change and cannot become the new baseline silently.
- Keep real navigation anchors, copy and open-in-new-tab, history and deep links,
  form validation, keyboard focus, dialog dismissal and focus restoration,
  selection and scroll position, and the loading, disconnected, stale and unknown
  states. Logs keep their explicit gap, truncation, stream and cursor
  distinctions; unavailable reports and artifacts stay unavailable.
- Kiln keeps route and object identities, accepted API observations, outcome
  meaning and command validation. Shared components receive view data and emit
  intents; no mirrored CI model moves into frontend state.

## Non-claims

The inventory describes structure and existing checks. It is not visual parity
evidence, does not port or qualify a route, and grants no CI, review or execution
authority. The Meteorite bundle and renderer lifecycle (#67) and capture parity
(#66) remain prerequisites for every cohort.

## Legacy Vanilla-JS Retirement Plan (27,395 Lines)

The frozen legacy console under `crates/kiln-web-service/src/*.js` totals
**27,395 lines across 21 files**. Deletion proceeds cohort-by-cohort — never in
a single big-bang cut — once each file's owning surface passes the parity gates
below.

### File Inventory & Retirement Cohort Mapping

| Legacy File | Lines | Owning Cohort | Replacement Surface |
| --- | ---: | --- | --- |
| `web.js` | 6,235 | 1, 4, 6 (Shell + Runs + Admin) | `/cockpit` SSR + Rats/Meteorite shell (`#67`/`#68`) |
| `cairn.js` | 3,280 | 2 (Delivery & Cairn) | `/cockpit` Cairn board + Meteorite Cohort 2 |
| `fleet.js` | 3,225 | 2 (Fleet & Workers) | `/cockpit` SSR + `/api/cockpit/events` SSE + Meteorite Cohort 2 |
| `runbooks.js` | 2,445 | 4 (Runbooks) | Meteorite Cohort 4 |
| `code-review.js` | 2,281 | 3 (Code Review & Queue) | `/cockpit` Merge Queue + Meteorite Cohort 3 |
| `source.js` | 1,796 | 4 (System & Source) | Meteorite Cohort 4 |
| `receipts.js` | 1,593 | 6 (Patchgate Receipts) | `/cockpit` Mantle Provenance & Diff + Meteorite Cohort 6 |
| `work.js` | 1,311 | 2 (Work & Planning) | `/cockpit` Work/Fairness + Meteorite Cohort 2 |
| `work-interaction.js` | 880 | 2 (Work & Planning) | Meteorite Cohort 2 |
| `inventory.js` | 868 | 5 (Inventories) | Meteorite Cohort 5 |
| `ui.js` | 713 | 1 (Shared Shell) | `kiln-ui-core` + Meteorite Cohort 1 (delete last) |
| `fleet-capacity.js` | 658 | 2 (Fleet & Workers) | `/cockpit` Machines & Mantle Builder Pool + Meteorite Cohort 2 |
| `workers.js` | 586 | 5 (Worker Targets) | Meteorite Cohort 5 |
| `project.js` | 504 | 4 (CI Project) | Meteorite Cohort 4 |
| `fleet-runtime.js` | 223 | 2 (Fleet & Workers) | `/api/cockpit/events` SSE + Meteorite Cohort 2 |
| `preview-review.js` | 211 | 3 (Code Review) | Meteorite Cohort 3 |
| `work-board.js` | 165 | 2 (Work & Planning) | Meteorite Cohort 2 |
| `icons.js` | 118 | 1 (Shared Shell) | Shared SVG/CSS asset bundle (delete last) |
| `work-evidence.js` | 114 | 2 (Work & Planning) | Meteorite Cohort 2 |
| `preview-runtime.js` | 112 | 3 (Code Review) | Meteorite Cohort 3 |
| `preview-shell.js` | 77 | 3 (Code Review) | Meteorite Cohort 3 |
| **Total** | **27,395** | **Cohorts 1–6** | **Zero vanilla-JS runtime** |

### Required Parity Gates Before Deleting Each Cohort

1. **Contract & State Parity (`kiln-ui-core`)**: Every DTO, safety tier, and
   state transition used by the retiring JS module is owned by `kiln-ui-core`
   (`#![no_std] + alloc`) with deterministic replay and backward-compatible
   deserialization tests.
2. **Live Streaming Parity (`/api/cockpit/events`)**: All live updates for the
   cohort arrive via typed SSE frames (`mantle_status`, `fleet_summary`,
   `heartbeat`, or multiplexed `/api/events`) with bounded intervals and clean
   disconnect teardown — zero polling loops in JS.
3. **Zero-JS SSR Fallback & Strict CSP**: Critical operator controls (dispatch
   toggle, machine pause/drain, claims, merge train, Mantle canary & allowlisted
   project builds) work over pure HTML5 `<form>` submissions under
   `script-src 'none'` at both desktop and mobile (`390x844`) viewports.
4. **Visual & Interaction Capture Parity (`#66`)**: Screenshot/DOM captures for
   every state in `console-port-inventory.json` (`loading`, `empty`, `populated`,
   `error`, `disconnected`, `stale`) pass pixel/token parity against
   `identity.css` with zero unintended typography, icon, or color drift.
5. **Test & Bundle Cleanup**: Remove the retired `*.js` file from
   `crates/kiln-web-service/src/server/wire/bundle/`, `web.html`,
   `console-port-inventory.json`, and its corresponding `tests/*.test.mjs` only
   in the same commit that passes `live-console-ui`, `cargo test -p kiln-ui-core`,
   and `cargo test -p kiln-web-service`.
6. **Final Shell Decommission**: Delete `ui.js`, `icons.js`, `web.js`, and
   `web.html` only after Cohorts 1–6 are green and `/` redirects or serves the
   Rats/Meteorite + SSR Cockpit surface by default.

### Phase 5 Per-File Deletion Readiness Ledger

Audit of all 21 frozen files under `crates/kiln-web-service/src/*.js` (**27,395
lines total**) against `crates/kiln-web-service/src/assets.rs`,
`crates/kiln-web-service/src/server/wire/bundle/specs.rs`,
`crates/kiln-web-service/src/web.html`,
`crates/kiln-review-service/src/preview/service.rs`, and
`docs/console-port-inventory.json`.

- **Dead / unreferenced files today:** **0 of 21** (every file is actively
  embedded by either `kiln-web-service` or `kiln-review-service` and covered by
  Node tests).
- **Separate generated asset (not counted in the 21 frozen files):**
  `crates/kiln-web-service/src/generated/herdr-viewer.js` (`HERDR_VIEWER_JS` in
  `assets.rs`, served at `/herdr-viewer.js`, lazy-loaded by `fleet.js`).

#### Wave A — Standalone Preview & Lazy-Loaded Auxiliaries (3 files, 400 lines)

Decouple out of `crates/kiln-web-service/src/` first (none are `<script>` tags
in `web.html`):

| File | Lines | Embedded By | Route / Caller Binding | Current Status & Safe Deletion Trigger |
| --- | ---: | --- | --- | --- |
| `preview-shell.js` | 77 | `kiln-review-service/src/preview/service.rs` (NOT in `kiln-web-service/src/assets.rs`) | `preview.html` (`<script type="module" src="preview-shell.js">`) | Move into `kiln-review-service` or retire with Cohort 3 preview port (`tests/artifact-preview.test.mjs`) |
| `preview-runtime.js` | 112 | `kiln-review-service/src/preview/service.rs` (NOT in `kiln-web-service/src/assets.rs`) | `preview-frame.html` (`<script type="module" src="../preview-runtime.js">`) | Move into `kiln-review-service` or retire with Cohort 3 preview port (`tests/artifact-preview.test.mjs`, `tests/ui-work-review-fixes.test.mjs`) |
| `preview-review.js` | 211 | `assets.rs` (`PREVIEW_REVIEW_JS`) → `specs.rs` (`/preview-review.js`) | Lazy-loaded by `code-review.js` on route `code-review` (2.3) | Delete alongside `code-review.js` once Cohort 3 passes (`tests/preview-compare.test.mjs`, `tests/artifact-preview.test.mjs`) |

#### Wave B — Superseded / Partially Superseded by `/cockpit` SSR + `/api/cockpit/events` SSE + `kiln-cockpit-gui` WASM (10 files, 13,730 lines)

All 10 files are currently embedded in `assets.rs`, served by `specs.rs`, and
loaded by `web.html` for legacy `/` (`WEB_HTML`):

| File | Lines | Static Route (`specs.rs`) | Legacy Console Route(s) | Replacement Surface & Deletion Gate |
| --- | ---: | --- | --- | --- |
| `fleet-runtime.js` | 223 | `/fleet-runtime.js` | `fleet` (3.1) | Superseded by `/api/cockpit/events` SSE + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `fleet-capacity.js` | 658 | `/fleet-capacity.js` | `fleet` (3.1) | Superseded by `/cockpit` (`machines` + Mantle pool) + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `fleet.js` | 3,225 | `/fleet.js` | `fleet` (3.1) | Superseded by `/cockpit` SSR + `/api/cockpit/events` SSE + `kiln-cockpit-gui` (after native Herdr pane parity) |
| `cairn.js` | 3,280 | `/cairn.js` | `cairn` (2.1), `fleet` (3.1) | Superseded by `/cockpit?modules=cairn` + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `work-evidence.js` | 114 | `/work-evidence.js` | `work`, `inbox`, `planning`, `triage`, `workviews` (1.2/2.1) | Superseded by `/cockpit?modules=work` + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `work-board.js` | 165 | `/work-board.js` | `work`, `inbox`, `planning`, `triage`, `workviews` (1.2/2.1) | Superseded by `/cockpit?modules=work` + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `work-interaction.js` | 880 | `/work-interaction.js` | Shell `command-palette` + `work`/`inbox`/`planning`/`triage`/`workviews` | Superseded by `kiln-cockpit-gui` command palette & controls; delete with Cohort 2 cutover |
| `work.js` | 1,311 | `/work.js` | `work`, `inbox`, `planning`, `triage`, `workviews` (1.2/2.1) | Superseded by `/cockpit?modules=work` + `kiln-cockpit-gui`; delete with Cohort 2 cutover |
| `code-review.js` | 2,281 | `/code-review.js` | `code-review` (2.3) | Partially superseded by `/cockpit?modules=merge_queue`; delete once Cohort 3 diff review passes |
| `receipts.js` | 1,593 | `/receipts.js` | `runs` (2.2), `reviews` (2.2) | Partially superseded by `/cockpit` Mantle Provenance & Diff; delete once Cohort 6 receipt browser passes |

#### Wave C — Legacy-Only Routes & Final Shell Cutover (8 files, 13,265 lines)

Must remain until Cohorts 4, 5, and 6 are ported and `/` cuts over from
`WEB_HTML` to `/cockpit` + Rats/Meteorite:

| File | Lines | Static Route (`specs.rs`) | Legacy Console Route(s) | Deletion Order & Blocker |
| --- | ---: | --- | --- | --- |
| `project.js` | 504 | `/project.js` | `project` (2.2) | Wave C.1 — requires Cohort 4 CI project history port |
| `source.js` | 1,796 | `/source.js` | `source` (3.2), `repositories` (3.2) | Wave C.1 — requires Cohort 4 source & repository browser port |
| `runbooks.js` | 2,445 | `/runbooks.js` | `runbooks` (2.2) | Wave C.1 — requires Cohort 4 runbooks port |
| `workers.js` | 586 | `/workers.js` | `workers` (3.1) | Wave C.2 — requires Cohort 5 worker targets inventory port |
| `inventory.js` | 868 | `/inventory.js` | `workers` (3.1), `cairn` (2.1), `fleet` (3.1) | Wave C.2 — shared inventory helper; delete once `workers.js`, `cairn.js`, and `fleet.js` are gone |
| `web.js` | 6,235 | `/web.js` | Shell + `guide`, `overview`, `runs`, `projects`, `activity`, `feeds`, `evidence`, `automation`, `operations`, `cobs`, `settings` | Wave C.3 (final cutover) — delete when `/` no longer serves `WEB_HTML` |
| `ui.js` | 713 | `/ui.js` | `window.KilnUi` register + icon hydrator (all legacy routes) | Wave C.3 (final cutover) — delete last with `web.html` |
| `icons.js` | 118 | `/icons.js` | Pinned Lucide SVG map (required by `ui.js`) | Wave C.3 (final cutover) — delete last with `web.html` |

#### Wave Summary

| Wave | Files | Lines | Share | Readiness |
| --- | ---: | ---: | ---: | --- |
| Wave A (Standalone preview / lazy auxiliary) | 3 | 400 | 1.5% | Ready to decouple (`preview-shell.js`, `preview-runtime.js` already owned by `kiln-review-service`) |
| Wave B (Superseded / partial `/cockpit` + SSE + WASM) | 10 | 13,730 | 50.1% | Core ops live on `/cockpit` + `/api/cockpit/events`; gated on `#66` visual parity & Cohort 2/3/6 sign-off |
| Wave C (Unported Cohort 4–5 + final shell cutover) | 8 | 13,265 | 48.4% | Still exclusively served via `/` (`WEB_HTML`); delete last after Cohorts 4–6 |
| **Total** | **21** | **27,395** | **100.0%** | **0 dead files; 100% mapped to routes, asset specs, and waves** |
