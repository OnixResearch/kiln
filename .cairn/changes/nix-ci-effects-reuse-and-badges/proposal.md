## Why

Kiln's Nix CI pipeline currently evaluates and executes builds per candidate without a typed default-branch-pinned effect policy, PR contributor trust gate, cross-commit `.drv` reuse planner, or atomic branch GC-root management. Without default-branch policy pinning and `trusted_associations` gating, untrusted PR branches can alter side-effecting deploy/publish jobs; without `.drv`-hash reuse and unchanged-effect skipping, builds redundantly re-run across commits and leak Nix store roots; and external READMEs/dashboards lack a zero-JS embeddable SVG build status badge endpoint.

## What Changes

- Define a typed Nickel CI policy schema in `config/ci-policy.ncl` (using `vendor/quantity-contracts/contracts/quantity.ncl` contracts for timeouts, retention windows, and concurrency bounds) governing repository `.kiln/ci.ncl` files, explicitly pinned from the repository's default branch.
- Add a pure `no_std + alloc` Nix CI planner in `crates/kiln-core/src/nix_ci.rs` supporting:
  - Effects DAG validation and wave planning (`execution-graph` / `choregraph` compatible, cycle rejection).
  - Named effect locks mapped to Kiln claim scopes (`<owner>/<repo> <lock-name>`).
  - Unchanged-effect `.drv` skip and cross-commit `.drv` reuse decisions keyed by exact derivation path/hash.
  - Latest-branch GC-root retention planning.
  - Pull-request contributor `trusted_associations` admission (rejecting unprivileged PR triggers for side-effecting effects unless explicitly approved or authored by a trusted association).
- Implement the imperative shell in `crates/kiln-nix-build/src/reuse.rs` for cross-commit `.drv` build reuse cache lookups/commits and atomic symlink GC-root pinning for latest branches.
- Add a pure Rust SSR SVG badge renderer in `crates/kiln-web-service/src/badges.rs` serving `GET /badges/{owner}/{repo}.svg` (with optional `?branch=`) with ZERO edits to any `crates/kiln-web-service/src/*.js` file (respecting the vanilla-JS frontend freeze).

## Impact

- **Crates & Config**: `config/ci-policy.ncl`, `crates/kiln-core`, `crates/kiln-nix-build`, `crates/kiln-web-service`.
- **Core/Shell boundary**: All policy parsing models, effects DAG scheduling, `.drv` skip/reuse planning, GC-root plan calculation, and `trusted_associations` authorization run in `#![no_std]` + `alloc` `kiln-core`; Nix store queries, symlink swaps, SQLite/disk cache lookups, and HTTP SVG responses live in shells.
- **Security**: Pinning `.kiln/ci.ncl` to the default branch and gating PR contributors via `trusted_associations` prevents PR policy tampering and unauthorized effect execution.
- **Frontend freeze**: `crates/kiln-web-service/src/*.js` remains completely untouched; badges are pure server-rendered SVG with proper `Content-Type: image/svg+xml` and XML escaping.
