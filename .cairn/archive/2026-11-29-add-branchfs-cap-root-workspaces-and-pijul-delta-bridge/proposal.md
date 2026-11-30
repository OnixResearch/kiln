# Why

Multi-agent swarms operating over `OnixResearch` repositories currently rely on full Git worktree checkouts, advisory-only Kiln path claims, and manual cross-repo pinning dances (`mneme-core` → `mneme`, `octet` → `octet-public`). Meanwhile, `multikernel/branchfs` provides a clean MIT Rust speculative-workspace model, `OnixResearch/cap-root` provides pure `#![forbid(unsafe_code)]` lexical path and symlink admission, and `kiln` already owns `kiln-adapter-pijul` (`libpijul`) and `kiln-adapter-patchgate`.

Auditing upstream `multikernel/branchfs` v0.1.1 revealed five gaps that prevent adopting it unmodified:
1. `create_branch` calls `snapshot_visible_tree` (full recursive $O(N)$ `fs::copy` into `inherited/`) rather than $O(1)$ lazy immutable-base resolution.
2. Control operations (`commit`/`abort`/`switch`) live in-band at `/.branchfs_ctl` inside the agent-writable mount rather than an out-of-band Kiln-owned Unix domain socket.
3. Writable FUSE passthrough bypasses `write()` quota and capability checks.
4. `commit()` enforces whole-parent first-wins (`ESTALE`) even on disjoint sibling edits instead of exporting an $O(\text{dirty files})$ delta manifest for commutative Pijul composition.
5. POSIX `fsync`/`fsyncdir`/`flush`/`link` are missing, and build caches (`target/`, `.lake/`) should stay off FUSE on native CoW storage.

# What Changes

- Vendor `OnixResearch/cap-root` (`crates/cap-root-core`) via `scripts/import-pinned-source.sh`.
- Add neutral `WorkspaceMountPort`, `WriteScopePolicySpec`, `BranchDeltaManifest`, and `PijulDeltaPort` contracts in `kiln-provider-api` (preserving `MIT OR Apache-2.0` isolation from GPL-2.0 `kiln-adapter-pijul`).
- Add `crates/kiln-workspace-branchfs/`: `#![forbid(unsafe_code)]` adapted BranchFS engine with true $O(1)$ immutable-base lazy resolution, `cap-root-core` write fencing + symlink confinement, `O_RDONLY`-only passthrough admission, out-of-band UDS JSON-RPC control server, `BranchDeltaManifest` export, and native CoW `BuildCacheDriver` (`IsolatedDir`, `Reflink`, `ZfsClone`).
- Extend `kiln-adapter-pijul` with `PijulDeltaPort`: `record_branch_delta`, order-invariant commutative `compose_staging_channel`, and deterministic 1-way `project_git_view` (via `git2`) with strict dependency-cone leak detection.
- Wire `kiln-implementer` with claim-to-`WriteScopePolicySpec` binding and speculative attempt workspace helpers.
