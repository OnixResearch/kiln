use base64::Engine as _;

const MAX_TREE_DEPTH: usize = 128;

#[derive(Debug)]
pub struct SyntheticRepository {
    pub root: tempfile::TempDir,
    pub repository_path: std::path::PathBuf,
    pub revision: String,
}

/// Copy only bounded base-tree objects, not history, refs, config, or the worktree.
/// The original repository is opened read-only; all Git writes target private storage.
pub fn reconstruct(
    base_path: &std::path::Path,
    manifest: &super::SnapshotManifest,
    limits: &kiln_ci_core::source::GitSnapshotLimits,
) -> Result<SyntheticRepository, String> {
    manifest.admit()?;
    let source =
        git2::Repository::open(base_path).map_err(|_| "snapshot_repository_unavailable")?;
    let base_id =
        git2::Oid::from_str(&manifest.base_revision).map_err(|_| "snapshot_base_invalid")?;
    let base = source
        .find_commit(base_id)
        .map_err(|_| "snapshot_base_unavailable")?;
    let tree = base.tree().map_err(|_| "snapshot_tree_unavailable")?;
    let root = tempfile::Builder::new()
        .prefix("kiln-snapshot-")
        .tempdir()
        .map_err(|_| "snapshot_storage_unavailable")?;
    let repository_path = root.path().join("objects.git");
    let target = git2::Repository::init_bare(&repository_path)
        .map_err(|_| "snapshot_storage_unavailable")?;
    let mut budget = TreeBudget {
        limits,
        entries: 0,
        bytes: 0,
    };
    copy_tree(&source, &target, tree.id(), &mut budget)?;
    copy_base_commit(&source, &target, base_id)?;
    let result_tree = apply_manifest_to_tree(&target, tree.id(), manifest, limits)?;
    budget.entries = 0;
    budget.bytes = 0;
    copy_tree(&target, &target, result_tree.id(), &mut budget)?;
    let revision = commit_synthetic(&target, base_id, manifest, &result_tree)?;
    Ok(SyntheticRepository {
        root,
        repository_path,
        revision,
    })
}

fn copy_base_commit(
    source: &git2::Repository,
    target: &git2::Repository,
    base_id: git2::Oid,
) -> Result<(), String> {
    let source_odb = source.odb().map_err(|_| "snapshot_object_unavailable")?;
    let object = source_odb
        .read(base_id)
        .map_err(|_| "snapshot_object_unavailable")?;
    if object.data().len() > super::MAX_SNAPSHOT_BYTES {
        return Err("snapshot_commit_bound".into());
    }
    target
        .odb()
        .and_then(|odb| odb.write(object.kind(), object.data()))
        .map_err(|_| "snapshot_object_unavailable")?;
    Ok(())
}

fn apply_manifest_to_tree<'repo>(
    target: &'repo git2::Repository,
    base_tree_id: git2::Oid,
    manifest: &super::SnapshotManifest,
    limits: &kiln_ci_core::source::GitSnapshotLimits,
) -> Result<git2::Tree<'repo>, String> {
    let mut index = git2::Index::new().map_err(|_| "snapshot_index_failed")?;
    index
        .read_tree(
            &target
                .find_tree(base_tree_id)
                .map_err(|_| "snapshot_tree_unavailable")?,
        )
        .map_err(|_| "snapshot_index_failed")?;
    for file in &manifest.files {
        if let Some(body) = &file.body_base64 {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(body)
                .map_err(|_| "snapshot_encoding_invalid")?;
            if bytes.len() > limits.max_file_bytes {
                return Err("snapshot_file_bound".into());
            }
            let file_size = u32::try_from(bytes.len()).map_err(|_| "snapshot_file_bound")?;
            let id = target.blob(&bytes).map_err(|_| "snapshot_blob_failed")?;
            index
                .add(&git2::IndexEntry {
                    ctime: git2::IndexTime::new(0, 0),
                    mtime: git2::IndexTime::new(0, 0),
                    dev: 0,
                    ino: 0,
                    mode: if file.executable { 0o100755 } else { 0o100644 },
                    uid: 0,
                    gid: 0,
                    file_size,
                    id,
                    flags: 0,
                    flags_extended: 0,
                    path: file.path.as_bytes().to_vec(),
                })
                .map_err(|_| "snapshot_path_conflict")?;
        } else {
            index
                .remove_path(std::path::Path::new(&file.path))
                .map_err(|_| "snapshot_delete_invalid")?;
        }
    }
    let tree_id = index
        .write_tree_to(target)
        .map_err(|_| "snapshot_tree_failed")?;
    if tree_id == base_tree_id {
        return Err("snapshot_has_no_changes".into());
    }
    target
        .find_tree(tree_id)
        .map_err(|_| "snapshot_tree_failed".into())
}

fn commit_synthetic(
    target: &git2::Repository,
    base_id: git2::Oid,
    manifest: &super::SnapshotManifest,
    result_tree: &git2::Tree<'_>,
) -> Result<String, String> {
    let signature = git2::Signature::new(
        "Kiln dirty snapshot",
        "snapshot@kiln.invalid",
        &git2::Time::new(0, 0),
    )
    .map_err(|_| "snapshot_signature_failed")?;
    let parent = target
        .find_commit(base_id)
        .map_err(|_| "snapshot_base_unavailable")?;
    let message = format!(
        "Kiln explicit dirty snapshot v1\n\nmanifest-blake3: {}\nbase: {}\n",
        manifest.identity()?,
        manifest.base_revision
    );
    target
        .commit(
            None,
            &signature,
            &signature,
            &message,
            result_tree,
            &[&parent],
        )
        .map(|oid| oid.to_string())
        .map_err(|_| "snapshot_commit_failed".into())
}

struct TreeBudget<'a> {
    limits: &'a kiln_ci_core::source::GitSnapshotLimits,
    entries: usize,
    bytes: usize,
}

struct TreeFrame {
    oid: git2::Oid,
    depth: usize,
    prefix: usize,
}

fn copy_tree(
    source: &git2::Repository,
    target: &git2::Repository,
    root_tree_id: git2::Oid,
    budget: &mut TreeBudget<'_>,
) -> Result<(), String> {
    let is_cross_repo = source.path() != target.path();
    let max_frames = budget.limits.max_entries.saturating_add(1);
    let mut stack = Vec::with_capacity(max_frames.min(64));
    let mut tree_oids = Vec::with_capacity(max_frames.min(64));
    stack.push(TreeFrame {
        oid: root_tree_id,
        depth: 0,
        prefix: 0,
    });
    while let Some(frame) = stack.pop() {
        if frame.depth > MAX_TREE_DEPTH {
            return Err("snapshot_depth_bound".into());
        }
        let tree = source
            .find_tree(frame.oid)
            .map_err(|_| "snapshot_tree_unavailable")?;
        if is_cross_repo {
            if tree_oids.len() >= max_frames {
                return Err("snapshot_entry_bound".into());
            }
            tree_oids.push(frame.oid);
        }
        for entry in &tree {
            let name = entry.name().map_err(|_| "snapshot_path_invalid")?;
            if !super::safe_path(name) || frame.prefix + name.len() > budget.limits.max_path_bytes {
                return Err("snapshot_path_invalid".into());
            }
            budget.entries = budget
                .entries
                .checked_add(1)
                .ok_or("snapshot_entry_bound")?;
            if budget.entries > budget.limits.max_entries {
                return Err("snapshot_entry_bound".into());
            }
            if entry.filemode() == 0o040000 {
                if stack.len() >= max_frames {
                    return Err("snapshot_entry_bound".into());
                }
                stack.push(TreeFrame {
                    oid: entry.id(),
                    depth: frame.depth + 1,
                    prefix: frame.prefix + name.len() + 1,
                });
            } else if matches!(entry.filemode(), 0o100644 | 0o100755) {
                copy_blob_entry(source, target, entry.id(), is_cross_repo, budget)?;
            } else {
                return Err("snapshot_links_denied".into());
            }
        }
    }
    if is_cross_repo {
        write_copied_trees(source, target, &tree_oids)?;
    }
    Ok(())
}

fn copy_blob_entry(
    source: &git2::Repository,
    target: &git2::Repository,
    blob_id: git2::Oid,
    is_cross_repo: bool,
    budget: &mut TreeBudget<'_>,
) -> Result<(), String> {
    let blob = source
        .find_blob(blob_id)
        .map_err(|_| "snapshot_blob_unavailable")?;
    budget.bytes = budget
        .bytes
        .checked_add(blob.size())
        .ok_or("snapshot_total_bound")?;
    if blob.size() > budget.limits.max_file_bytes || budget.bytes > budget.limits.max_total_bytes {
        return Err("snapshot_total_bound".into());
    }
    if is_cross_repo {
        target
            .blob(blob.content())
            .map_err(|_| "snapshot_blob_failed")?;
    }
    Ok(())
}

fn write_copied_trees(
    source: &git2::Repository,
    target: &git2::Repository,
    tree_oids: &[git2::Oid],
) -> Result<(), String> {
    let source_odb = source.odb().map_err(|_| "snapshot_object_unavailable")?;
    let target_odb = target.odb().map_err(|_| "snapshot_tree_failed")?;
    for &oid in tree_oids.iter().rev() {
        let object = source_odb
            .read(oid)
            .map_err(|_| "snapshot_object_unavailable")?;
        target_odb
            .write(object.kind(), object.data())
            .map_err(|_| "snapshot_tree_failed")?;
    }
    Ok(())
}
