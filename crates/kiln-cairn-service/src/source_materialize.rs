//! Exact Git tree materialization without checkout hooks or source execution.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use git2::{Oid, Repository, Tree};
use kiln_adapter_git::{GitSourceProfile, LocalGitAdapter, resolve_and_acquire};
use kiln_ci_core::source::SourceResolution;
use kiln_types::ProviderProfileId;
use kiln_review_service::files;

const MAX_TREE_DEPTH: usize = 128;

/// Materialize only one admitted Git revision; no checkout hooks or source code run.
pub fn materialize_exact(
    backing: &Path,
    revision: &str,
    limits: &kiln_ci_core::source::GitSnapshotLimits,
    destination: &Path,
) -> Result<SourceResolution, String> {
    files::directory(backing)?;
    let provider =
        ProviderProfileId::new("web-worker-git-v1").map_err(|_| "worker source profile invalid")?;
    let adapter = LocalGitAdapter::new(
        backing.to_path_buf(),
        revision.to_owned(),
        GitSourceProfile::pinned_local(provider.clone(), limits.clone()),
    )
    .map_err(|_| "worker source admission failed")?;
    let resolution =
        resolve_and_acquire(&adapter, provider).map_err(|_| "worker snapshot admission failed")?;
    if resolution.exact_revision.native_id.as_str() != revision {
        return Err("worker source binding mismatch".into());
    }
    let repository = Repository::open(backing).map_err(|_| "worker repository unavailable")?;
    let commit = repository
        .find_commit(Oid::from_str(revision).map_err(|_| "worker commit invalid")?)
        .map_err(|_| "worker commit unavailable")?;
    let tree = commit
        .tree()
        .map_err(|_| "worker source tree unavailable")?;
    validate_tree(&repository, &tree, 0, 0, limits.max_path_bytes)?;
    files::create_private(destination)?;
    materialize(&repository, &tree, destination)?;
    Ok(resolution)
}

fn validate_tree(
    repository: &Repository,
    tree: &Tree<'_>,
    prefix: usize,
    depth: usize,
    maximum_path: usize,
) -> Result<(), String> {
    if depth > MAX_TREE_DEPTH {
        return Err("worker source tree depth exceeded".into());
    }
    for entry in tree {
        let name = entry
            .name()
            .map_err(|_| "worker source path encoding denied")?;
        let bytes = prefix
            .checked_add(name.len())
            .ok_or("worker source path overflow")?;
        if name.is_empty()
            || name == "."
            || name == ".."
            || name.eq_ignore_ascii_case(".git")
            || name.contains(['/', '\\', '\0'])
            || bytes > maximum_path
        {
            return Err("worker source path denied".into());
        }
        match entry.filemode() {
            0o040_000 => validate_tree(
                repository,
                &repository
                    .find_tree(entry.id())
                    .map_err(|_| "worker source tree unavailable")?,
                bytes + 1,
                depth + 1,
                maximum_path,
            )?,
            0o100_644 | 0o100_755 => {}
            _ => return Err("worker source links and special files denied".into()),
        }
    }
    Ok(())
}

fn materialize(repository: &Repository, tree: &Tree<'_>, destination: &Path) -> Result<(), String> {
    for entry in tree {
        let path = destination.join(
            entry
                .name()
                .map_err(|_| "worker source path encoding denied")?,
        );
        if entry.filemode() == 0o040_000 {
            files::create_private(&path)?;
            materialize(
                repository,
                &repository
                    .find_tree(entry.id())
                    .map_err(|_| "worker source tree unavailable")?,
                &path,
            )?;
        } else {
            let blob = repository
                .find_blob(entry.id())
                .map_err(|_| "worker source blob unavailable")?;
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(|_| "worker source materialization failed")?;
            file.write_all(blob.content())
                .map_err(|_| "worker source materialization failed")?;
            file.set_permissions(fs::Permissions::from_mode(
                if entry.filemode() == 0o100_755 {
                    0o700
                } else {
                    0o600
                },
            ))
            .map_err(|_| "worker source permissions failed")?;
        }
    }
    Ok(())
}
