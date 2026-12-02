//! Git and Jujutsu object-store opening, commit/tree resolution, and raw blob reading.

fn directory(
    policy: &super::super::model::SourcePolicy,
) -> Result<std::path::PathBuf, &'static str> {
    let root = super::reject_symlink(&policy.path)?;
    let worktree = root.join(".git");
    let is_worktree_directory = std::fs::symlink_metadata(&worktree)
        .is_ok_and(|metadata| metadata.is_dir() && !metadata.file_type().is_symlink());
    if is_worktree_directory {
        return Ok(worktree);
    }
    if policy.kind == "git" {
        if std::fs::symlink_metadata(root.join("HEAD")).is_ok() {
            return Ok(root);
        }
        return Err("source path is not a Git repository or worktree");
    }
    let backend = root.join(".jj").join("repo").join("store").join("git");
    if std::fs::symlink_metadata(backend.join("HEAD")).is_ok() {
        return Ok(backend);
    }
    Err("source path has no Git-visible Jujutsu store or head")
}

pub(in crate::sources) fn open(
    policy: &super::super::model::SourcePolicy,
) -> Result<git2::Repository, &'static str> {
    let dir = directory(policy)?;
    git2::Repository::open_ext(
        &dir,
        git2::RepositoryOpenFlags::NO_SEARCH | git2::RepositoryOpenFlags::NO_DOTGIT,
        std::iter::empty::<&std::ffi::OsStr>(),
    )
    .map_err(|_| "source repository could not be opened")
}

pub(in crate::sources) fn head(repository: &git2::Repository) -> Result<git2::Oid, &'static str> {
    repository
        .head()
        .and_then(|reference| reference.peel_to_commit())
        .map(|commit| commit.id())
        .map_err(|_| "source repository has no resolvable head commit")
}

pub(in crate::sources) fn commit<'repo>(
    repository: &'repo git2::Repository,
    revision: &str,
) -> Result<git2::Commit<'repo>, &'static str> {
    if revision.is_empty() {
        let oid = head(repository)?;
        return bounded_commit(repository, oid);
    }
    if !super::super::util::is_revision(revision) {
        return Err("revision is not an exact 40-character commit id");
    }
    let oid = git2::Oid::from_str(revision).map_err(|_| "revision is not an exact commit id")?;
    bounded_commit(repository, oid)
}

pub(in crate::sources) fn bounded_commit(
    repository: &git2::Repository,
    oid: git2::Oid,
) -> Result<git2::Commit<'_>, &'static str> {
    let (size, kind) = repository
        .odb()
        .and_then(|odb| odb.read_header(oid))
        .map_err(|_| "revision is not an available object")?;
    if kind != git2::ObjectType::Commit || size > super::super::MAX_COMMIT_BYTES {
        return Err("revision is not a bounded commit object");
    }
    repository
        .find_commit(oid)
        .map_err(|_| "revision is not an available commit")
}

pub(in crate::sources) fn tree<'repo>(
    repository: &'repo git2::Repository,
    commit_obj: &git2::Commit<'repo>,
) -> Result<git2::Tree<'repo>, &'static str> {
    let (size, kind) = repository
        .odb()
        .and_then(|odb| odb.read_header(commit_obj.tree_id()))
        .map_err(|_| "revision tree is unavailable")?;
    if kind != git2::ObjectType::Tree || size > super::super::MAX_TREE_BYTES {
        return Err("revision tree exceeds its bound");
    }
    repository
        .find_tree(commit_obj.tree_id())
        .map_err(|_| "revision tree is unavailable")
}

pub(super) fn commit_error(revision: &str) -> Result<crate::engine::ApiResponse, String> {
    if !revision.is_empty() {
        crate::engine::api::error(400, "source_revision_invalid")
    } else {
        crate::engine::api::error(503, "source_unavailable")
    }
}

pub(in crate::sources) fn read_blob_bytes(
    repository: &git2::Repository,
    tree_obj: &git2::Tree<'_>,
    relative_path: &str,
) -> Result<Vec<u8>, String> {
    let entry = tree_obj
        .get_path(std::path::Path::new(relative_path))
        .map_err(|_| "source_path_missing".to_string())?;
    if entry.kind() != Some(git2::ObjectType::Blob) || entry.filemode() == 0o120000 {
        return Err("source_path_missing".into());
    }
    let (size, kind) = repository
        .odb()
        .and_then(|odb| odb.read_header(entry.id()))
        .map_err(|_| "source_unavailable".to_string())?;
    if kind != git2::ObjectType::Blob {
        return Err("source_path_missing".into());
    }
    if size > super::super::MAX_FILE_BYTES {
        return Err("source_file_too_large".into());
    }
    let blob = repository
        .find_blob(entry.id())
        .map_err(|_| "source_unavailable".to_string())?;
    Ok(blob.content().to_vec())
}

pub(in crate::sources) fn raw_file(
    policy: &super::super::model::SourcePolicy,
    revision: &str,
    components: &[&str],
) -> Result<Vec<u8>, String> {
    let repository = open(policy).map_err(|_| "source_unavailable".to_string())?;
    let commit_obj = commit(&repository, revision).map_err(|_| "source_unavailable".to_string())?;
    let tree_obj = tree(&repository, &commit_obj).map_err(|_| "source_unavailable".to_string())?;
    read_blob_bytes(&repository, &tree_obj, &components.join("/"))
}
