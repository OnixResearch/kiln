# Proposal: Add Live Linux FUSE-3 Branchfs Runtime, Pure-`AddRoot` Pijul Genesis, & Merge-Train Orchestrator

## Summary
1. Add `runtime/kiln-branchfs-fuse/` (excluded from the pure Nix sandbox default workspace like `runtime/kiln-aspen-host`): a `#![forbid(unsafe_code)]`, pure-Rust `fuser 0.18` Linux `/dev/fuse` mount daemon + `MountedAttemptWorkspace` + `MergeTrainCoordinator` (zero `libfuse3` C dependency).
2. Upgrade `PijulDeltaBridge::init_repository` in `crates/kiln-adapter-pijul/src/delta.rs` to automatically record a zero-file pure `Hunk::AddRoot` genesis change on `main` so every top-level split-view repository imported afterward has a mathematically disjoint Pijul dependency cone with `strip_prefix` straight to root.
3. Add provider-neutral `CommutativeBatchOrchestrator<P: PijulDeltaPort>` to `crates/kiln-implementer/src/workspace_branch.rs` so Kiln's implementer layer can execute verification-gated commutative Pijul staging batches and 1-way Git mirror projections without depending on `fuser` or `libpijul`.
