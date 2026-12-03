# Adopt Branchfs Pijul Self Hosting Specification Delta

## Purpose

Adopt `kiln-workspace-branchfs`, `runtime/kiln-branchfs-fuse`, and `PijulDeltaBridge` as Kiln's claim-fenced, commutative-delta workspace layer for self-hosting `onixresearch/kiln`, while keeping exact-revision CI gating and 1-way GitHub mirror projection deterministic and preserving a safe out-of-band rollback hatch.

## ADDED Requirements

### Requirement: Claim-fenced O(1) FUSE-3 workspaces with off-FUSE build caches

r[kiln.workspace.branchfs_pijul.layout_and_mount] Every BranchFS + Pijul self-hosting workspace for `onixresearch/kiln` MUST place its canonical state under `~/.local/state/kiln-branchfs/onixresearch/kiln/` (`pijul/`, `storage/`, `mounts/<branch>`, `sockets/<branch>.sock`, `cache/<branch>/cargo-target`), enforce `cap-root-core` claim write fencing with unconditional `.git`/`.pijul`/`.kiln` write denial on FUSE-3 mounts, keep control operations on an out-of-band Unix domain socket, and route `CARGO_TARGET_DIR` to an off-FUSE `BuildCacheConfig` directory with `CARGO_INCREMENTAL=0`.

#### Scenario: Worker write outside claim scope or into forbidden metadata fails closed while off-FUSE build cache isolates Cargo

r[kiln.workspace.branchfs_pijul.layout_and_mount.scenario]
- GIVEN a BranchFS workspace mounted for a Kiln claim fenced to narrow prefixes via `kiln-branchfs-fuse mount` with `--cache-root` provisioned
- WHEN a worker attempts to write outside its `--allow` prefix or inside `.git`, `.pijul`, or `.kiln`
- THEN the FUSE mount rejects the mutation with a permission error without mutating the immutable base tree, and Cargo writes build artifacts strictly to `~/.local/state/kiln-branchfs/onixresearch/kiln/cache/<branch>/cargo-target`

### Requirement: Commutative delta export, staging composition, and 1-way Git projection

r[kiln.workspace.branchfs_pijul.commutative_compose] Parallel speculative branches MUST export deterministic `BranchDeltaManifest` records over the out-of-band control socket (`export-delta`) into native Pijul changes via `PijulDeltaBridge::record_branch_delta`, compose commutatively in a staging channel via `PijulDeltaBridge::compose_staging_channel` (`compose`) for exact-revision CI verification, and emit GitHub mirror trees strictly as deterministic 1-way `project_git_view` projections.

#### Scenario: Two disjoint worker branches compose commutatively into a staging channel and project to a 1-way Git view

r[kiln.workspace.branchfs_pijul.commutative_compose.scenario]
- GIVEN a native Pijul repository initialized by `kiln-branchfs-fuse init-pijul` and seeded by `seed-pijul` with two concurrent BranchFS worker branches editing disjoint paths
- WHEN each branch runs `kiln-branchfs-fuse export-delta` and the coordinator runs `kiln-branchfs-fuse compose --staging <CH> --changes <H1,H2> --project-git <DIR>`
- THEN both changes compose commutatively regardless of application order without sibling `ESTALE` collisions, and `--project-git` emits a deterministic 1-way Git snapshot matching the composed Pijul channel state

### Requirement: Fleet orchestration wiring, Factory-tier promotion, and Nix packaging

r[kiln.workspace.branchfs_pijul.fleet_and_packaging] Kiln MUST expose `WorktreeVcsKind::BranchFsPijul` (`branchfs-pijul`) and `BranchFsAttemptWorkspaceSpec` in `kiln-adapter-herdr` and `kiln-fleet::orchestrate::runner`, include `crates/kiln-adapter-pijul` in workspace `default-members`, enforce Octet checks on both `kiln-workspace-branchfs` and `kiln-adapter-pijul` in `[workspace.metadata.octet] default_scope`, and package `kiln-branchfs-fuse` as `packages.<system>.kiln-branchfs-fuse` in `flake.nix` using `./runtime/kiln-branchfs-fuse/Cargo.lock`.

#### Scenario: Workspace default tier, Octet scope, and flake package evaluate cleanly

r[kiln.workspace.branchfs_pijul.fleet_and_packaging.scenario]
- GIVEN the updated root `Cargo.toml`, `flake.nix`, and `adopt-branchfs-pijul-self-hosting` Cairn package
- WHEN `cairn_policy_drift`, `cargo clippy --locked --no-deps -p kiln-workspace-branchfs -p kiln-adapter-pijul --all-targets -- -D warnings`, and `nix eval --no-write-lock-file .#packages.x86_64-linux.kiln-branchfs-fuse.name` execute
- THEN Cairn policy validation passes with zero drift, both crates compile cleanly under `-D warnings`, and `packages.x86_64-linux.kiln-branchfs-fuse` evaluates cleanly from `./runtime/kiln-branchfs-fuse/Cargo.lock`
