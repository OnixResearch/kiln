# Console Migration, Web-Service Decomposition, and JS Retirement Specification Delta

## Purpose

Decompose the `kiln-web-service` monolith into focused domain service crates (`kiln-review-service`, `kiln-cairn-service`, `kiln-console-bff`), retire all 27,344 LOC of frozen `crates/kiln-web-service/src/*.js` behind the `#67`/`#68` Rats/Meteorite WASM shell over `kiln-ui-core` + `/v1/watch` SSE deltas, and finish unifying forge adapter shells onto `kiln-forge-shell`.

## ADDED Requirements

### Requirement: Monolith web service splits into acyclic domain service crates and thin BFF

r[kiln.console.retire_js.crate_split] The `crates/kiln-web-service` application logic MUST be decomposed into `kiln-review-service`, `kiln-cairn-service`, and `kiln-console-bff` with acyclic dependencies and zero CI domain policy reimplemented inside `kiln-console-bff`.

#### Scenario: Review and Cairn services compile and pass tests independently of the BFF

r[kiln.console.retire_js.crate_isolation]
- GIVEN `kiln-review-service` and `kiln-cairn-service` are workspace members
- WHEN `cargo test -p kiln-review-service` and `cargo test -p kiln-cairn-service` execute
- THEN both crates build and pass their domain suites without depending on `kiln-console-bff` or browser assets

### Requirement: Rats/Meteorite WASM client drives kiln-ui-core from /v1/watch SSE deltas

r[kiln.console.retire_js.wasm_watch] The `#67`/`#68` Rats/Meteorite WASM client MUST feed user input events and `/v1/watch` / `/api/events` SSE deltas into pure `no_std + alloc` `kiln-ui-core` (`WorkspaceState::reduce`) and render `WorkspaceFrame` without duplicating CI authority or domain models in browser state.

#### Scenario: Cohort parity gates validate WASM replacement before retiring JS modules

r[kiln.console.retire_js.cohort_parity]
- GIVEN a route cohort defined in `docs/console-port-inventory.json`
- WHEN the cohort passes WASM parity (`#66` visual/interaction equivalence and `kiln-ui-core` safety guard checks)
- THEN `kiln-console-bff` serves the Rats/Meteorite WASM shell for that cohort while preserving route identities, CSS tokens, keyboard focus, and `FreshnessGuard` stale/unknown states

### Requirement: All 27,344 LOC of frozen vanilla JS are retired cleanly

r[kiln.console.retire_js.zero_js] Once all six cohorts pass parity verification, all 27,344 LOC of frozen `crates/kiln-web-service/src/*.js` MUST be removed so zero legacy vanilla-JS frontend modules are bundled or served by the console.

#### Scenario: Console binary contains zero legacy vanilla-JS bundle references

r[kiln.console.retire_js.zero_js_verified]
- GIVEN all six console cohorts have passed parity gates
- WHEN the workspace console build and `console-port-inventory` check run
- THEN zero `crates/kiln-web-service/src/*.js` files remain in the repository and all console routes render through the Rats/Meteorite WASM bundle

### Requirement: Forge adapter shells unify on kiln-forge-shell

r[kiln.console.retire_js.forge_shell] `kiln-adapter-github`, `kiln-adapter-gitea`, `kiln-adapter-radicle`, and `kiln-adapter-tangled` MUST delegate secret resolution (`SecretReference` / `ResolvedSecret`), constant-time verification, and bounded forge transport helpers to `kiln-forge-shell`, keeping all forge types behind `kiln-provider-api` and out of `kiln-core`.

#### Scenario: All four forge adapters reject malformed SecretReference identically via kiln-forge-shell

r[kiln.console.retire_js.forge_shell_reject]
- GIVEN any of `github`, `gitea`, `radicle`, or `tangled` receives a non-absolute `program_path` or invalid `program_blake3` in `SecretReference`
- WHEN the adapter validates credentials before spawning a process
- THEN `kiln-forge-shell::admit_secret_reference` fails closed with `{prefix}_secret_program` before any external command or network effect runs
