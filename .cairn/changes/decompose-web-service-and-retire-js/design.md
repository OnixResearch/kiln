## Domain Service Crate Boundaries

`crates/kiln-web-service` is split along clean domain ownership boundaries so no extracted crate imports another extracted crate's internal persistence or routes:

1. **`crates/kiln-review-service`**:
   - Extracts `code_review/` (`delivery`, votes, comments), `reviews.rs`, `preview/`, `reports.rs`, `rollups.rs`, and `execution_artifacts.rs`.
   - Exposes pure-core-backed review & preview service traits and typed DTOs consumed by `kiln-console-bff` and CLI/MCP callers.
2. **`crates/kiln-cairn-service`**:
   - Extracts `cairn_authoring.rs`, `cairn_workspace.rs`, `cobs.rs`, `campaign_controls.rs`, `implementation_campaign/`, `lattice_authoring.rs`, `lattice_drafts.rs`, `work.rs`, and `monorepo.rs`.
   - Preserves canonical campaign authority: `kiln-console-bff` proxies read/intent commands without duplicating admission rules.
3. **`crates/kiln-console-bff`**:
   - Replaces `server.rs`, `cockpit.rs`, `fleet.rs`, `swarm_view.rs`, `telemetry.rs`, `snapshot.rs`, and `access.rs` as a thin BFF running on `kiln-http-shell` async mode (`tokio` + `hyper` + `WatchHub`).
   - Serves typed read projections, `/v1/watch` + `/api/events` SSE delta frames, operator command admission forwarding, and the compiled Rats/Meteorite WASM bundle.

## Cohort-Gated Retirement of Frozen Vanilla JS (27,344 LOC)

- **WASM Client over `kiln-ui-core`**:
  - The `#67`/`#68` Rats/Meteorite WASM shell feeds DOM/keyboard/resize events and `/v1/watch` / `/api/events` `WatchEvent` deltas into `kiln_ui_core::WorkspaceState::reduce`, applies returned `UiEffect`s (fetch/SSE subscribe, clipboard, navigation), and renders `WorkspaceFrame` using the authoritative CSS tokens, SVG paths, and font stacks from `docs/console-port-inventory.md`.
  - No CI domain logic or authoritative state machine is duplicated in WASM; `kiln-ui-core` keeps `SafetyTier`, `FreshnessGuard`, and `BatchReceiptLedger`.
- **Cohort Retirement Gate**:
  - Each of the 6 cohorts in `docs/console-port-inventory.json` (`1: Runs/Guide/Factory`, `2: Work/Cairn/Fleet`, `3: Code Review`, `4: Projects/Source`, `5: Workers`, `6: Receipts/Feeds/Admin`) must pass `#66` visual parity and Bombadil smoke before its corresponding `crates/kiln-web-service/src/*.js` module (`web.js`, `work*.js`, `cairn.js`, `fleet.js`, `code-review.js`, `source.js`, `project.js`, `workers.js`, `receipts.js`, `runbooks.js`, `inventory.js`, `preview-review.js`, `ui.js`) is removed.
  - Once all 6 cohorts pass, `crates/kiln-web-service/src/*.js` is removed cleanly (`0` remaining vanilla-JS console files) and `console-port-inventory.json` updates to `rats-meteorite-wasm` asset checks.

## Forge Adapter Shell Unification (`kiln-forge-shell`)

- Extend `crates/kiln-forge-shell` with shared bounded HTTP client / webhook signature / pagination / secret-resolution primitives (`SecretReference`, `ResolvedSecret`, constant-time BLAKE3/HMAC verification, `admit_secret_reference`).
- Migrate `kiln-adapter-radicle` and `kiln-adapter-tangled` (even while `kiln-adapter-tangled` stays excluded from default-members in `Cargo.toml`) alongside `kiln-adapter-github` and `kiln-adapter-gitea` to delegate secret resolution, header redaction, and bounded transport checks to `kiln-forge-shell`, eliminating duplicated forge shell code while keeping all four adapters behind `kiln-provider-api` ports and out of `kiln-core`.
