## Context

Kiln already implements three foundational components for speculative commutative workspaces:
1. `crates/kiln-workspace-branchfs`: $O(1)$ lazy immutable-base VFS (`tombstones -> files_dir -> immutable base_root`), `cap-root-core` write fencing with unconditional `.git`/`.pijul`/`.kiln` write denial, `O_RDONLY`-only passthrough admission, out-of-band UDS `ControlServer`/`ControlClient`, and off-FUSE `BuildCacheConfig`.
2. `crates/kiln-adapter-pijul`: strict separation between the zero-mutation `LocalPijulAdapter` read-only source shell (`local.rs`) and the explicit mutating `PijulDeltaBridge` (`delta.rs`) for native repository initialization (`AddRoot` genesis), `BranchDeltaManifest` change recording, commutative staging channel composition, and 1-way `project_git_view` mirror projection.
3. `runtime/kiln-branchfs-fuse`: standalone FUSE-3 mount daemon and CLI excluded from the root Cargo workspace so `fuser` and native `/dev/fuse` live strictly at the imperative runtime edge.

Following `dogfood-kiln-on-kiln`, this change promotes BranchFS + Pijul from pilot components into Kiln's live Factory tier and self-hosting workflow for `onixresearch/kiln`.

## Decisions

- **Canonical State Layout**: Every BranchFS + Pijul repository state root lives under `$HOME/.local/state/kiln-branchfs/<org>/<repo>/` containing `pijul/`, `storage/`, `mounts/<branch>`, `sockets/<branch>.sock`, and `cache/<branch>/cargo-target`. Paths under `/tmp`, `/var/tmp`, `~/git/...`, or containing `..` traversal are rejected fail-closed.
- **Claim Fencing Inside FUSE + Out-of-Band Control**: Worker claim narrow scopes map directly to `--allow <PREFIX>` flags on `kiln-branchfs-fuse mount`. Forbidden metadata prefixes (`.git`, `.pijul`, `.kiln`) are unconditionally denied in both `WriteScopePolicy` and Herdr/Fleet argv builders. Lifecycle operations (`export-delta`, `abort`) execute only over owner-only Unix domain sockets, never via in-band magic files inside the mount.
- **Off-FUSE Build Caches**: `CARGO_TARGET_DIR` is provisioned via `BuildCacheConfig` at `<cache_root>/<branch>/cargo-target` with `CARGO_INCREMENTAL=0` so compiler artifact `flock`, `rename`, and parallel small-file writes never cross FUSE.
- **Commutative Composition & 1-Way Git Projection**: Sibling branches export deterministic `BranchDeltaManifest` snapshots over UDS (`export-delta`) and record native Pijul changes without parent-epoch `ESTALE` collisions. `compose` applies independent changes commutatively into a staging channel for exact-revision CI verification and optionally runs `project_git_view` to materialize a 1-way Git mirror for GitHub push.
- **Factory Tier & Nix Packaging**: `crates/kiln-adapter-pijul` joins `default-members` (retaining its explicit `GPL-2.0-only` crate license declaration), both `kiln-workspace-branchfs` and `kiln-adapter-pijul` enter `[workspace.metadata.octet] default_scope`, and `flake.nix` builds `packages.<system>.kiln-branchfs-fuse` directly from `src = self` with `cargoRoot = "runtime/kiln-branchfs-fuse"` and `cargoLock.lockFile = ./runtime/kiln-branchfs-fuse/Cargo.lock` (no hardcoded `cargoHash`).
- **Bootstrap Escape Hatch**: Existing `WorktreeVcsKind::Git` remains the backward-compatible default, and local `jj`/Git + `onix-deploy` remain available out of band so a FUSE or Pijul regression can never lock out self-repair.
