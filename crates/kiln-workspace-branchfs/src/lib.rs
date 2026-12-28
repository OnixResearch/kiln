//! Capability-fenced, $O(1)$ copy-on-write speculative workspaces for Kiln.
//!
//! Adapted from the `multikernel/branchfs` (MIT) copy-on-write workspace model
//! with five hardening changes required by Kiln:
//!
//! 1. **True $O(1)$ lazy immutable-base resolution**: branching never copies
//!    base files into an `inherited/` directory. Reads fall through
//!    `tombstones -> files_dir -> immutable base_root`.
//! 2. **`cap-root-core` write fencing and symlink confinement**: every path
//!    mutation, rename, hardlink, and symlink target is normalized and checked
//!    against the worker's Kiln claim scope, with `.git`, `.pijul`, and
//!    `.kiln` unconditionally write-denied.
//! 3. **`O_RDONLY`-only passthrough admission**: writable opens never bypass
//!    copy-on-write quota or capability enforcement.
//! 4. **Out-of-band Unix domain socket control plane**: branch lifecycle
//!    operations (`CreateBranch`, `ExportDelta`, `AbortBranch`, `ListBranches`)
//!    live on an owner-only Unix socket outside the mount, never at an in-band
//!    `/.branchfs_ctl` magic file.
//! 5. **Commutative delta export**: sibling branches never collide via parent
//!    epoch `ESTALE`; each branch exports a deterministic
//!    [`kiln_provider_api::workspace_branch::BranchDeltaManifest`] for
//!    downstream Pijul change recording and composition.

#![forbid(unsafe_code)]

pub mod bounded_tree_cap;
pub mod branch;
pub mod cache;
pub mod control;
pub mod derivation_sandbox;
pub mod fence;
pub mod policy;
pub mod storage;
pub mod vfs;

pub use bounded_tree_cap::{BoundedTreeError, BoundedTreeRoot};
pub use branch::{
    BranchConfig, BranchManager, FencedSandboxCreateRequest, FencedSandboxSummary,
};
pub use cache::{BuildCacheConfig, BuildCacheDriver, BuildCacheHandle};
pub use control::{ControlClient, ControlRequest, ControlResponse, ControlServer};
pub use derivation_sandbox::{
    DERIVATION_SANDBOX_SCHEMA, DerivationDeltaExport, DerivationSandbox, DerivationSandboxError,
    MantleParentTreeMount, compute_parent_tree_id, derive_tree_and_pijul_residual,
};
pub use fence::{
    CLAIM_ID_HEX_LEN, ClaimFenceBinding, FencePolicyError, MAX_UNIX_SOCKET_PATH_BYTES,
    validate_cache_socket_path, validate_claim_identity,
};
pub use policy::{OpenMode, PassthroughDecision, PolicyError, WriteScopePolicy};
pub use storage::{StagedMerge, StorageQuota};
pub use vfs::{
    BranchVfs, DirEntry, FencedVfsError, FileAttr, OpenHandle, PosixError, VfsEntryKind,
};
