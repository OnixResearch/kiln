# Tasks

- [x] Record automatic zero-file `Hunk::AddRoot` genesis change in `PijulDeltaBridge::init_repository`.
- [x] Add provider-neutral `CommutativeBatchOrchestrator` + unit tests in `crates/kiln-implementer/src/workspace_branch.rs`.
- [x] Land `runtime/kiln-branchfs-fuse/` (pure-Rust `fuser 0.18` FUSE-3 daemon, `MountedAttemptWorkspace`, `MergeTrainCoordinator`, and live `/dev/fuse` + 2-repo `mneme`/`mneme-core` pilot tests with root `strip_prefix`) and exclude it from the root Nix sandbox workspace.
- [x] Verify `cargo fmt`, `cargo clippy --no-deps --all-targets -- -D warnings`, workspace tests (`kiln-adapter-pijul`, `kiln-implementer`), live `/dev/fuse` runtime tests, `--check-pins`, and `cairn change graph --root .`.
