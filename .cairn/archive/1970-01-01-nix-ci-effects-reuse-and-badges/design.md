## Core / Shell Split

`crates/kiln-core/src/nix_ci.rs` MUST remain `#![no_std]` + `alloc` with zero filesystem, clock, network, or `nix` subprocess imports. Shells (`crates/kiln-nix-build`, `crates/kiln-web-service`) fetch `.kiln/ci.ncl` exclusively from the default branch, evaluate `.drv` hashes, execute reuse/GC-root symlink operations, and render HTTP responses.

## 1. Default-Branch-Pinned Nickel Schema (`config/ci-policy.ncl`)

- **Contracts**: Uses `vendor/quantity-contracts/contracts/quantity.ncl` (`Quantity.QuantityValue`) following `config/fleet.ncl` patterns (`PositiveMilliseconds` / `PositiveSeconds`, `PositiveCount`, bounded retention windows, non-empty identifiers).
- **Schema Fields for `.kiln/ci.ncl`**:
  - `version`: `"kiln.ci-policy.v1"`
  - `default_branch`: non-empty branch ref from which policy is always loaded (PR branch edits to `.kiln/ci.ncl` are ignored for authorization/effects admission).
  - `trusted_associations`: list of permitted PR contributor association roles (e.g. `Owner`, `Member`, `Collaborator`, explicit allowlisted actors) required to trigger `effects` on untrusted PRs.
  - `effects`: map/list of named effects `{ name, drv_attr, depends_on, lock?, timeout_ms, run_on_pr, allow_reuse }`, bounded by `MAX_CI_EFFECTS = 128` and `MAX_EFFECT_DEPS = 32`.
  - `gc_roots`: `{ keep_latest_branches: bool, retention_ms: PositiveMilliseconds, max_roots_per_repo: usize }`.

## 2. Pure Nix CI Planner (`crates/kiln-core/src/nix_ci.rs`)

- **Effects DAG & Cycle Rejection**:
  - Validates `effects` dependencies with `MAX_CI_EFFECTS` / `MAX_EFFECT_DEPS` bounds, rejects unknown dependencies and dependency cycles deterministically, and outputs topologically ordered execution waves.
- **Named Locks -> Kiln Claims**:
  - Each effect declaring `lock = "<name>"` produces a deterministic `ClaimIntent` with scope `"<owner>/<repo> ci-lock:<name>"` (never acquiring OS locks directly), preventing concurrent deployment/mutation effects on the same target.
- **Unchanged-Effect Skip & Cross-Commit `.drv` Reuse**:
  - Given `(effect_name, resolved_drv_path, prior_commit_drv_map, materialized_cache_index)`:
    - If `resolved_drv_path` matches the baseline branch's unchanged `.drv` for an unchanged effect, plans `EffectAction::SkipUnchanged`.
    - Else if `allow_reuse` is true and another commit already produced a verified output for the exact `.drv` hash (`drv_digest`), plans `EffectAction::ReuseCachedDrv`.
    - Else plans `EffectAction::BuildAndRun`.
- **PR Contributor `trusted_associations` Admission**:
  - Evaluates `(is_pull_request, author_association, author_login, policy.trusted_associations, policy_source_branch)`.
  - Refuses execution of effects when `policy_source_branch != default_branch` (defense-in-depth) or when an unprivileged PR author (`None`, `FirstTimeContributor`, `Contributor` outside `trusted_associations`) attempts to trigger restricted effects without explicit maintainer approval.
- **Latest-Branch GC-Root Plan**:
  - Computes exact add/keep/prune `GcRootPlan` entries pinning only the latest verified realization per tracked branch (bounded by `max_roots_per_repo`), ensuring stale intermediate commits are marked prunable.

## 3. Imperative Reuse Cache & Atomic GC Roots (`crates/kiln-nix-build/src/reuse.rs`)

- **Cross-Commit `.drv` Reuse Cache**:
  - Indexes verified `(drv_path_hash, output_paths, candidate_id, recorded_at)` entries in bounded local store metadata; verifies store path existence (`nix path-info` / local store check) before honoring a `ReuseCachedDrv` plan and falls back cleanly to rebuild if store paths were garbage-collected.
- **Atomic Latest-Branch GC-Root Pinning**:
  - Updates `/nix/var/nix/gcroots/per-user/.../kiln/<owner>/<repo>/<branch>` via staging symlink + atomic `rename(2)` (`std::fs` / `nix-store --add-root`) so concurrent Nix garbage collection never observes a missing or torn root, then removes superseded commit roots identified by `GcRootPlan`.

## 4. Pure Rust SSR SVG Badges (`crates/kiln-web-service/src/badges.rs`)

- **Endpoint**: `GET /badges/{owner}/{repo}.svg` with optional `?branch=<name>` query parameter (defaults to repository `default_branch`).
- **Implementation**:
  - Pure Rust SVG string builder in `crates/kiln-web-service/src/badges.rs` wired into `crates/kiln-web-service/src/server.rs` and `lib.rs` (zero `.js` file modifications).
  - Maps latest candidate gate/CI status (`Passing`, `Failing`, `Running`, `Unknown`) to deterministic accessible colors, escaped label/status text (preventing SVG/XML injection from `owner`/`repo`/`branch`), `Content-Type: image/svg+xml; charset=utf-8`, `Cache-Control: no-cache, max-age=60`, and `X-Content-Type-Options: nosniff`.
