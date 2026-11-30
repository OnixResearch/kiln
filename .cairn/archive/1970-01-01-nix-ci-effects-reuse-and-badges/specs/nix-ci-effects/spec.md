# Nix CI Effects, Reuse & SVG Badges Specification Delta

## Purpose

Establish a default-branch-pinned `.kiln/ci.ncl` policy schema and pure `no_std + alloc` Nix CI planner (`effects` DAG, named Kiln claim locks, unchanged-effect `.drv` skipping, cross-commit `.drv` reuse, latest-branch GC roots, and `trusted_associations` PR gating), backed by an imperative reuse/GC-root shell in `kiln-nix-build` and pure Rust SSR SVG status badges in `kiln-web-service`.

## ADDED Requirements

### Requirement: Default-branch-pinned Nickel CI policy uses quantity-contracts

r[kiln.sup.nixci.policy_schema] `config/ci-policy.ncl` MUST define typed Nickel contracts backed by `quantity-contracts` for `.kiln/ci.ncl` (`default_branch`, `trusted_associations`, `effects` with named locks and timeouts, and `gc_roots`).

#### Scenario: Policy evaluation rejects PR-branch policy overrides

r[kiln.sup.nixci.default_branch_pin]
- GIVEN a pull request modifying `.kiln/ci.ncl` on the PR head revision
- WHEN Kiln admits CI evaluation for that PR candidate
- THEN Kiln loads policy solely from `default_branch` and fails closed if any caller attempts admission with a non-default-branch policy source

### Requirement: Pure no_std Nix CI planner handles DAGs, locks, .drv reuse, GC roots, and PR trust

r[kiln.sup.nixci.nostd_planner] `crates/kiln-core/src/nix_ci.rs` MUST compile under `#![no_std]` + `alloc` with zero filesystem, clock, network, or Nix subprocess dependencies.

#### Scenario: Effects DAG validation rejects cycles and orders dependency waves

r[kiln.sup.nixci.effects_dag]
- GIVEN an effects graph where `deploy` depends on `build` and `build` depends on `deploy` (or references an undefined effect)
- WHEN `nix_ci` plans the effect waves
- THEN planning rejects the graph with a typed cycle/missing-dependency error without emitting runnable waves

#### Scenario: Named effect locks map deterministically to Kiln claim scopes

r[kiln.sup.nixci.named_locks]
- GIVEN an effect in `onixresearch/kiln` declaring `lock = "prod-deploy"`
- WHEN `nix_ci` emits the execution plan
- THEN the plan requires acquiring a Kiln claim on scope `"onixresearch/kiln ci-lock:prod-deploy"` before running the effect

#### Scenario: Unchanged .drv skips and cross-commit identical .drv reuses cached outputs

r[kiln.sup.nixci.drv_skip_reuse]
- GIVEN effect `A` resolves to the exact `.drv` hash already active on the baseline branch and effect `B` resolves to a `.drv` hash present in the verified cross-commit cache
- WHEN `nix_ci` plans actions for a new commit
- THEN effect `A` is planned as `SkipUnchanged` and effect `B` is planned as `ReuseCachedDrv`

#### Scenario: Latest-branch GC-root planner retains latest branch roots and prunes superseded commits

r[kiln.sup.nixci.gc_root_plan]
- GIVEN branch `"main"` moving from commit `c1` to verified commit `c2` with `keep_latest_branches = true`
- WHEN `nix_ci` computes the `GcRootPlan`
- THEN `c2` is scheduled to be pinned under `"main"` and `c1` is marked for pruning once `c2` is atomically linked

#### Scenario: Untrusted PR contributors cannot execute restricted effects

r[kiln.sup.nixci.trusted_associations]
- GIVEN a pull request opened by a contributor whose association is outside `trusted_associations`
- WHEN `nix_ci` evaluates effect admission without explicit maintainer approval
- THEN restricted effects are denied while untrusted build-only checks follow configured bounds

### Requirement: Imperative shell executes cross-commit .drv reuse and atomic latest-branch GC roots

r[kiln.sup.nixci.shell_reuse_gcroots] `crates/kiln-nix-build/src/reuse.rs` MUST verify cached store paths before honoring `ReuseCachedDrv` (falling back to rebuild if missing) and update per-branch GC-root symlinks atomically before pruning superseded roots.

### Requirement: Pure Rust SSR SVG badges render status with zero JavaScript edits

r[kiln.sup.nixci.svg_badges] `crates/kiln-web-service/src/badges.rs` MUST serve `GET /badges/{owner}/{repo}.svg` (supporting optional `?branch=`) as escaped `image/svg+xml` directly from Rust without calling external tools.

#### Scenario: Vanilla JS freeze is strictly preserved

r[kiln.sup.nixci.no_js_edits]
- GIVEN the frozen frontend rule on `crates/kiln-web-service/src/*.js`
- WHEN the SVG badge endpoint is implemented and verified
- THEN zero `.js` files in `crates/kiln-web-service/src/` are added or modified
