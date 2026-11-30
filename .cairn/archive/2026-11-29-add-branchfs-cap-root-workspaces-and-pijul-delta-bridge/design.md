# Design: Kiln Speculative Workspaces (`branchfs` + `cap-root` + Pijul Delta Bridge & 1-Way Git Split Views)

## 1. Neutral Provider Ports (`crates/kiln-provider-api/src/workspace_branch.rs`)
- `WriteScopePolicySpec`: allowed root-relative prefixes (from Kiln claim), always-denied VCS metadata prefixes (`.git`, `.pijul`, `.kiln`), internal-symlink confinement flag.
- `BranchDeltaManifest`: `branch_id`, `base_snapshot_blake3`, `claim_fence`, `added_or_modified: Vec<DeltaFileEntry>` (with BLAKE3 digests and delta backing paths), `deleted: Vec<String>`, and `scope_violations: Vec<ScopeViolationRecord>`.
- `WorkspaceMountPort`: `create_branch`, `export_delta`, `abort_branch`, `list_branches`.
- `PijulDeltaPort`: `record_branch_delta`, `compose_staging_channel`, `project_git_view` (strictly neutral types; zero GPL/AGPL deps in `kiln-provider-api`).

## 2. Adapted BranchFS Engine (`crates/kiln-workspace-branchfs/`)
- **True $O(1)$ Lazy Immutable-Base Resolution:** Each branch holds only `files_dir` (written deltas), `tombstones` (deleted paths), `WriteScopePolicy`, and a reference to an immutable read-only `base_root`. Reads resolve `tombstones → files_dir → base_root` with zero `inherited/` copying.
- **Hard `cap-root-core` Write Fencing:** Every mutating operation (`open_admit` with write/trunc, `create`, `write`, `mkdir`, `unlink`, `rmdir`, `rename` on both src & dst, `symlink` on link path + `InternalSymlinkTarget::resolve`, `link` on both paths, `setattr`) is lexically normalized via `RootRelativePath::new(..., AdmissionMode::LogicalTarget)` and checked against `WriteScopePolicy`. Denied ops fail closed with `EACCES` and record a `ScopeViolationRecord`.
- **`O_RDONLY`-Only Passthrough Admission:** `admit_open` allows direct kernel passthrough strictly on clean, non-tombstoned, read-only opens.
- **Out-of-Band UDS Control Plane:** `ControlServer` / `ControlClient` over a Kiln-owned Unix domain socket outside the workspace mount (`CreateBranch`, `ExportDelta`, `AbortBranch`, `ListBranches`, `Status`). No in-band `/.branchfs_ctl` exists inside the workspace.
- **Native CoW Build Cache Pairing:** `BuildCacheDriver` (`IsolatedDir`, `Reflink`, `ZfsClone`) places `CARGO_TARGET_DIR` and `.lake/` outside FUSE.

## 3. Pijul Delta Bridge & 1-Way Git Split-View Projector (`crates/kiln-adapter-pijul/src/delta.rs`)
- `record_branch_delta`: materializes base channel into a scratch working copy, overlays strictly the paths in `BranchDeltaManifest`, runs `libpijul::record::Builder`, saves the change into `.pijul/changes/`, and applies it to the target channel.
- `compose_staging_channel`: creates a fresh staging channel from `base_channel`, applies independent worker changes commutatively, verifies `conflicts.is_empty()` via `transaction.archive`, and returns the composed state hash + file entries.
- `project_git_view`: checks that every change touching an allowed split-view prefix has NO transitive dependency on a change touching a denied/outside path (failing closed with `pijul_split_view_leak`), then writes a deterministic `git2` commit onto `target_git_repo` with a reproducible signature/timestamp derived from the Pijul channel state hash.

## 4. Implementer Binding (`crates/kiln-implementer/src/workspace_branch.rs`)
- Maps Kiln claim scopes (`whole` vs `path`) and fences into `WriteScopePolicySpec` and runs speculative attempt lifecycles over `WorkspaceMountPort`.
