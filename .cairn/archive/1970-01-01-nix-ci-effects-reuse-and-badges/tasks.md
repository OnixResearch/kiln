## Phase 1: Nickel CI Policy Schema & Pure Core Planner

- [x] [serial] Create `config/ci-policy.ncl` using `vendor/quantity-contracts/contracts/quantity.ncl` contracts to validate `.kiln/ci.ncl` (`version`, `default_branch`, `trusted_associations`, `effects`, `gc_roots`) and export a fixture evaluation test. r[kiln.sup.nixci.policy_schema] r[kiln.sup.nixci.default_branch_pin]
- [x] [serial] Create `crates/kiln-core/src/nix_ci.rs` (`#![no_std]` + `alloc`, exported from `crates/kiln-core/src/lib.rs`) implementing effects DAG validation/cycle rejection, named lock -> Kiln claim scope mapping, unchanged-effect `.drv` skip, cross-commit `.drv` reuse planning, latest-branch GC-root planning, and `trusted_associations` PR gating. r[kiln.sup.nixci.nostd_planner] r[kiln.sup.nixci.effects_dag] r[kiln.sup.nixci.named_locks] r[kiln.sup.nixci.drv_skip_reuse] r[kiln.sup.nixci.gc_root_plan] r[kiln.sup.nixci.trusted_associations]

## Phase 2: Reuse Cache, Atomic GC Roots & SSR SVG Badges

- [x] [parallel] Implement cross-commit `.drv` reuse cache lookup/validation and atomic symlink GC-root pinning in `crates/kiln-nix-build/src/reuse.rs` (exported in `crates/kiln-nix-build/src/lib.rs`). r[kiln.sup.nixci.shell_reuse_gcroots]
- [x] [parallel] Implement pure Rust SSR SVG badge renderer `GET /badges/{owner}/{repo}.svg` (with optional `?branch=`) in `crates/kiln-web-service/src/badges.rs` and route it in `crates/kiln-web-service/src/server.rs` with zero edits to any `.js` file. r[kiln.sup.nixci.svg_badges] r[kiln.sup.nixci.no_js_edits]

## Phase 3: Verification & Negative Tests

- [x] [serial] Add positive and negative `no_std` unit tests in `crates/kiln-core/src/nix_ci.rs` (or `nix_ci_tests.rs`) covering cyclic effects DAGs, PR-branch `.kiln/ci.ncl` rejection, untrusted PR contributor refusal, unchanged `.drv` skip vs reuse, named lock claim scopes, and GC-root pruning plans. r[kiln.sup.nixci.default_branch_pin] r[kiln.sup.nixci.effects_dag] r[kiln.sup.nixci.drv_skip_reuse] r[kiln.sup.nixci.trusted_associations]
- [x] [serial] Add shell integration tests in `crates/kiln-nix-build` (missing-store-path reuse fallback, atomic GC-root swap) and `crates/kiln-web-service` (valid XML SVG output, `?branch=` filtering, XML escaping, `git/jj diff` confirming zero `.js` modifications). r[kiln.sup.nixci.shell_reuse_gcroots] r[kiln.sup.nixci.svg_badges] r[kiln.sup.nixci.no_js_edits]
