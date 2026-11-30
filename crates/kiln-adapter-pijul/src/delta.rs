//! Commutative Pijul delta recording, staging channel composition, and
//! dependency-cone-verified 1-way Git split-view projection.
//!
//! Kept strictly separate from [`crate::LocalPijulAdapter`] (`local.rs`) so the
//! read-only source acquisition shell retains its zero-mutation static
//! guarantee.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use kiln_core::source::{PijulEntryKind, PijulSnapshotEntry, PijulSnapshotLimits};
use kiln_core::types::{Diagnostic, ExternalRef};
use kiln_provider_api::workspace_branch::{
    BranchDeltaManifest, GitViewProjection, PijulComposeObservation, PijulComposeRequest,
    PijulDeltaPort, PijulRecordedChange, SplitViewPolicy,
};
use kiln_provider_api::{InfrastructureFailure, PortFailure, PortResult};
use libpijul::change::{Atom, Change, ChangeHeader, Hunk, NewVertex};
use libpijul::changestore::ChangeStore;
use libpijul::pristine::{ChangeId, ChangePosition, EdgeFlags, Inode, Position};
use libpijul::record::{Algorithm, Builder, InodeUpdate};
use libpijul::{Base32, Hash, MutTxnT, MutTxnTExt, TxnT, TxnTExt};
use pijul_repository::Repository;

use crate::archive::SnapshotArchive;

const RECORD_THREADS: usize = 1;
const RECORD_SALT: u64 = 0;
const GIT_BLOB_MODE_REGULAR: i32 = 0o100_644;
const GIT_BLOB_MODE_EXECUTABLE: i32 = 0o100_755;

/// Explicit mutating bridge for recording workspace deltas into Pijul,
/// composing commutative staging channels, and projecting 1-way Git split views.
#[derive(Clone, Debug)]
pub struct PijulDeltaBridge {
    repository_path: PathBuf,
    limits: PijulSnapshotLimits,
}

impl PijulDeltaBridge {
    /// Construct a [`PijulDeltaBridge`] bound to an explicit local Pijul
    /// repository root.
    ///
    /// # Errors
    /// Returns [`PortFailure::Domain`] if the repository path does not contain
    /// a `.pijul` directory.
    pub fn new(repository_path: PathBuf, limits: PijulSnapshotLimits) -> PortResult<Self> {
        if !repository_path.join(".pijul").is_dir() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_repository_missing",
                "pijul.repository",
                "explicit path does not contain a Pijul repository",
            )));
        }
        Ok(Self {
            repository_path,
            limits,
        })
    }

    /// Initialize a fresh native Pijul repository with a `main` channel and a
    /// pure zero-file `Hunk::AddRoot` genesis change without shelling out to
    /// an external `pijul` binary.
    ///
    /// Recording a pure `AddRoot` genesis change ensures every subsequently
    /// imported top-level repository directory has a mathematically disjoint
    /// Pijul dependency cone for split-view Git projections.
    ///
    /// # Errors
    /// Returns [`PortFailure::Infrastructure`] if repository initialization
    /// fails.
    pub fn init_repository(path: &Path) -> PortResult<()> {
        fs::create_dir_all(path).map_err(io_failure)?;
        let repo = Repository::init(Some(path), None, None)
            .map_err(|error| pijul_infra("pijul_init_failed", &error.to_string()))?;
        let transaction = repo
            .pristine
            .arc_txn_begin()
            .map_err(|error| pijul_infra("pijul_txn_failed", &error.to_string()))?;
        let channel = transaction
            .write()
            .open_or_create_channel("main")
            .map_err(|error| pijul_infra("pijul_channel_create_failed", &error.to_string()))?;

        // Record a zero-file pure AddRoot genesis change so subsequent
        // split-view imports depend only on `/` and never on each other.
        let contents = vec![0u8, 0u8, 0u8];
        let pos = ChangePosition(1u64.into());
        let pos2 = ChangePosition(2u64.into());
        let v_root = Position {
            change: Some(ChangeId::ROOT),
            pos: ChangePosition(0u64.into()),
        };
        let add_root = Hunk::AddRoot {
            name: Atom::NewVertex(NewVertex {
                up_context: vec![v_root],
                down_context: Vec::new(),
                start: pos,
                end: pos,
                flag: EdgeFlags::FOLDER | EdgeFlags::BLOCK,
                inode: v_root,
            }),
            inode: Atom::NewVertex(NewVertex {
                up_context: vec![Position { change: None, pos }],
                down_context: Vec::new(),
                start: pos2,
                end: pos2,
                flag: EdgeFlags::FOLDER | EdgeFlags::BLOCK,
                inode: v_root,
            }),
        };
        let mut updatables = std::collections::HashMap::new();
        updatables.insert(
            1usize,
            InodeUpdate::Add {
                inode: Inode::ROOT,
                pos: pos2,
            },
        );
        let add_root = add_root
            .globalize(&*transaction.read())
            .map_err(|error| pijul_infra("pijul_genesis_globalize_failed", &error.to_string()))?;
        let mut genesis = Change::make_change(
            &*transaction.read(),
            &channel,
            vec![add_root],
            contents,
            ChangeHeader {
                message: "kiln monorepo genesis root".to_string(),
                ..ChangeHeader::default()
            },
            Vec::new(),
        )
        .map_err(|error| pijul_infra("pijul_genesis_make_failed", &error.to_string()))?;
        let hash = repo
            .changes
            .save_change(&mut genesis, |_, _| Ok::<_, SaveChangeError>(()))
            .map_err(|error| pijul_infra("pijul_genesis_save_failed", &error.to_string()))?;
        libpijul::apply::apply_local_change(
            &mut *transaction.write(),
            &channel,
            &genesis,
            &hash,
            &updatables,
        )
        .map_err(|error| pijul_infra("pijul_genesis_apply_failed", &error.to_string()))?;
        transaction
            .commit()
            .map_err(|error| pijul_infra("pijul_txn_commit_failed", &error.to_string()))?;
        Ok(())
    }

    /// Return the configured repository root path.
    #[must_use]
    pub fn repository_path(&self) -> &Path {
        &self.repository_path
    }

    /// Materialize `channel_name` into an immutable host directory (for example
    /// as the read-only `base_root` of `kiln-workspace-branchfs`).
    ///
    /// # Errors
    /// Returns [`PortFailure`] if archiving or writing files fails.
    pub fn materialize_channel_snapshot(
        &self,
        channel_name: &str,
        destination: &Path,
    ) -> PortResult<Vec<PijulSnapshotEntry>> {
        let repository = self.open_repository()?;
        let transaction = repository
            .pristine
            .arc_txn_begin()
            .map_err(|error| pijul_infra("pijul_txn_failed", &error.to_string()))?;
        let channel = {
            let read = transaction.read();
            read.load_channel(channel_name)
                .map_err(|error| pijul_infra("pijul_channel_load_failed", &error.to_string()))?
                .ok_or_else(|| {
                    PortFailure::Domain(Diagnostic::new(
                        "pijul_channel_missing",
                        "pijul.channel",
                        &format!("Pijul channel '{channel_name}' does not exist"),
                    ))
                })?
        };
        let mut archive = SnapshotArchive::new(self.limits.clone());
        let conflicts = transaction
            .archive::<_, _, libpijul::working_copy::filesystem::FileSystem>(
                &repository.changes,
                &channel,
                &mut archive,
            )
            .map_err(|error| pijul_infra("pijul_archive_failed", &error.to_string()))?;
        if !conflicts.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_snapshot_conflict",
                "pijul.snapshot",
                "channel contains unresolved conflicts",
            )));
        }
        let entries = archive.into_entries();
        write_snapshot_entries(destination, &entries)?;
        Ok(entries)
    }

    fn open_repository(&self) -> PortResult<Repository> {
        let expected = self.repository_path.canonicalize().map_err(io_failure)?;
        let repository = Repository::find_root(Some(&self.repository_path))
            .map_err(|error| pijul_infra("pijul_open_failed", &error.to_string()))?;
        let observed = repository.path.canonicalize().map_err(io_failure)?;
        if observed != expected {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_repository_substitution",
                "pijul.repository",
                "Pijul repository discovery moved outside the explicit root",
            )));
        }
        Ok(repository)
    }
}

impl PijulDeltaPort for PijulDeltaBridge {
    fn record_branch_delta(
        &self,
        base_channel: &str,
        target_channel: &str,
        manifest: &BranchDeltaManifest,
        message: &str,
    ) -> PortResult<PijulRecordedChange> {
        if manifest.added_or_modified.is_empty() && manifest.deleted.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_delta_empty",
                "pijul.delta",
                "branch delta manifest contains no modified or deleted paths to record",
            )));
        }
        if !manifest.scope_violations.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_delta_has_scope_violations",
                "pijul.delta",
                "refusing to record a workspace delta that accumulated scope violations",
            )));
        }

        let repository = self.open_repository()?;
        let transaction = repository
            .pristine
            .arc_txn_begin()
            .map_err(|error| pijul_infra("pijul_txn_failed", &error.to_string()))?;

        // Ensure target channel exists (forking from base_channel if absent).
        let channel = {
            let existing = {
                let read = transaction.read();
                read.load_channel(target_channel)
                    .map_err(|error| pijul_infra("pijul_channel_load_failed", &error.to_string()))?
            };
            if let Some(ch) = existing {
                ch
            } else {
                let base = {
                    let read = transaction.read();
                    read.load_channel(base_channel)
                        .map_err(|error| {
                            pijul_infra("pijul_channel_load_failed", &error.to_string())
                        })?
                        .ok_or_else(|| {
                            PortFailure::Domain(Diagnostic::new(
                                "pijul_channel_missing",
                                "pijul.channel",
                                &format!("base Pijul channel '{base_channel}' does not exist"),
                            ))
                        })?
                };
                transaction
                    .write()
                    .fork(&base, target_channel)
                    .map_err(|error| pijul_infra("pijul_fork_failed", &error.to_string()))?
            }
        };

        let state_before = {
            let read = transaction.read();
            let ch_read = channel.read();
            read.current_state(&ch_read)
                .map_err(|error| pijul_infra("pijul_state_failed", &error.to_string()))?
                .to_base32()
        };

        // Sync target_channel into an isolated scratch working copy so the
        // repository's own working tree is never mutated in place.
        let scratch = tempfile::tempdir().map_err(io_failure)?;
        let scratch_wc = libpijul::working_copy::filesystem::FileSystem::from_root(scratch.path());
        libpijul::output::output_repository_no_pending(
            &scratch_wc,
            &repository.changes,
            &transaction,
            &channel,
            "",
            true,
            None,
            RECORD_THREADS,
            RECORD_SALT,
        )
        .map_err(|error| pijul_infra("pijul_output_failed", &error.to_string()))?;

        let mut touched_paths = BTreeSet::new();

        // Apply deletions from manifest.
        for deleted_rel in &manifest.deleted {
            validate_relative_path(deleted_rel)?;
            let target = scratch.path().join(deleted_rel);
            if target.is_dir() {
                fs::remove_dir_all(&target).map_err(io_failure)?;
            } else if fs::symlink_metadata(&target).is_ok() {
                fs::remove_file(&target).map_err(io_failure)?;
            }
            let tracked = transaction
                .read()
                .is_tracked(deleted_rel)
                .map_err(|error| pijul_infra("pijul_track_check_failed", &error.to_string()))?;
            if tracked {
                let _ = transaction.write().remove_file(deleted_rel);
            }
            touched_paths.insert(deleted_rel.clone());
        }

        // Apply additions/modifications from manifest and register newly added
        // paths (plus missing parent directories) in Pijul's inode tree.
        for entry in &manifest.added_or_modified {
            validate_relative_path(&entry.path)?;
            if entry.symlink_target.is_some() {
                return Err(PortFailure::Domain(Diagnostic::new(
                    "pijul_symlink_unsupported",
                    "pijul.delta",
                    "Pijul snapshot profile does not admit symbolic links",
                )));
            }
            let dest = scratch.path().join(&entry.path);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(io_failure)?;
            }
            fs::copy(&entry.delta_backing_path, &dest).map_err(io_failure)?;
            #[cfg(unix)]
            {
                let mode = if entry.mode & 0o111 != 0 {
                    0o755
                } else {
                    0o644
                };
                fs::set_permissions(&dest, fs::Permissions::from_mode(mode)).map_err(io_failure)?;
            }

            ensure_tracked_with_parents(&transaction, &entry.path)?;
            touched_paths.insert(entry.path.clone());
        }

        // Record the native libpijul change.
        let mut builder = Builder::new();
        builder
            .record(
                transaction.clone(),
                Algorithm::default(),
                false,
                &libpijul::DEFAULT_SEPARATOR,
                channel.clone(),
                &scratch_wc,
                &repository.changes,
                "",
                RECORD_THREADS,
            )
            .map_err(|error| pijul_infra("pijul_record_failed", &error.to_string()))?;
        let recorded = builder.finish();
        if recorded.actions.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_delta_no_effective_change",
                "pijul.delta",
                "branch delta produced no effective Pijul change against target channel",
            )));
        }

        let actions = {
            let read = transaction.read();
            recorded
                .actions
                .into_iter()
                .map(|action| action.globalize(&*read))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| pijul_infra("pijul_globalize_failed", &error.to_string()))?
        };
        let contents = std::mem::take(&mut *recorded.contents.lock());
        let description = format!(
            "branch_id: {}\nclaim_fence: {}\nbase_snapshot_blake3: {}",
            manifest.branch_id, manifest.claim_fence, manifest.base_snapshot_blake3
        );
        let mut change = Change::make_change(
            &*transaction.read(),
            &channel,
            actions,
            contents,
            ChangeHeader {
                message: message.to_string(),
                description: Some(description),
                ..ChangeHeader::default()
            },
            Vec::new(),
        )
        .map_err(|error| pijul_infra("pijul_make_change_failed", &error.to_string()))?;

        let hash = repository
            .changes
            .save_change(&mut change, |_, _| Ok::<_, SaveChangeError>(()))
            .map_err(|error| pijul_infra("pijul_save_change_failed", &error.to_string()))?;

        libpijul::apply::apply_local_change(
            &mut *transaction.write(),
            &channel,
            &change,
            &hash,
            &recorded.updatables,
        )
        .map_err(|error| pijul_infra("pijul_apply_local_failed", &error.to_string()))?;

        let state_after = {
            let read = transaction.read();
            let ch_read = channel.read();
            read.current_state(&ch_read)
                .map_err(|error| pijul_infra("pijul_state_failed", &error.to_string()))?
                .to_base32()
        };

        transaction
            .commit()
            .map_err(|error| pijul_infra("pijul_txn_commit_failed", &error.to_string()))?;

        Ok(PijulRecordedChange {
            change_hash: ExternalRef::new("pijul", "change", &hash.to_base32())?,
            channel: ExternalRef::new("pijul", "channel", target_channel)?,
            state_before: ExternalRef::new("pijul", "state", &state_before)?,
            state_after: ExternalRef::new("pijul", "state", &state_after)?,
            touched_paths: touched_paths.into_iter().collect(),
            claim_fence: manifest.claim_fence,
            branch_id: manifest.branch_id.clone(),
        })
    }

    fn compose_staging_channel(
        &self,
        request: &PijulComposeRequest,
    ) -> PortResult<PijulComposeObservation> {
        let repository = self.open_repository()?;
        let transaction = repository
            .pristine
            .arc_txn_begin()
            .map_err(|error| pijul_infra("pijul_txn_failed", &error.to_string()))?;

        // Re-create staging channel cleanly from base_channel.
        let staging_exists = transaction
            .read()
            .load_channel(&request.staging_channel)
            .map_err(|error| pijul_infra("pijul_channel_load_failed", &error.to_string()))?
            .is_some();
        if staging_exists {
            transaction
                .write()
                .drop_channel(&request.staging_channel)
                .map_err(|error| pijul_infra("pijul_channel_drop_failed", &error.to_string()))?;
        }

        let base = {
            let read = transaction.read();
            read.load_channel(&request.base_channel)
                .map_err(|error| pijul_infra("pijul_channel_load_failed", &error.to_string()))?
                .ok_or_else(|| {
                    PortFailure::Domain(Diagnostic::new(
                        "pijul_channel_missing",
                        "pijul.channel",
                        &format!(
                            "base Pijul channel '{}' does not exist",
                            request.base_channel
                        ),
                    ))
                })?
        };

        let staging = transaction
            .write()
            .fork(&base, &request.staging_channel)
            .map_err(|error| pijul_infra("pijul_fork_failed", &error.to_string()))?;

        let mut applied_changes = Vec::with_capacity(request.change_hashes.len());
        for raw_hash in &request.change_hashes {
            let hash = Hash::from_base32(raw_hash.as_bytes()).ok_or_else(|| {
                PortFailure::Domain(Diagnostic::new(
                    "pijul_invalid_change_hash",
                    "pijul.change_hash",
                    &format!("invalid Base32 Pijul change hash '{raw_hash}'"),
                ))
            })?;
            libpijul::apply::apply_change_arc(&repository.changes, &transaction, &staging, &hash)
                .map_err(|error| pijul_infra("pijul_apply_failed", &error.to_string()))?;
            applied_changes.push(ExternalRef::new("pijul", "change", &hash.to_base32())?);
        }

        let mut archive = SnapshotArchive::new(self.limits.clone());
        let conflicts = transaction
            .archive::<_, _, libpijul::working_copy::filesystem::FileSystem>(
                &repository.changes,
                &staging,
                &mut archive,
            )
            .map_err(|error| pijul_infra("pijul_archive_failed", &error.to_string()))?;
        if !conflicts.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_compose_conflict",
                "pijul.compose",
                &format!(
                    "staging channel '{}' produced {} conflict(s)",
                    request.staging_channel,
                    conflicts.len()
                ),
            )));
        }

        let state_hash = {
            let read = transaction.read();
            let staging_read = staging.read();
            read.current_state(&staging_read)
                .map_err(|error| pijul_infra("pijul_state_failed", &error.to_string()))?
                .to_base32()
        };

        transaction
            .commit()
            .map_err(|error| pijul_infra("pijul_txn_commit_failed", &error.to_string()))?;

        Ok(PijulComposeObservation {
            staging_channel: ExternalRef::new("pijul", "channel", &request.staging_channel)?,
            state_hash: ExternalRef::new("pijul", "state", &state_hash)?,
            applied_changes,
            entries: archive.into_entries(),
        })
    }

    fn project_git_view(
        &self,
        source_channel: &str,
        policy: &SplitViewPolicy,
        target_git_repo: &Path,
        target_ref: &str,
    ) -> PortResult<GitViewProjection> {
        if policy.allowed_prefixes.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_split_view_empty_policy",
                "pijul.split_view",
                "split-view policy must specify at least one allowed prefix",
            )));
        }

        let repository = self.open_repository()?;
        let transaction = repository
            .pristine
            .arc_txn_begin()
            .map_err(|error| pijul_infra("pijul_txn_failed", &error.to_string()))?;
        let channel = {
            let read = transaction.read();
            read.load_channel(source_channel)
                .map_err(|error| pijul_infra("pijul_channel_load_failed", &error.to_string()))?
                .ok_or_else(|| {
                    PortFailure::Domain(Diagnostic::new(
                        "pijul_channel_missing",
                        "pijul.channel",
                        &format!("source Pijul channel '{source_channel}' does not exist"),
                    ))
                })?
        };

        // Collect every change on source_channel and its dependency graph.
        let (state_hash, channel_hashes) = {
            let read = transaction.read();
            let ch_read = channel.read();
            let state = read
                .current_state(&ch_read)
                .map_err(|error| pijul_infra("pijul_state_failed", &error.to_string()))?
                .to_base32();
            let mut hashes = Vec::new();
            let log = read
                .log(&ch_read, 0)
                .map_err(|error| pijul_infra("pijul_log_failed", &error.to_string()))?;
            for entry in log {
                let (_ts, (hash, _merkle)) =
                    entry.map_err(|error| pijul_infra("pijul_log_failed", &error.to_string()))?;
                hashes.push(Hash::from(hash));
            }
            (state, hashes)
        };

        let mut change_paths: BTreeMap<Hash, Vec<String>> = BTreeMap::new();
        let mut change_deps: BTreeMap<Hash, Vec<Hash>> = BTreeMap::new();
        let mut view_roots: VecDeque<Hash> = VecDeque::new();

        for hash in &channel_hashes {
            let change = repository
                .changes
                .get_change(hash)
                .map_err(|error| pijul_infra("pijul_get_change_failed", &error.to_string()))?;
            let paths = extract_change_paths(&change);
            let touches_view = paths.iter().any(|path| path_in_split_view(path, policy));
            if touches_view {
                view_roots.push_back(*hash);
            }
            change_paths.insert(*hash, paths);
            let mut deps = change.dependencies.clone();
            deps.extend(change.extra_known.iter().copied());
            change_deps.insert(*hash, deps);
        }

        // Compute the reflexive transitive dependency cone of all view-touching
        // changes and verify ZERO changes in the cone touch any path outside
        // the allowed split view (or inside denied_prefixes).
        let mut cone: BTreeSet<Hash> = BTreeSet::new();
        while let Some(hash) = view_roots.pop_front() {
            if !cone.insert(hash) {
                continue;
            }
            if let Some(paths) = change_paths.get(&hash) {
                for path in paths {
                    if !path_in_split_view(path, policy) {
                        return Err(PortFailure::Domain(Diagnostic::new(
                            "pijul_split_view_leak",
                            "pijul.split_view",
                            &format!(
                                "split view '{}' dependency cone includes change '{}' touching non-view path '{}'",
                                policy.name,
                                hash.to_base32(),
                                path
                            ),
                        )));
                    }
                }
            }
            if let Some(deps) = change_deps.get(&hash) {
                for dep in deps {
                    if change_paths.contains_key(dep) && !cone.contains(dep) {
                        view_roots.push_back(*dep);
                    }
                }
            }
        }

        // Archive the verified channel and project only admitted view entries.
        let mut archive = SnapshotArchive::new(self.limits.clone());
        let conflicts = transaction
            .archive::<_, _, libpijul::working_copy::filesystem::FileSystem>(
                &repository.changes,
                &channel,
                &mut archive,
            )
            .map_err(|error| pijul_infra("pijul_archive_failed", &error.to_string()))?;
        if !conflicts.is_empty() {
            return Err(PortFailure::Domain(Diagnostic::new(
                "pijul_snapshot_conflict",
                "pijul.split_view",
                "cannot project a Git view from a channel with conflicts",
            )));
        }

        let mut projected_blobs: BTreeMap<String, (PijulEntryKind, Vec<u8>)> = BTreeMap::new();
        for entry in archive.into_entries() {
            if entry.kind == PijulEntryKind::Directory {
                continue;
            }
            if !path_in_split_view(&entry.path, policy) {
                continue;
            }
            let projected_path = strip_view_prefix(&entry.path, policy.strip_prefix.as_deref())?;
            projected_blobs.insert(projected_path, (entry.kind, entry.bytes));
        }

        // Deterministic 1-way Git commit creation via git2.
        let git_repo =
            if target_git_repo.join(".git").exists() || target_git_repo.join("HEAD").exists() {
                git2::Repository::open(target_git_repo)
                    .map_err(|error| pijul_infra("git_open_failed", &error.to_string()))?
            } else {
                fs::create_dir_all(target_git_repo).map_err(io_failure)?;
                git2::Repository::init(target_git_repo)
                    .map_err(|error| pijul_infra("git_init_failed", &error.to_string()))?
            };

        let tree_oid = build_deterministic_git_tree(&git_repo, &projected_blobs)?;
        let tree = git_repo
            .find_tree(tree_oid)
            .map_err(|error| pijul_infra("git_tree_lookup_failed", &error.to_string()))?;

        let signature = git2::Signature::new(
            "kiln-pijul-projector",
            "kiln@onixresearch.invalid",
            &git2::Time::new(0, 0),
        )
        .map_err(|error| pijul_infra("git_signature_failed", &error.to_string()))?;

        let commit_message = format!(
            "kiln split-view projection: {}\nsource_state: {}\n",
            policy.name, state_hash
        );

        let parent_commits: Vec<git2::Commit<'_>> = match git_repo.find_reference(target_ref) {
            Ok(reference) => match reference.peel_to_commit() {
                Ok(parent) => vec![parent],
                Err(_) => Vec::new(),
            },
            Err(_) => Vec::new(),
        };
        let parent_refs: Vec<&git2::Commit<'_>> = parent_commits.iter().collect();

        let commit_oid = git_repo
            .commit(
                Some(target_ref),
                &signature,
                &signature,
                &commit_message,
                &tree,
                &parent_refs,
            )
            .map_err(|error| pijul_infra("git_commit_failed", &error.to_string()))?;

        let mut included_changes = Vec::with_capacity(cone.len());
        for hash in &channel_hashes {
            if cone.contains(hash) {
                included_changes.push(ExternalRef::new("pijul", "change", &hash.to_base32())?);
            }
        }

        Ok(GitViewProjection {
            view_name: policy.name.clone(),
            source_channel: ExternalRef::new("pijul", "channel", source_channel)?,
            source_state_hash: ExternalRef::new("pijul", "state", &state_hash)?,
            git_commit_oid: commit_oid.to_string(),
            projected_files: projected_blobs.keys().cloned().collect(),
            included_changes,
        })
    }
}

fn ensure_tracked_with_parents<T: MutTxnT + TxnTExt + MutTxnTExt>(
    transaction: &libpijul::ArcTxn<T>,
    relative_path: &str,
) -> PortResult<()> {
    let mut prefix = String::new();
    let segments: Vec<&str> = relative_path.split('/').collect();
    for (idx, segment) in segments.iter().enumerate() {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(segment);
        let is_dir = idx + 1 < segments.len();
        let tracked = transaction
            .read()
            .is_tracked(&prefix)
            .map_err(|error| pijul_infra("pijul_track_check_failed", &error.to_string()))?;
        if !tracked {
            transaction
                .write()
                .add(&prefix, is_dir, RECORD_SALT)
                .map_err(|error| pijul_infra("pijul_add_failed", &error.to_string()))?;
        }
    }
    Ok(())
}

fn extract_change_paths(change: &Change) -> Vec<String> {
    let mut paths = BTreeSet::new();
    for hunk in &change.changes {
        let raw = hunk.path().trim_start_matches('/');
        if !raw.is_empty() {
            paths.insert(raw.to_string());
        }
    }
    paths.into_iter().collect()
}

fn path_in_split_view(path: &str, policy: &SplitViewPolicy) -> bool {
    let normalized = path.trim_start_matches('/');
    if normalized.is_empty() {
        return false;
    }
    if policy
        .denied_prefixes
        .iter()
        .any(|denied| has_path_prefix(normalized, denied))
    {
        return false;
    }
    policy.allowed_prefixes.iter().any(|allowed| {
        has_path_prefix(normalized, allowed) || is_ancestor_of_allowed(normalized, allowed)
    })
}

/// Parent directories created solely to reach an allowed prefix (e.g., `crates`
/// when `crates/public` is allowed) do not leak private files; a file or
/// sibling directory outside the allowed prefix still returns `false`.
fn is_ancestor_of_allowed(candidate: &str, allowed: &str) -> bool {
    let cand = candidate.trim_end_matches('/');
    let allow = allowed.trim_end_matches('/');
    allow
        .strip_prefix(cand)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn has_path_prefix(path: &str, prefix: &str) -> bool {
    let clean_prefix = prefix.trim_matches('/');
    if clean_prefix.is_empty() {
        return false;
    }
    path == clean_prefix
        || path
            .strip_prefix(clean_prefix)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn strip_view_prefix(path: &str, strip_prefix: Option<&str>) -> PortResult<String> {
    let normalized = path.trim_start_matches('/');
    match strip_prefix {
        Some(prefix) => {
            let clean = prefix.trim_matches('/');
            if clean.is_empty() {
                return Ok(normalized.to_string());
            }
            normalized
                .strip_prefix(clean)
                .and_then(|rest| rest.strip_prefix('/'))
                .map(ToOwned::to_owned)
                .ok_or_else(|| {
                    PortFailure::Domain(Diagnostic::new(
                        "pijul_split_view_strip_prefix",
                        "pijul.split_view",
                        &format!("projected path '{normalized}' does not begin with strip_prefix '{clean}'"),
                    ))
                })
        }
        None => Ok(normalized.to_string()),
    }
}

#[derive(Default)]
struct TreeNode {
    files: BTreeMap<String, (git2::Oid, i32)>,
    dirs: BTreeMap<String, TreeNode>,
}

impl TreeNode {
    fn insert(&mut self, components: &[&str], oid: git2::Oid, mode: i32) {
        if let Some((head, tail)) = components.split_first() {
            if tail.is_empty() {
                self.files.insert((*head).to_string(), (oid, mode));
            } else {
                self.dirs
                    .entry((*head).to_string())
                    .or_default()
                    .insert(tail, oid, mode);
            }
        }
    }

    fn write_to_git(&self, repo: &git2::Repository) -> PortResult<git2::Oid> {
        let mut builder = repo
            .treebuilder(None)
            .map_err(|error| pijul_infra("git_treebuilder_failed", &error.to_string()))?;
        for (name, (oid, mode)) in &self.files {
            builder
                .insert(name, *oid, *mode)
                .map_err(|error| pijul_infra("git_tree_insert_failed", &error.to_string()))?;
        }
        for (name, child) in &self.dirs {
            let child_oid = child.write_to_git(repo)?;
            builder
                .insert(name, child_oid, git2::FileMode::Tree.into())
                .map_err(|error| pijul_infra("git_tree_insert_failed", &error.to_string()))?;
        }
        builder
            .write()
            .map_err(|error| pijul_infra("git_tree_write_failed", &error.to_string()))
    }
}

fn build_deterministic_git_tree(
    repo: &git2::Repository,
    blobs: &BTreeMap<String, (PijulEntryKind, Vec<u8>)>,
) -> PortResult<git2::Oid> {
    let mut root = TreeNode::default();
    for (path, (kind, bytes)) in blobs {
        let oid = repo
            .blob(bytes)
            .map_err(|error| pijul_infra("git_blob_failed", &error.to_string()))?;
        let mode = match kind {
            PijulEntryKind::Executable => GIT_BLOB_MODE_EXECUTABLE,
            PijulEntryKind::Regular => GIT_BLOB_MODE_REGULAR,
            PijulEntryKind::Directory | PijulEntryKind::Unsupported => continue,
        };
        let components: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        root.insert(&components, oid, mode);
    }
    root.write_to_git(repo)
}

fn validate_relative_path(path: &str) -> PortResult<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.split('/').any(|segment| {
            segment.is_empty()
                || segment == "."
                || segment == ".."
                || segment == ".pijul"
                || segment == ".git"
                || segment == ".kiln"
        })
    {
        return Err(PortFailure::Domain(Diagnostic::new(
            "pijul_delta_unsafe_path",
            "pijul.delta",
            &format!("delta path '{path}' is unsafe or targets reserved metadata"),
        )));
    }
    Ok(())
}

fn write_snapshot_entries(destination: &Path, entries: &[PijulSnapshotEntry]) -> PortResult<()> {
    fs::create_dir_all(destination).map_err(io_failure)?;
    for entry in entries {
        validate_relative_path(&entry.path)?;
        let target = destination.join(&entry.path);
        match entry.kind {
            PijulEntryKind::Directory => fs::create_dir_all(&target).map_err(io_failure)?,
            PijulEntryKind::Regular | PijulEntryKind::Executable => {
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent).map_err(io_failure)?;
                }
                fs::write(&target, &entry.bytes).map_err(io_failure)?;
                #[cfg(unix)]
                {
                    let mode = if entry.kind == PijulEntryKind::Executable {
                        0o755
                    } else {
                        0o644
                    };
                    fs::set_permissions(&target, fs::Permissions::from_mode(mode))
                        .map_err(io_failure)?;
                }
            }
            PijulEntryKind::Unsupported => {
                return Err(PortFailure::Domain(Diagnostic::new(
                    "pijul_snapshot_unsupported_entry",
                    "pijul.snapshot",
                    &format!("unsupported entry kind at '{}'", entry.path),
                )));
            }
        }
    }
    Ok(())
}

fn pijul_infra(code: &str, message: &str) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: code.to_string(),
        message: message.to_string(),
    })
}

fn io_failure(error: std::io::Error) -> PortFailure {
    PortFailure::Infrastructure(InfrastructureFailure {
        code: "pijul_delta_io".to_string(),
        message: error.to_string(),
    })
}

#[derive(Debug)]
enum SaveChangeError {
    Store(Box<libpijul::changestore::filesystem::Error>),
    Change(Box<libpijul::change::ChangeError>),
}

impl std::fmt::Display for SaveChangeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Store(error) => write!(formatter, "{error}"),
            Self::Change(error) => write!(formatter, "{error}"),
        }
    }
}

impl From<libpijul::changestore::filesystem::Error> for SaveChangeError {
    fn from(error: libpijul::changestore::filesystem::Error) -> Self {
        Self::Store(Box::new(error))
    }
}

impl From<libpijul::change::ChangeError> for SaveChangeError {
    fn from(error: libpijul::change::ChangeError) -> Self {
        Self::Change(Box::new(error))
    }
}
