use std::io::Read as _;
use std::io::Write as _;
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::fs::PermissionsExt as _;

/// Modes of a published, immutable input.
pub(super) const SEALED_FILE: u32 = 0o444;
pub(super) const SEALED_EXECUTABLE: u32 = 0o555;
const SEALED_DIRECTORY: u32 = 0o555;
/// Modes of an attempt's writable overlay.
pub(super) const WRITABLE_FILE: u32 = 0o644;
pub(super) const WRITABLE_EXECUTABLE: u32 = 0o755;
pub(super) const WRITABLE_DIRECTORY: u32 = 0o755;
/// Bounded traversal limit for local materialization trees.
const MAX_WALK_ENTRIES: usize = 65_536;

/// Best-effort removal of a failed preparing directory, preserving the primary
/// failure message and appending any cleanup failure.
pub(super) fn discard_with_error(path: &std::path::Path, error: String) -> String {
    let unlock_err = make_writable(path).err();
    let remove_err = std::fs::remove_dir_all(path).err();
    match (unlock_err, remove_err) {
        (None, None) => error,
        (Some(unlock), None) => format!("{error} (cleanup unlock failed: {unlock})"),
        (None, Some(remove)) => format!("{error} (cleanup removal failed: {remove})"),
        (Some(unlock), Some(remove)) => {
            format!("{error} (cleanup unlock failed: {unlock}; removal failed: {remove})")
        }
    }
}

pub(super) fn make_writable(root: &std::path::Path) -> std::io::Result<()> {
    let mut stack = vec![root.to_path_buf()];
    let mut visited = 0usize;
    while let Some(path) = stack.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        if !metadata.is_dir() {
            continue;
        }
        std::fs::set_permissions(
            &path,
            std::fs::Permissions::from_mode(super::record::PRIVATE_DIRECTORY),
        )?;
        for child in std::fs::read_dir(&path)? {
            visited = visited.saturating_add(1);
            if visited > MAX_WALK_ENTRIES || stack.len() >= MAX_WALK_ENTRIES {
                return Err(std::io::Error::other(
                    "materialization tree exceeds traversal bound",
                ));
            }
            stack.push(child?.path());
        }
    }
    Ok(())
}

/// Validate a destination as a relative path of normal components.
pub(in crate::jobrunner) fn relative_normal(
    destination: &str,
    label: &str,
) -> Result<std::path::PathBuf, String> {
    let path = std::path::Path::new(destination);
    if destination.is_empty()
        || !path
            .components()
            .all(|component| matches!(component, std::path::Component::Normal(_)))
    {
        return Err(format!("unsafe {label} destination {destination:?}"));
    }
    Ok(path.to_path_buf())
}

/// A planned destination as a relative path of normal components.
pub(super) fn relative(destination: &str) -> Result<std::path::PathBuf, String> {
    relative_normal(destination, "planned")
}

/// Write every planned entry with create-new, in writable modes.
pub(super) fn write_entries(
    root: &std::path::Path,
    entries: &[kiln_review_core::projection::materialization::PlannedEntry],
    mut bytes: impl FnMut(
        &kiln_review_core::projection::materialization::PlannedEntry,
    ) -> Result<Vec<u8>, String>,
) -> Result<(), String> {
    for entry in entries {
        let path = root.join(relative(&entry.destination)?);
        if let Some(parent) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(WRITABLE_DIRECTORY)
                .create(parent)
                .map_err(|error| error.to_string())?;
        }
        let content = bytes(entry)?;
        let mode = if entry.executable {
            WRITABLE_EXECUTABLE
        } else {
            WRITABLE_FILE
        };
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(|error| format!("{}: {error}", entry.destination))?;
        file.write_all(&content)
            .map_err(|error| format!("{}: {error}", entry.destination))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// The bytes of a planned Git blob, verified against its object identity.
pub(super) fn blob(
    repository: &git2::Repository,
    entry: &kiln_review_core::projection::materialization::PlannedEntry,
) -> Result<Vec<u8>, String> {
    let oid = blob_oid(entry)?;
    let blob = repository
        .find_blob(oid)
        .map_err(|_| format!("{}: object {oid} is unavailable", entry.destination))?;
    let identity = git2::Oid::hash_object(git2::ObjectType::Blob, blob.content())
        .map_err(|error| error.to_string())?;
    if identity != oid {
        return Err(format!(
            "{}: object {oid} does not match its content",
            entry.destination
        ));
    }
    Ok(blob.content().to_vec())
}

fn blob_oid(
    entry: &kiln_review_core::projection::materialization::PlannedEntry,
) -> Result<git2::Oid, String> {
    if entry.object.provider_namespace.as_str() != "git"
        || entry.object.native_kind.as_str() != "blob"
    {
        return Err(format!(
            "{}: eager local materialization reads Git blobs only",
            entry.destination
        ));
    }
    git2::Oid::from_str(entry.object.native_id.as_str())
        .map_err(|_| format!("{}: malformed Git object id", entry.destination))
}

/// Make a complete input immutable: read-only files and directories.
pub(super) fn seal(
    root: &std::path::Path,
    entries: &[kiln_review_core::projection::materialization::PlannedEntry],
) -> Result<(), String> {
    for entry in entries {
        let mode = if entry.executable {
            SEALED_EXECUTABLE
        } else {
            SEALED_FILE
        };
        std::fs::set_permissions(
            root.join(relative(&entry.destination)?),
            std::fs::Permissions::from_mode(mode),
        )
        .map_err(|error| error.to_string())?;
    }
    seal_directories(root)
}

fn seal_directories(root: &std::path::Path) -> Result<(), String> {
    let mut stack = vec![root.to_path_buf()];
    let mut dirs = Vec::new();
    while let Some(directory) = stack.pop() {
        if dirs.len() >= MAX_WALK_ENTRIES {
            return Err("materialization directory tree exceeds traversal bound".into());
        }
        dirs.push(directory.clone());
        for child in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let path = child.map_err(|error| error.to_string())?.path();
            let is_dir = std::fs::symlink_metadata(&path)
                .map_err(|error| error.to_string())?
                .is_dir();
            if is_dir {
                if stack.len() >= MAX_WALK_ENTRIES {
                    return Err("materialization directory tree exceeds traversal bound".into());
                }
                stack.push(path);
            }
        }
    }
    for directory in dirs.into_iter().rev() {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(SEALED_DIRECTORY))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// A reused input must hold exactly the planned entries with sealed modes and
/// contents matching their objects.
pub(super) fn verify_input(
    root: &std::path::Path,
    plan: &kiln_review_core::projection::materialization::MaterializationPlan,
) -> Result<(), String> {
    let mut found = list_files(root)?;
    found.sort();
    let mut planned: Vec<String> = plan
        .entries()
        .iter()
        .map(|entry| entry.destination.clone())
        .collect();
    planned.sort();
    if found != planned {
        return Err("a reused input holds other entries than its plan".into());
    }
    for entry in plan.entries() {
        let path = root.join(relative(&entry.destination)?);
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
        let mode = if entry.executable {
            SEALED_EXECUTABLE
        } else {
            SEALED_FILE
        };
        let content = read_file(&path)?;
        let identity = git2::Oid::hash_object(git2::ObjectType::Blob, &content)
            .map_err(|error| error.to_string())?;
        if !metadata.is_file() || metadata.mode() & 0o7777 != mode || identity != blob_oid(entry)? {
            return Err(format!(
                "{}: a reused input differs from its plan",
                entry.destination
            ));
        }
    }
    Ok(())
}

pub(super) fn list_files(root: &std::path::Path) -> Result<Vec<String>, String> {
    let mut stack = vec![root.to_path_buf()];
    let mut found = Vec::new();
    while let Some(directory) = stack.pop() {
        for child in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let path = child.map_err(|error| error.to_string())?.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if metadata.is_dir() {
                if stack.len() >= MAX_WALK_ENTRIES {
                    return Err("materialization directory tree exceeds traversal bound".into());
                }
                stack.push(path);
            } else {
                let name = path
                    .strip_prefix(root)
                    .map_err(|error| error.to_string())?
                    .to_str()
                    .ok_or("a materialized path is not UTF-8")?;
                if found.len() >= MAX_WALK_ENTRIES {
                    return Err("materialization entry count exceeds traversal bound".into());
                }
                found.push(name.to_owned());
            }
        }
    }
    Ok(found)
}

/// Read a regular file without following a final symbolic link.
pub(in crate::jobrunner) fn read_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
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
