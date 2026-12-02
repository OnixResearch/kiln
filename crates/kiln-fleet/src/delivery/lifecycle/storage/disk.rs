//! Change directory resolution, archive lookup, and atomic file writes.

use std::io::Write;

pub(in crate::delivery::lifecycle) fn resolve_change_dir(
    checkout: &std::path::Path,
    change_id: &str,
    is_archived: bool,
) -> Result<std::path::PathBuf, super::super::model::CairnError> {
    let cairn_root = checkout.join(".cairn");
    if !is_archived {
        let dir = cairn_root.join("changes").join(change_id);
        if super::fsops::is_plain_dir(&dir) {
            return Ok(dir);
        }
        return Err(super::super::model::CairnError::not_found(
            "cairn_change_unknown",
            format!("cairn change `{change_id}` was not found"),
        ));
    }

    let archive_root = cairn_root.join("archive");
    if !super::fsops::is_plain_dir(&archive_root) {
        return Err(super::super::model::CairnError::not_found(
            "cairn_change_unknown",
            format!("archived cairn change `{change_id}` was not found"),
        ));
    }
    let exact = archive_root.join(change_id);
    if super::fsops::is_plain_dir(&exact) {
        return Ok(exact);
    }
    if let Ok(entries) = std::fs::read_dir(&archive_root) {
        let mut matches: Vec<std::path::PathBuf> = entries
            .take(super::super::model::MAX_ARCHIVE_MATCHES_SCAN)
            .filter_map(|entry| entry.ok().map(|val| val.path()))
            .filter(|path| {
                super::fsops::is_plain_dir(path)
                    && path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .is_some_and(|name| {
                            super::super::rules::strip_archive_date_prefix(name) == change_id
                        })
            })
            .collect();
        matches.sort();
        if let Some(latest) = matches.pop() {
            return Ok(latest);
        }
    }
    Err(super::super::model::CairnError::not_found(
        "cairn_change_unknown",
        format!("archived cairn change `{change_id}` was not found"),
    ))
}

pub(in crate::delivery::lifecycle) fn find_existing_archived_dir(
    checkout: &std::path::Path,
    change_id: &str,
) -> Option<String> {
    let archive_root = checkout.join(".cairn").join("archive");
    let entries = std::fs::read_dir(archive_root).ok()?;
    for entry in entries
        .take(super::super::model::MAX_ARCHIVE_MATCHES_SCAN)
        .flatten()
    {
        let path = entry.path();
        if super::fsops::is_plain_dir(&path)
            && let Some(name) = path.file_name().and_then(|val| val.to_str())
            && (name == change_id
                || super::super::rules::strip_archive_date_prefix(name) == change_id)
        {
            return Some(name.to_owned());
        }
    }
    None
}

pub(in crate::delivery::lifecycle) fn map_io_write_error(
    fallback_code: &'static str,
    context: String,
    err: &std::io::Error,
) -> super::super::model::CairnError {
    if matches!(
        err.kind(),
        std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
    ) {
        super::super::model::CairnError::forbidden(
            "cairn_checkout_readonly",
            format!("{context}: checkout is read-only or not writable ({err})"),
        )
    } else {
        super::super::model::CairnError::internal(fallback_code, format!("{context}: {err}"))
    }
}

pub(in crate::delivery::lifecycle) fn write_file_atomic(
    path: &std::path::Path,
    bytes: &[u8],
) -> Result<(), super::super::model::CairnError> {
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(super::super::model::CairnError::invalid(
            "cairn_unsafe_file",
            format!("refusing to overwrite symlink `{}`", path.display()),
        ));
    }
    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        Some(_) | None => std::path::Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|err| {
        map_io_write_error(
            "cairn_write_failed",
            format!("cannot create directory `{}`", parent.display()),
            &err,
        )
    })?;
    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            super::super::model::CairnError::invalid("cairn_unsafe_file", "invalid target filename")
        })?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}", std::process::id()));
    remove_temp_best_effort(&temp_path);

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            map_io_write_error(
                "cairn_write_failed",
                format!("cannot stage `{}`", temp_path.display()),
                &err,
            )
        })?;
    let write_result = write_and_sync(&mut file, bytes);
    drop(file);
    if let Err(err) = write_result {
        remove_temp_best_effort(&temp_path);
        return Err(map_io_write_error(
            "cairn_write_failed",
            format!("cannot write `{}`", path.display()),
            &err,
        ));
    }
    if let Err(err) = std::fs::rename(&temp_path, path) {
        remove_temp_best_effort(&temp_path);
        return Err(map_io_write_error(
            "cairn_write_failed",
            format!("cannot rename `{}`", path.display()),
            &err,
        ));
    }
    Ok(())
}

fn write_and_sync(file: &mut std::fs::File, bytes: &[u8]) -> Result<(), std::io::Error> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn remove_temp_best_effort(path: &std::path::Path) {
    if std::fs::remove_file(path).is_err() {
        // Best-effort temporary file cleanup; primary error (if any) is propagated by caller.
    }
}
