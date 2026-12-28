## Why

Kiln has pivoted to a headless control-plane architecture orchestrated by typed Lattice workflows (`workflows/*.ncl`) over Aspen/Molten hosts, CLI, and authenticated JSON/SSE APIs, yet `.cairn/changes/` and the workspace still carry stale change packages and dead UI artifacts:
- Five code-complete Buildbot-parity Cairn changes (`stream-exact-build-discovery`, `qualify-distributed-nix-realization`, `retain-terminal-attribute-roots`, `fence-trusted-workflow-effects`, `qualify-forge-ci-projections`) remain unarchived in `.cairn/changes/` with all tasks marked `[x]`, cluttering active readiness views.
- Two invalidated UI-migration changes (`adopt-cockpit-gui-weft-and-rats`, `decompose-web-service-and-retire-js`) still sit open in `.cairn/changes/`, while dead UI-nuke ghosts remain on disk (`tools/cockpit-visual-audit`, orphan crate `crates/kiln-rio-terminal`, `vendor/rio` in `Cargo.toml` `exclude`, and stale Cockpit WASM staging in `crates/kiln-cli/src/ops_tools/hot_ship.rs` and `workflows/kiln-hot-ship.ncl`).
- `crates/kiln-conformance/tests/repo_invariants.rs` checks `zero_embedded_web_ui_assets_ratchet` with a shallow single-directory `fs::read_dir(&src_dir)` that misses nested subdirectories, and lacks an orphan-crate invariant enforcing `crates/* == workspace.members`.
- Additionally, `cairn validate --root .` currently fails on `cairn-policy/generated/cairn-policy.json` (`policy has invalid field generated_agent_workflow_policy`), which must be resolved upstream per the Cross-Repo Rising-Tide Mandate so `cairn archive` and `cairn validate` succeed cleanly.

## What Changes

- Archive the 5 code-complete Buildbot-parity Cairn changes (`stream-exact-build-discovery`, `qualify-distributed-nix-realization`, `retain-terminal-attribute-roots`, `fence-trusted-workflow-effects`, `qualify-forge-ci-projections`) into `.cairn/archive/` and merge their specification deltas into `.cairn/specs/`.
- Retire the 2 invalidated UI Cairn changes (`adopt-cockpit-gui-weft-and-rats`, `decompose-web-service-and-retire-js`) with explicit retirement/supersession records pointing to Kiln's headless Lattice + Aspen/Molten architecture.
- Remove all remaining UI-nuke ghosts: delete `tools/cockpit-visual-audit`, orphan crate `crates/kiln-rio-terminal`, and `vendor/rio` (removing `"vendor/rio"` from `Cargo.toml` `exclude`), strip Cockpit WASM staging (`stage_cockpit_wasm`, `cockpit-wasm`, `--cockpit-dir`, `kiln_cockpit_gui.*`, `cockpit-visual-audit` hooks) from `crates/kiln-cli/src/ops_tools/hot_ship.rs`, and remove the `visual-audit-10-pages` stage from `workflows/kiln-hot-ship.ncl` (re-verifying `lattice import`).
- Harden `crates/kiln-conformance/tests/repo_invariants.rs`: convert `zero_embedded_web_ui_assets_ratchet` to recursive directory traversal across all subdirectories of `<member>/src/` with a negative test, and add an orphan-crate guard enforcing `crates/* == workspace.members` with a negative test.
- Apply the Cross-Repo Rising-Tide Mandate: fix the upstream `cairn` / `cairn-policy` schema mismatch (`generated_agent_workflow_policy`) in `OnixResearch/cairn` (and regenerate `cairn-policy/generated/cairn-policy.json`) instead of bypassing `cairn archive` / `cairn validate`, and verify headless hot-ship / gate flows via Lattice (`workflows/kiln-hot-ship.ncl`, `workflows/kiln-wave-gate.ncl`) across Aspen/Molten hosts with zero Python or POSIX.

## Impact

Paths & Crates: `.cairn/changes/`, `.cairn/archive/`, `.cairn/specs/`, `cairn-policy/`, `Cargo.toml`, `tools/cockpit-visual-audit`, `crates/kiln-rio-terminal`, `vendor/rio`, `crates/kiln-cli/src/ops_tools/hot_ship.rs`, `workflows/kiln-hot-ship.ncl`, `crates/kiln-conformance/tests/repo_invariants.rs`.
