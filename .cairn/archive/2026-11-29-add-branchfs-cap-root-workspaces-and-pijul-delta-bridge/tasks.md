# Tasks

## Phase 1 — `cap-root` Vendoring, Neutral Ports, & `kiln-workspace-branchfs`
- [x] Vendor `OnixResearch/cap-root` (`crates/cap-root-core`) via `scripts/import-pinned-source.sh` and verify `--check-pins`.
- [x] Add `WorkspaceMountPort`, `WriteScopePolicySpec`, `BranchDeltaManifest`, and `PijulDeltaPort` to `kiln-provider-api`.
- [x] Implement `crates/kiln-workspace-branchfs/` (`#![forbid(unsafe_code)]`, $O(1)$ lazy immutable-base `BranchManager`, `cap-root-core` write fencing + symlink confinement, `O_RDONLY`-only passthrough admission, `BranchVfs` POSIX/FUSE ops, out-of-band UDS `ControlServer`/`ControlClient`, and `BuildCacheDriver`).
- [x] Add qualification tests covering $O(1)$ fork bounds, adversarial `cap-root` escape/fencing refusals, UDS control isolation, quota enforcement, and parallel disjoint workers.

## Phase 2 — `kiln-adapter-pijul` Delta Bridge, 1-Way Git Split Views, & `kiln-implementer` Binding
- [x] Implement `PijulDeltaPort` (`record_branch_delta`, `compose_staging_channel`, deterministic `project_git_view` with dependency-cone leak detection) in `crates/kiln-adapter-pijul/src/delta.rs`.
- [x] Wire claim-to-`WriteScopePolicySpec` binding and speculative workspace lifecycle helper in `crates/kiln-implementer/src/workspace_branch.rs`.
- [x] Add end-to-end integration test exercising parallel `kiln-workspace-branchfs` workers → `libpijul` commutative pushout → deterministic 1-way `git2` split-view projection + private dependency leak refusal.
- [x] Verify formatting, clippy (`-D warnings`), workspace + Pijul tests, `--check-pins`, and Cairn graph validity; archive Cairn and push `main`.
