## Phase 1: Decompose `kiln-web-service` into Domain Crates

- [ ] [serial] Extract `crates/kiln-review-service` (`code_review`, `reviews`, `preview`, `reports`, `rollups`) with clean crate boundaries and `cargo test -p kiln-review-service`. r[kiln.console.retire_js.crate_split]
- [ ] [parallel] Extract `crates/kiln-cairn-service` (`cairn_authoring`, `cairn_workspace`, `implementation_campaign`, `lattice_authoring`, `work`) preserving canonical campaign admission and `cargo test -p kiln-cairn-service`. r[kiln.console.retire_js.crate_split]
- [ ] [serial] Extract `crates/kiln-console-bff` as a thin BFF over `kiln-http-shell` async mode routing `/v1/watch` / `/api/events` SSE deltas and domain service traits. r[kiln.console.retire_js.crate_split] r[kiln.console.retire_js.wasm_watch]

## Phase 2: Complete Rats/Meteorite WASM & Retire Frozen Vanilla JS

- [ ] [serial] Complete Rats/Meteorite (`#67`/`#68`) WASM event/SSE bridge over `kiln-ui-core` (`WorkspaceState::reduce`, `WorkspaceFrame`, `/v1/watch` delta stream) covering all 6 cohorts of `docs/console-port-inventory.md`. r[kiln.console.retire_js.wasm_watch] r[kiln.console.retire_js.cohort_parity]
- [ ] [serial] Verify `#66` capture parity and Bombadil smoke across cohorts 1–6, then delete all 27,344 LOC of frozen `crates/kiln-web-service/src/*.js` and update `console-port-inventory.json`. r[kiln.console.retire_js.cohort_parity] r[kiln.console.retire_js.zero_js]

## Phase 3: Unify Forge Adapter Shells & Final Verification

- [ ] [parallel] Unify `kiln-adapter-github`, `kiln-adapter-gitea`, `kiln-adapter-radicle`, and `kiln-adapter-tangled` onto shared `crates/kiln-forge-shell` secret/HMAC/bounded-HTTP helpers without adding forge imports to `kiln-core`. r[kiln.console.retire_js.forge_shell]
- [ ] [serial] Verify zero `*.js` console files remain under `crates/kiln-web-service/src/` (or `crates/kiln-console-bff`), `kiln-ui-core` builds for `wasm32-unknown-unknown` `#![no_std]`, and `cargo test --workspace` plus `-p kiln-adapter-tangled` pass. r[kiln.console.retire_js.zero_js] r[kiln.console.retire_js.forge_shell]
