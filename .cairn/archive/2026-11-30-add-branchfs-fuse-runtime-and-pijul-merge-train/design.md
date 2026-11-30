# Design

- **`runtime/kiln-branchfs-fuse/`**:
  - Uses `fuser = "0.18.0"` default features (pure Rust `/dev/fuse` + `fusermount3`, zero `libfuse3` C library).
  - Bridges all FUSE-3 inode/file/dir operations into `kiln_workspace_branchfs::BranchVfs`, negotiating `FUSE_PASSTHROUGH` strictly on clean `O_RDONLY` base files with automatic unprivileged fallback.
  - Exposes `MountedAttemptWorkspace` (UDS `ControlClient` branch creation + off-FUSE `BuildCacheConfig` + live FUSE-3 mount + fence-verified export & unmount) and `MergeTrainCoordinator`.
- **Automatic Pure `Hunk::AddRoot` Genesis (`PijulDeltaBridge::init_repository`)**:
  - In `libpijul`, Change 0 owns `Hunk::AddRoot` (`/`), so every subsequent change transitively depends on Change 0. Recording a zero-file `Hunk::AddRoot` genesis change at repository initialization leaves `extract_change_paths(&genesis) == []`, eliminating cross-repo dependency-cone coupling across split views.
- **Provider-Neutral `CommutativeBatchOrchestrator` (`kiln-implementer::workspace_branch`)**:
  - Operates strictly against `kiln_provider_api::workspace_branch::PijulDeltaPort` outside `impl Implementer`, preserving `authority_coverage` and `kiln-implementer` isolation from `libpijul`/`fuser`.
