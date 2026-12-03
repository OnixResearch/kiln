## Why

Running multi-agent swarms on `onixresearch/kiln` over traditional Git worktrees incurs $O(N)$ working-tree checkout cost, lacks kernel-enforced claim write boundaries inside the worker filesystem, forces rebase serialization when sibling agents edit disjoint crates, and risks polluting the repository checkout with concurrent Cargo target writes. Switching Kiln's self-hosting workspace layer onto `kiln-workspace-branchfs` + `kiln-branchfs-fuse` + `PijulDeltaBridge` gives every worker an $O(1)$ claim-fenced FUSE-3 workspace with off-FUSE `CARGO_TARGET_DIR` isolation and commutative Pijul delta composition before exact-revision CI gating and deterministic 1-way GitHub mirror projection.

## What Changes

- Extend `runtime/kiln-branchfs-fuse` with operator and fleet CLI subcommands (`init-pijul`, `seed-pijul`, `mount` with optional `--cache-root`, `export-delta`, `compose` with optional `--project-git`, and `abort`) backed by `kiln-workspace-branchfs` and `PijulDeltaBridge`.
- Wire `WorktreeVcsKind::BranchFsPijul` (`branchfs-pijul`), canonical `~/.local/state/kiln-branchfs/<org>/<repo>/...` layout validation, pure argv builders, and `BranchFsAttemptWorkspaceSpec` (with off-FUSE `CARGO_TARGET_DIR` and `CARGO_INCREMENTAL=0`) into `kiln-adapter-herdr` and `kiln-fleet::orchestrate::runner`.
- Promote `crates/kiln-adapter-pijul` into workspace `default-members` alongside `crates/kiln-workspace-branchfs` and add both crates to `[workspace.metadata.octet] default_scope` (expanding Octet default coverage from 22 to 24 crates).
- Expose `packages.<system>.kiln-branchfs-fuse` in `flake.nix` reading `./runtime/kiln-branchfs-fuse/Cargo.lock`.
- Document the complete operator and architecture workflow in `docs/branchfs-pijul-self-hosting.md` while keeping `jj`/Git and `onix-deploy` as the out-of-band escape hatch during live self-hosting cutover.

## Impact

- **Workspace & Control Plane**: `Cargo.toml` (`default-members` and `[workspace.metadata.octet] default_scope`), `flake.nix` (`packages.<system>.kiln-branchfs-fuse`), `runtime/kiln-branchfs-fuse`, `crates/kiln-adapter-herdr`, `crates/kiln-fleet`, and `~/.local/state/kiln-branchfs/onixresearch/kiln/`.
- **Documentation & Governance**: `docs/branchfs-pijul-self-hosting.md` and `.cairn/changes/adopt-branchfs-pijul-self-hosting/`.
- **Verification**: Live FUSE-3 + Pijul CLI integration tests, Herdr/Fleet pure layout and argv unit tests, `cairn_policy_drift`, `cargo clippy -D warnings` on `kiln-workspace-branchfs` and `kiln-adapter-pijul`, and `nix eval .#packages.x86_64-linux.kiln-branchfs-fuse.name`.
