> [!NOTE]
> **RETIRED / SUPERSEDED (2026-12-07):** Invalidated by commit `508406ab` (UI nuke — removal of all frozen `crates/kiln-web-service/src/*.js` and browser console surfaces). Superseded by Kiln's headless Lattice workflows (`workflows/*.ncl`) + Aspen/Molten control-plane architecture. See `RETIREMENT.md`.

## Why

`crates/kiln-web-service` has grown into a ~184K LOC monolith (156.8K LOC Rust across 45+ modules and tests, plus 27,344 LOC of frozen vanilla JS in `crates/kiln-web-service/src/*.js`). Every change to code review, Cairn workspace authoring, or console rendering incurs full monolith recompiles, while the frozen vanilla-JS frontend duplicates client state and blocks `#67`/`#68` (Rats/Meteorite WASM over `kiln-ui-core`). Meanwhile, `crates/kiln-forge-shell` consolidates secret handling for `github` and `gitea`, but `radicle` and `tangled` adapters still carry diverging shell plumbing.

## What Changes

- Decompose `crates/kiln-web-service` into three focused domain crates while preserving thin compatibility wiring in `kiln-console-bff`:
  - `crates/kiln-review-service`: owns code-review delivery, agent votes, patchgate receipts, preview bindings, and review rollups (`code_review/`, `reviews.rs`, `preview/`, `rollups.rs`).
  - `crates/kiln-cairn-service`: owns Cairn lifecycle authoring, workspace views, implementation campaigns, lattice authoring/drafts, and work/inbox delivery (`cairn_authoring.rs`, `cairn_workspace.rs`, `implementation_campaign/`, `lattice_authoring.rs`, `lattice_drafts.rs`, `work.rs`).
  - `crates/kiln-console-bff`: thin Backend-for-Frontend shell serving typed JSON/SSE projections, `/v1/watch` delta relays, operator auth/access checks, and static Rats/Meteorite WASM assets over `kiln-http-shell`.
- Complete the `#67`/`#68` Rats/Meteorite WASM frontend across all 6 cohorts of `docs/console-port-inventory.md` backed by pure `no_std + alloc` `kiln-ui-core` (`WorkspaceState::reduce` + `WorkspaceFrame`) and incremental `/v1/watch` / `/api/events` SSE deltas, then delete all 27,344 LOC of frozen `crates/kiln-web-service/src/*.js`.
- Finish unifying forge adapter shells (`kiln-adapter-github`, `kiln-adapter-gitea`, `kiln-adapter-radicle`, `kiln-adapter-tangled`) onto shared `crates/kiln-forge-shell` primitives (`SecretReference`, `ResolvedSecret`, constant-time verification, bounded HTTP/process helpers).

## Impact

- **Crates**: `crates/kiln-review-service`, `crates/kiln-cairn-service`, `crates/kiln-console-bff`, `crates/kiln-web-service` (decommissioned/shimmed), `crates/kiln-ui-core`, `crates/kiln-forge-shell`, `crates/kiln-adapter-{github,gitea,radicle,tangled}`, `Cargo.toml` workspace members.
- **Core/Shell boundary**: `kiln-core` and `kiln-ui-core` remain 100% pure `no_std + alloc` with zero DOM, I/O, or forge dependencies; no mirrored CI model enters frontend state.
- **Vanilla-JS retirement**: All 27,344 LOC of `crates/kiln-web-service/src/*.js` are retired only after cohort-by-cohort parity (`#66`/`#68` gates + `console-port-inventory.json`) passes.
- **Testing**: Per-crate unit/integration test suites (`kiln-review-service`, `kiln-cairn-service`, `kiln-console-bff`), `kiln-ui-core` WASM build + reducer parity tests, `kiln-forge-shell` conformance across all four forge adapters, and `live-console-ui` / Bombadil parity checks.
