use base64::Engine as _;
use std::os::unix::fs::MetadataExt as _;

#[derive(Debug)]
pub struct CaptureRequest<'a> {
    pub repository_path: &'a std::path::Path,
    pub project_id: String,
    pub reference: String,
    pub base_revision: String,
    pub includes: &'a [String],
    pub deletes: &'a [String],
}

/// Only explicitly selected files are read. Neither index nor refs are written.
pub fn capture(request: CaptureRequest<'_>) -> Result<super::SnapshotManifest, String> {
    let CaptureRequest {
        repository_path,
        project_id,
        reference,
        base_revision,
        includes,
        deletes,
    } = request;
    let total_entries = includes.len().saturating_add(deletes.len());
    if total_entries == 0 || total_entries > super::MAX_SNAPSHOT_FILES {
        return Err("snapshot_entry_bound".into());
    }
    let repository =
        git2::Repository::open(repository_path).map_err(|_| "snapshot_repository_unavailable")?;
    let root = repository.workdir().ok_or("snapshot_worktree_required")?;
    if head_revision(&repository)? != base_revision {
        return Err("snapshot_base_is_not_head".into());
    }
    let base = repository
        .find_commit(git2::Oid::from_str(&base_revision).map_err(|_| "snapshot_base_invalid")?)
        .map_err(|_| "snapshot_base_unavailable")?;
    let tree = base.tree().map_err(|_| "snapshot_base_unavailable")?;
    let mut paths = std::collections::BTreeSet::new();
    let mut files = Vec::with_capacity(total_entries);
    let observed = capture_includes(&repository, root, includes, &mut paths, &mut files)?;
    capture_deletes(root, &tree, deletes, &mut paths, &mut files)?;
    revalidate_observed(root, &observed, &files)?;
    for path in deletes {
        if !absent_without_links(root, path)? {
            return Err("snapshot_delete_changed".into());
        }
    }
    if head_revision(&repository)? != base_revision {
        return Err("snapshot_base_changed".into());
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let manifest = super::SnapshotManifest {
        schema: "kiln.dirty-snapshot.v1".into(),
        project_id,
        reference,
        base_revision,
        files,
    };
    manifest.admit()?;
    Ok(manifest)
}

fn head_revision(repository: &git2::Repository) -> Result<String, String> {
    Ok(repository
        .head()
        .and_then(|h| h.peel_to_commit())
        .map_err(|_| "snapshot_head_unavailable")?
        .id()
        .to_string())
}

fn capture_includes(
    repository: &git2::Repository,
    root: &std::path::Path,
    includes: &[String],
    paths: &mut std::collections::BTreeSet<String>,
    files: &mut impl core::iter::Extend<super::SnapshotFile>,
) -> Result<Vec<(String, std::fs::Metadata)>, String> {
    let mut observed = Vec::with_capacity(includes.len());
    let mut total = 0usize;
    for path in includes {
        if !super::safe_path(path) || !paths.insert(path.clone()) {
            return Err("snapshot_path_invalid".into());
        }
        // Ignored input is never discovered or implicitly included; even explicit secrets
        // marked ignored require removing that ignore policy before submission.
        if repository
            .is_path_ignored(std::path::Path::new(path))
            .map_err(|_| "snapshot_ignore_unavailable")?
        {
            return Err("snapshot_ignored_path_denied".into());
        }
        let full = root.join(path);
        let before = std::fs::symlink_metadata(&full).map_err(|_| "snapshot_file_unavailable")?;
        let remaining = super::MAX_SNAPSHOT_BYTES.saturating_sub(total);
        let bytes = crate::worker::files::artifact(root, std::path::Path::new(path), remaining)?;
        let again = crate::worker::files::artifact(root, std::path::Path::new(path), remaining)?;
        let after = std::fs::symlink_metadata(&full).map_err(|_| "snapshot_file_changed")?;
        if !before.is_file()
            || before.nlink() != 1
            || !metadata_matches(&before, &after)
            || bytes != again
        {
            return Err("snapshot_file_changed".into());
        }
        total = total
            .checked_add(bytes.len())
            .ok_or("snapshot_byte_bound")?;
        observed.push((path.clone(), before));
        files.extend(core::iter::once(super::SnapshotFile {
            path: path.clone(),
            executable: after.mode() & 0o111 != 0,
            body_base64: Some(base64::engine::general_purpose::STANDARD.encode(bytes)),
        }));
    }
    Ok(observed)
}

fn capture_deletes(
    root: &std::path::Path,
    tree: &git2::Tree<'_>,
    deletes: &[String],
    paths: &mut std::collections::BTreeSet<String>,
    files: &mut impl core::iter::Extend<super::SnapshotFile>,
) -> Result<(), String> {
    for path in deletes {
        if !super::safe_path(path)
            || !paths.insert(path.clone())
            || tree.get_path(std::path::Path::new(path)).is_err()
            || !absent_without_links(root, path)?
        {
            return Err("snapshot_delete_invalid".into());
        }
        files.extend(core::iter::once(super::SnapshotFile {
            path: path.clone(),
            executable: false,
            body_base64: None,
        }));
    }
    Ok(())
}

fn revalidate_observed(
    root: &std::path::Path,
    observed: &[(String, std::fs::Metadata)],
    files: &[super::SnapshotFile],
) -> Result<(), String> {
    // Revalidate all selections together, not just during each individual read.
    for (path, before) in observed {
        let file = files
            .iter()
            .find(|f| &f.path == path)
            .ok_or("snapshot_file_changed")?;
        let expected = base64::engine::general_purpose::STANDARD
            .decode(file.body_base64.as_ref().ok_or("snapshot_file_changed")?)
            .map_err(|_| "snapshot_encoding_invalid")?;
        let current = crate::worker::files::artifact(
            root,
            std::path::Path::new(path),
            super::MAX_SNAPSHOT_BYTES,
        )?;
        let after =
            std::fs::symlink_metadata(root.join(path)).map_err(|_| "snapshot_file_changed")?;
        if current != expected || !metadata_matches(before, &after) {
            return Err("snapshot_file_changed".into());
        }
    }
    Ok(())
}

fn metadata_matches(before: &std::fs::Metadata, after: &std::fs::Metadata) -> bool {
    before.ino() == after.ino()
        && before.dev() == after.dev()
        && before.mode() == after.mode()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
}

fn absent_without_links(root: &std::path::Path, relative: &str) -> Result<bool, String> {
    let mut path = root.to_owned();
    for component in relative.split('/') {
        path.push(component);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(true),
            Err(_) => return Err("snapshot_delete_unavailable".into()),
        }
    }
    Ok(false)
}
