## Context

Kiln's UI retirement removed embedded JS/HTML console surfaces, yet leftover Cairn changes, unreferenced Rio terminal code, `tools/cockpit-visual-audit`, and Cockpit WASM hooks in `hot_ship.rs` and `workflows/kiln-hot-ship.ncl` remain. Meanwhile, `crates/kiln-conformance/tests/repo_invariants.rs` only inspects top-level files in `<member>/src/` and does not catch orphan crates like `crates/kiln-rio-terminal` omitted from `[workspace].members`.

## Decisions

- **Upstream Cairn Rising-Tide Fix Before Archival**: Fix the `generated_agent_workflow_policy` schema/export discrepancy upstream in `OnixResearch/cairn` and regenerate `cairn-policy/generated/cairn-policy.json` (Nickel/Rust, zero Python/POSIX) so `cairn validate --root .` and `cairn archive` execute natively without manual directory surgery.
- **Explicit Retirement of Invalidated UI Changes**: Retire `adopt-cockpit-gui-weft-and-rats` and `decompose-web-service-and-retire-js` using Cairn's lifecycle/archive mechanism with a clear supersession note referencing the headless Lattice (`workflows/*.ncl`) + Aspen/Molten control plane—never silently deleting specs without trace.
- **Headless Lattice Hot-Ship & Aspen/Molten Continuity**: After removing `cockpit-wasm` and `tools/cockpit-visual-audit` from `crates/kiln-cli/src/ops_tools/hot_ship.rs` and `workflows/kiln-hot-ship.ncl`, the remaining `web-service` and `fleet` hot-ship stages MUST run headless health/doctor checks via pure Nushell + `lattice import` over Aspen/Molten-managed hosts.
- **Recursive Asset Ratchet & Exact Crate Membership Guard**:
  - `zero_embedded_web_ui_assets_ratchet` in `crates/kiln-conformance/tests/repo_invariants.rs` MUST recursively walk every directory beneath `<member>/src/` (reusing a bounded recursive file collector) so nested `.js`, `.css`, or `.html` files fail conformance.
  - A new `workspace_crates_match_members` invariant in `crates/kiln-conformance/tests/repo_invariants.rs` MUST enumerate all subdirectories of `crates/` and assert exact equality with `[workspace].members` entries prefixed with `crates/` (rejecting orphan crates like `crates/kiln-rio-terminal`), paired with a negative unit test.
