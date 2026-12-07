# Prune Cairn And UI Ghosts Specification Delta

## Purpose

Eliminate stale Cairn change debt and leftover Cockpit/Rio UI ghosts from the headless Lattice + Aspen/Molten repository, while hardening conformance ratchets in `crates/kiln-conformance/tests/repo_invariants.rs` so nested web UI assets and orphan crates can never silently re-enter the tree.

## ADDED Requirements

### Requirement: Archive code-complete Buildbot-parity Cairn changes via validated Cairn tooling

r[kiln.cairn.archive_buildbot_parity] The 5 code-complete Buildbot-parity Cairn changes (`stream-exact-build-discovery`, `qualify-distributed-nix-realization`, `retain-terminal-attribute-roots`, `fence-trusted-workflow-effects`, `qualify-forge-ci-projections`) MUST be archived into `.cairn/archive/` with their delta specs merged into `.cairn/specs/`, after fixing any upstream `cairn` / `cairn-policy` schema mismatch (`generated_agent_workflow_policy`) in `OnixResearch/cairn` per the Cross-Repo Rising-Tide Mandate so `cairn validate --root .` succeeds.

#### Scenario: Buildbot-parity changes archive cleanly and validate

r[kiln.cairn.archive_buildbot_parity.scenario]
- GIVEN the 5 completed Buildbot-parity changes in `.cairn/changes/` and the regenerated `cairn-policy/generated/cairn-policy.json`
- WHEN `cairn archive` and `cairn validate --root .` execute
- THEN all 5 changes MUST reside in `.cairn/archive/`, their requirements MUST exist in `.cairn/specs/`, and `cairn validate --root .` MUST exit 0

### Requirement: Retire invalidated UI Cairn changes

r[kiln.cairn.retire_invalidated_ui] The 2 invalidated UI changes (`adopt-cockpit-gui-weft-and-rats`, `decompose-web-service-and-retire-js`) MUST be retired from active `.cairn/changes/` with explicit retirement/supersession records documenting replacement by headless Lattice workflows (`workflows/*.ncl`) and Aspen/Molten distributed control-plane surfaces.

#### Scenario: Invalidated UI changes no longer block active change readiness

r[kiln.cairn.retire_invalidated_ui.scenario]
- GIVEN `adopt-cockpit-gui-weft-and-rats` and `decompose-web-service-and-retire-js` in `.cairn/changes/`
- WHEN `cairn change list --root .` runs after retirement
- THEN neither invalidated UI change MUST appear as an active open change in `.cairn/changes/`, and their retirement records MUST cite supersession by the headless Lattice + Aspen/Molten architecture

### Requirement: Remove all Cockpit and Rio UI-nuke ghosts

r[kiln.hygiene.remove_ui_ghosts] `tools/cockpit-visual-audit`, `crates/kiln-rio-terminal`, and `vendor/rio` (including its `Cargo.toml` `workspace.exclude` entry) MUST be deleted; `crates/kiln-cli/src/ops_tools/hot_ship.rs` MUST remove all `cockpit-wasm`, `DEFAULT_COCKPIT_DIR`, `--cockpit-dir`, `stage_cockpit_wasm`, `kiln_cockpit_gui.*`, and `cockpit-visual-audit` references; and `workflows/kiln-hot-ship.ncl` MUST remove the `visual-audit-10-pages` stage and pass `lattice import` using pure Nushell/Nickel (zero Python/POSIX) targeting Aspen/Molten-managed services (`web-service`, `fleet`).

#### Scenario: Headless hot-ship builds and Lattice workflow imports with zero UI ghosts

r[kiln.hygiene.remove_ui_ghosts.scenario]
- GIVEN the cleaned workspace without `tools/cockpit-visual-audit`, `crates/kiln-rio-terminal`, or `vendor/rio`
- WHEN `lattice import workflows/kiln-hot-ship.ncl` and `cargo test --locked -p kiln-cli` run
- THEN both MUST succeed with zero references to `cockpit-wasm`, `kiln-cockpit-gui`, `cockpit-visual-audit`, or `kiln-rio-terminal`

### Requirement: Recursive embedded web UI asset ratchet

r[kiln.invariants.recursive_ui_ratchet] `zero_embedded_web_ui_assets_ratchet` in `crates/kiln-conformance/tests/repo_invariants.rs` MUST recursively traverse every subdirectory beneath each workspace member's `src/` directory and fail if any `.js`, `.css`, or `.html` file is present, paired with a negative self-test proving nested subdirectory assets are caught.

#### Scenario: Nested web UI asset inside subdirectory is rejected

r[kiln.invariants.recursive_ui_ratchet.scenario]
- GIVEN a test fixture containing `crates/example/src/nested/sub/app.js` (or `.css` / `.html`)
- WHEN the recursive embedded web UI asset check runs
- THEN it MUST return an error naming the nested asset path, whereas single-level directory traversal would have missed it

### Requirement: Orphan-crate workspace membership guard

r[kiln.invariants.orphan_crate_guard] `crates/kiln-conformance/tests/repo_invariants.rs` MUST enforce `crates/* == workspace.members` (every crate directory under `crates/` MUST appear in `[workspace].members`, and every `crates/*` entry in `[workspace].members` MUST exist as a directory under `crates/`), paired with a negative self-test proving an unreferenced orphan crate directory under `crates/` is rejected.

#### Scenario: Orphan crate directory under crates/ fails conformance

r[kiln.invariants.orphan_crate_guard.scenario]
- GIVEN a workspace `Cargo.toml` member list and a `crates/` directory containing an unlisted orphan crate such as `crates/kiln-rio-terminal`
- WHEN the orphan-crate invariant check executes
- THEN it MUST fail with a diagnostic naming the unlisted crate directory
