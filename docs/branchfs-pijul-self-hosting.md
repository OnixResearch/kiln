# BranchFS + Pijul Self-Hosting Workflow (`onixresearch/kiln`)

This document describes the end-to-end operator and architecture workflow for running Kiln's own development swarms on claim-fenced, $O(1)$ BranchFS FUSE-3 workspaces backed by native Pijul commutative deltas and deterministic 1-way GitHub mirror projections.

## 1. Architecture Overview

Kiln separates speculative worker isolation, commutative patch composition, exact-revision CI acquisition, and GitHub publication across explicit hexagonal boundaries:

1. **Workspace isolation (`crates/kiln-workspace-branchfs` + `runtime/kiln-branchfs-fuse`)**:
   - **$O(1)$ lazy immutable-base resolution**: Creating a worker branch never copies repository files; reads resolve through `tombstones -> files_dir -> immutable base_root`.
   - **`cap-root-core` write fencing**: Every write, rename, hardlink, and symlink target is normalized and checked against the compiled `WriteScopePolicy` (`--allow <PREFIX>`). Metadata roots (`.git`, `.pijul`, `.kiln`) are unconditionally write-denied and rejected if supplied in `--allow`.
   - **`O_RDONLY`-only passthrough admission**: Writable opens never bypass copy-on-write quota tracking or claim write fencing.
   - **Out-of-band Unix domain socket control plane**: Lifecycle commands (`CreateBranch`, `ExportDelta`, `AbortBranch`, `ListBranches`) run over an owner-only Unix socket outside the mount, never via an in-band magic file inside the working tree.
   - **Off-FUSE build cache (`BuildCacheConfig`)**: `CARGO_TARGET_DIR` (and optional `LAKE_BUILD_DIR`) lives outside the FUSE mount on native storage (`IsolatedDir`, `Reflink`, or `ZfsClone`) with `CARGO_INCREMENTAL=0`, keeping heavy compiler `flock`/`rename`/small-file churn off FUSE.
2. **Commutative delta bridge (`crates/kiln-adapter-pijul::PijulDeltaBridge`)**:
   - Strictly separated from `LocalPijulAdapter` (`local.rs`), preserving the read-only source adapter's zero-mutation static guarantee.
   - `PijulDeltaBridge::init_repository` initializes a native `.pijul` pristine + `main` channel with a zero-file `Hunk::AddRoot` genesis change without invoking an external `pijul` binary.
   - `PijulDeltaBridge::record_branch_delta` converts a deterministic `BranchDeltaManifest` into a native Pijul change hash (preventing sibling-branch parent-epoch `ESTALE` collisions).
   - `PijulDeltaBridge::compose_staging_channel` applies independent worker changes commutatively into a staging channel for exact-revision CI verification.
   - `PijulDeltaBridge::project_git_view` emits a deterministic 1-way Git mirror snapshot after CI verification so GitHub remains a declared projection rather than the patch-composition authority.
3. **Fleet orchestration (`crates/kiln-adapter-herdr` + `crates/kiln-fleet`)**:
   - `WorktreeVcsKind::BranchFsPijul` (`branchfs-pijul`; `Git` remains the backward-compatible default) derives the canonical state layout and pure `kiln-branchfs-fuse` argv vectors.
   - `BranchFsAttemptWorkspaceSpec` maps Kiln claim fences and narrow claim scopes directly to `--fence` and `--allow` flags while injecting off-FUSE `CARGO_TARGET_DIR` and `CARGO_INCREMENTAL=0` into the worker environment and initial prompt.

## 2. Canonical State Layout

All host-local BranchFS + Pijul state for `onixresearch/kiln` lives under `~/.local/state/kiln-branchfs/onixresearch/kiln/`:

```text
~/.local/state/kiln-branchfs/onixresearch/kiln/
├── pijul/                       # Native .pijul pristine database + main/staging channels
├── storage/                     # BranchFS CoW overlay storage (per-branch files_dir + tombstones)
├── mounts/
│   └── <branch>/                # Live claim-fenced FUSE-3 mountpoint for worker <branch>
├── sockets/
│   └── <branch>.sock            # Out-of-band owner-only UDS control socket for <branch>
└── cache/
    └── <branch>/
        └── cargo-target/        # Off-FUSE CARGO_TARGET_DIR provisioned by BuildCacheConfig
```

Path validation in `kiln-adapter-herdr` rejects ad-hoc locations under `/tmp`, `/var/tmp`, `~/git/...`, or any path containing `..` traversal segments.

## 3. End-to-End Operator CLI Reference

`kiln-branchfs-fuse` is packaged in `flake.nix` as `packages.<system>.kiln-branchfs-fuse` (built from `./runtime/kiln-branchfs-fuse/Cargo.lock`):

```bash
nix build .#kiln-branchfs-fuse
# or invoke directly:
nix run .#kiln-branchfs-fuse -- --help
```

Set shared shell variables for `onixresearch/kiln`:

```bash
export BRANCHFS_ROOT="$HOME/.local/state/kiln-branchfs/onixresearch/kiln"
export PIJUL_REPO="$BRANCHFS_ROOT/pijul"
export STORAGE_DIR="$BRANCHFS_ROOT/storage"
export CACHE_ROOT="$BRANCHFS_ROOT/cache"
export BASE_CHECKOUT="$HOME/git/OnixResearch/kiln"
```

### 3.1 Initialize native Pijul pristine (`init-pijul`)

Creates `$PIJUL_REPO/.pijul`, opens the `main` channel, and records the zero-file `AddRoot` genesis change (no external `pijul` executable required):

```bash
kiln-branchfs-fuse init-pijul \
  --repo "$PIJUL_REPO"
```

Outputs JSON: `{"status":"initialized","repo":"..."}`.

### 3.2 Seed `main` channel from canonical source tree (`seed-pijul`)

Walks the source checkout—skipping `.git`, `.jj`, `.pijul`, `.kiln`, `target`, `.kiln-target`, and `result` symlinks/build outputs—builds a canonical `BranchDeltaManifest`, and records it into Pijul `main`:

```bash
kiln-branchfs-fuse seed-pijul \
  --repo "$PIJUL_REPO" \
  --from "$BASE_CHECKOUT" \
  --message "seed onixresearch/kiln main snapshot"
```

Outputs JSON: `{"recorded_files":<N>,"change_hash":"..."}`.

### 3.3 Mount a claim-fenced FUSE-3 worker branch (`mount`)

Provisions an $O(1)$ copy-on-write FUSE-3 mount fenced to the worker's Kiln claim (`--fence` and repeatable `--allow` narrow prefixes), binds the out-of-band UDS control socket, and provisions the off-FUSE `cargo-target` cache when `--cache-root` is passed:

```bash
BRANCH="attempt-42"
mkdir -p "$STORAGE_DIR" "$BRANCHFS_ROOT/mounts/$BRANCH" "$BRANCHFS_ROOT/sockets" "$CACHE_ROOT"

kiln-branchfs-fuse mount \
  --base "$BASE_CHECKOUT" \
  --storage "$STORAGE_DIR" \
  --mountpoint "$BRANCHFS_ROOT/mounts/$BRANCH" \
  --socket "$BRANCHFS_ROOT/sockets/$BRANCH.sock" \
  --branch "$BRANCH" \
  --fence 2875 \
  --allow crates/kiln-fleet \
  --allow crates/kiln-adapter-herdr \
  --quota-bytes 268435456 \
  --cache-root "$CACHE_ROOT"
```

Inside the worker session, point Cargo strictly at the provisioned off-FUSE cache:

```bash
export CARGO_TARGET_DIR="$CACHE_ROOT/$BRANCH/cargo-target"
export CARGO_INCREMENTAL=0
```

Any write outside `crates/kiln-fleet` or `crates/kiln-adapter-herdr`—or any write targeting `.git`, `.pijul`, or `.kiln`—is denied at the FUSE boundary.

### 3.4 Export a worker branch's commutative delta (`export-delta`)

Requests a `BranchDeltaManifest` over the out-of-band UDS via `ControlClient::export_delta` and records it into the Pijul repository via `PijulDeltaBridge::record_branch_delta`:

```bash
kiln-branchfs-fuse export-delta \
  --socket "$BRANCHFS_ROOT/sockets/$BRANCH.sock" \
  --branch "$BRANCH" \
  --pijul-repo "$PIJUL_REPO" \
  --channel main \
  --message "attempt-42: wire BranchFsPijul layout"
```

Outputs JSON: `{"branch_id":"...","change_hash":"<H1>","upserts":<N>,"deletes":<M>}`.

### 3.5 Compose sibling changes into a staging channel and project 1-way Git mirror (`compose`)

Applies multiple independent worker changes commutatively into a Pijul staging channel via `PijulDeltaBridge::compose_staging_channel`. Once exact-revision CI passes against the staging channel's Pijul Merkle state, pass `--project-git` to materialize a deterministic 1-way Git mirror view via `PijulDeltaBridge::project_git_view`:

```bash
kiln-branchfs-fuse compose \
  --pijul-repo "$PIJUL_REPO" \
  --staging staging-wave-1 \
  --changes "<H1>,<H2>" \
  --project-git "$BRANCHFS_ROOT/git-mirror/staging-wave-1"
```

The resulting 1-way Git snapshot can then be pushed to GitHub (`onixresearch/kiln`) as a declared projection without re-importing Git history back into Pijul.

### 3.6 Abort and reclaim a speculative branch (`abort`)

Sends `ControlClient::abort_branch` over the out-of-band UDS to drop uncommitted overlay state cleanly:

```bash
kiln-branchfs-fuse abort \
  --socket "$BRANCHFS_ROOT/sockets/$BRANCH.sock" \
  --branch "$BRANCH"
```

## 4. Factory Tier, Octet Scope, and License Boundary

- **Cargo `default-members`**: `crates/kiln-adapter-pijul` is promoted into the live Factory `default-members` tier alongside `crates/kiln-workspace-branchfs`, leaving only `kiln-adapter-slurm`, `kiln-adapter-tangled`, and `kiln-adapter-gitea` excluded from default workspace builds.
- **Octet static analysis**: Both `kiln-workspace-branchfs` and `kiln-adapter-pijul` are enforced in `[workspace.metadata.octet] default_scope` (24 crates).
- **License boundary**: `crates/kiln-adapter-pijul` links `libpijul` and `pijul-repository` and declares `GPL-2.0-only` (see [`docs/pijul-source-adapter.md`](./pijul-source-adapter.md) and [`LICENSES.md`](../LICENSES.md)). Distribution of binaries linking `kiln-adapter-pijul` (including `kiln-branchfs-fuse`) must preserve those GPL-2.0 notices and corresponding-source obligations.

## 5. Escape Hatch & Non-Claims

- **Escape hatch**: `WorktreeVcsKind::Git` remains the default when `branchfs-pijul` is not requested, and local `jj`/Git checkouts plus `onix-deploy <host>` from `onix-core` `main` (with automatic `$PREV_GEN` rollback) remain available out of band so a FUSE or Pijul defect can never lock out host recovery.
- **Non-claims**: Passing BranchFS + Pijul workspace checks proves claim write fencing, deterministic delta export, commutative channel composition, and 1-way Git tree projection for the checked repository state. It does not substitute for exact-revision CI gating, cryptographic author signatures, or remote forge mirror availability.
