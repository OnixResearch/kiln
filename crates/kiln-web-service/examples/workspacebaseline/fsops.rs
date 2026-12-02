use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};

const MAX_WALK_ENTRIES: usize = 16_384;

/// The store a published input lives in: `<store>/inputs/<identity>`.
pub(super) fn store_of(input: &std::path::Path) -> super::types::Result<std::path::PathBuf> {
    Ok(input
        .parent()
        .and_then(std::path::Path::parent)
        .ok_or("an input is outside its store")?
        .to_path_buf())
}

pub(super) fn snapshot(root: &std::path::Path) -> super::types::Result<super::types::Snapshot> {
    let mut found = Vec::with_capacity(64);
    let mut stack = Vec::with_capacity(64);
    stack.push(root.to_path_buf());
    for _ in 0..MAX_WALK_ENTRIES {
        let Some(directory) = stack.pop() else {
            break;
        };
        for child in std::fs::read_dir(&directory)? {
            let path = child?.path();
            let metadata = std::fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                if stack.len() >= MAX_WALK_ENTRIES {
                    return Err("materialized tree exceeds walk bound".into());
                }
                stack.push(path);
            } else {
                if found.len() >= MAX_WALK_ENTRIES {
                    return Err("materialized file count exceeds walk bound".into());
                }
                let name = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("a materialized path is not UTF-8")?
                    .to_owned();
                found.push((name, metadata.mode() & 0o7777, std::fs::read(&path)?));
            }
        }
    }
    found.sort();
    Ok(found)
}

pub(super) fn mode(path: &std::path::Path) -> super::types::Result<u32> {
    Ok(std::fs::symlink_metadata(path)?.mode() & 0o7777)
}

pub(super) fn private(path: std::path::PathBuf) -> super::types::Result<std::path::PathBuf> {
    std::fs::DirBuilder::new()
        .mode(super::types::PRIVATE_DIRECTORY)
        .create(&path)?;
    Ok(path)
}

/// Best effort: make every directory below `root` writable again.
pub(super) fn release(root: &std::path::Path) {
    let mut stack = Vec::with_capacity(64);
    stack.push(root.to_path_buf());
    for _ in 0..MAX_WALK_ENTRIES {
        let Some(directory) = stack.pop() else {
            break;
        };
        let Ok(metadata) = std::fs::symlink_metadata(&directory) else {
            continue;
        };
        if !metadata.is_dir() {
            continue;
        }
        let _is_writable = std::fs::set_permissions(
            &directory,
            std::fs::Permissions::from_mode(super::types::PRIVATE_DIRECTORY),
        )
        .is_ok();
        let Ok(children) = std::fs::read_dir(&directory) else {
            continue;
        };
        for child in children.flatten() {
            if stack.len() < MAX_WALK_ENTRIES {
                stack.push(child.path());
            }
        }
    }
}

pub(super) fn digest(bytes: &[u8]) -> super::types::Result<kiln_core::types::ContentId> {
    kiln_core::types::ContentId::from_blake3_hex(blake3::hash(bytes).to_hex().to_string())
        .map_err(diagnostic)
}

pub(super) fn diagnostic(error: kiln_core::types::Diagnostic) -> Box<dyn std::error::Error> {
    format!("{}: {}", error.code, error.message).into()
}

pub(super) fn diagnostics(errors: Vec<kiln_core::types::Diagnostic>) -> Box<dyn std::error::Error> {
    errors
        .into_iter()
        .map(|error| format!("{}: {}", error.code, error.message))
        .collect::<Vec<_>>()
        .join("; ")
        .into()
}
