use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;

/// Git tree entry modes of the entry kinds a candidate can hold.
const MODE_FILE: i32 = 0o100_644;
const MODE_EXECUTABLE: i32 = 0o100_755;
const MODE_SYMLINK: i32 = 0o120_000;

/// Every blob of `tree` as a source entry, in path order.
pub(super) fn listing(
    tree: &git2::Tree<'_>,
) -> Result<Vec<kiln_review_core::projection::SourceEntry>, String> {
    let max_entries = kiln_review_core::projection::writeback::MAX_OBSERVED_FILES;
    let mut entries = Vec::new();
    let mut fault = None;
    tree.walk(git2::TreeWalkMode::PreOrder, |root, entry| {
        if entry.kind() != Some(git2::ObjectType::Blob) {
            return git2::TreeWalkResult::Ok;
        }
        let kind = match entry.filemode() {
            MODE_FILE => kiln_review_core::projection::EntryKind::File,
            MODE_EXECUTABLE => kiln_review_core::projection::EntryKind::Executable,
            MODE_SYMLINK => kiln_review_core::projection::EntryKind::Symlink,
            _ => {
                fault = Some("the candidate tree holds an unsupported entry mode".to_string());
                return git2::TreeWalkResult::Abort;
            }
        };
        let Ok(name) = entry.name() else {
            fault = Some("a candidate tree name is not UTF-8".to_string());
            return git2::TreeWalkResult::Abort;
        };
        if entries.len() >= max_entries {
            fault = Some("the candidate tree exceeds the observation bound".to_string());
            return git2::TreeWalkResult::Abort;
        }
        match kiln_types::ExternalRef::new("git", "blob", &entry.id().to_string()) {
            Ok(object) => entries.push(kiln_review_core::projection::SourceEntry {
                path: format!("{root}{name}"),
                object,
                kind,
            }),
            Err(error) => {
                fault = Some(error.message);
                return git2::TreeWalkResult::Abort;
            }
        }
        git2::TreeWalkResult::Ok
    })
    .map_err(|error| fault.clone().unwrap_or_else(|| error.to_string()))?;
    if let Some(fault) = fault {
        return Err(fault);
    }
    entries.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(entries)
}

pub(super) fn file_mode(kind: kiln_review_core::projection::EntryKind) -> Result<git2::FileMode, String> {
    match kind {
        kiln_review_core::projection::EntryKind::File => Ok(git2::FileMode::Blob),
        kiln_review_core::projection::EntryKind::Executable => Ok(git2::FileMode::BlobExecutable),
        kiln_review_core::projection::EntryKind::Symlink => {
            Err("symbolic links cannot be written back".into())
        }
    }
}

pub(super) fn blob_ref(bytes: &[u8]) -> Result<kiln_types::ExternalRef, String> {
    let oid =
        git2::Oid::hash_object(git2::ObjectType::Blob, bytes).map_err(|error| error.to_string())?;
    kiln_types::ExternalRef::new("git", "blob", &oid.to_string())
        .map_err(|error| error.message)
}

pub(super) fn git_oid(
    reference: &kiln_types::ExternalRef,
    kind: &str,
) -> Result<git2::Oid, String> {
    if reference.provider_namespace.as_str() != "git" || reference.native_kind.as_str() != kind {
        return Err(format!("expected a Git {kind}"));
    }
    git2::Oid::from_str(reference.native_id.as_str())
        .map_err(|_| format!("malformed Git {kind} id"))
}

/// An overlay destination as a relative path of normal components.
pub(super) fn relative(destination: &str) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(destination);
    if destination.is_empty()
        || !path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return Err(format!("unsafe overlay destination {destination:?}"));
    }
    Ok(path.to_path_buf())
}

/// Read a regular file without following a final symbolic link.
pub(super) fn read_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    Ok(bytes)
}

pub(super) fn diagnostics(errors: Vec<kiln_types::Diagnostic>) -> String {
    errors
        .into_iter()
        .map(|error| format!("{}: {}", error.code, error.message))
        .collect::<Vec<_>>()
        .join("; ")
}
