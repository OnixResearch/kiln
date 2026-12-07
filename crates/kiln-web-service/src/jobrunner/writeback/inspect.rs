use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::MetadataExt as _;

/// Any execute bit makes an observed file executable.
const EXECUTE_BITS: u32 = 0o111;

// r[impl kiln.source.projection.writeback.scenario.round_trip]
/// Every file of `overlay` as a destination, kind and Git blob identity, in
/// destination order, after admitting and revalidating `RetrieveResult`
/// authority via `auth`. A symbolic link is reported as one (its target is
/// the blob) so capture can refuse it; any other special file is an error.
pub fn observe(
    overlay: &std::path::Path,
    request: &kiln_review_core::projection::authority::SourceAuthorityRequest,
    auth: &mut crate::worker::source_auth::SourceAuthorization<'_>,
) -> Result<Vec<kiln_review_core::projection::writeback::ObservedFile>, String> {
    if request.operation != kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult {
        return Err("overlay observation requires RetrieveResult source authority".into());
    }
    if request.scope
        != (kiln_review_core::projection::authority::OriginScope::Components {
            path: kiln_review_core::projection::authority::PathScope::root(),
        })
    {
        return Err("overlay observation requires root RetrieveResult source authority".into());
    }
    let scope = auth.authorize(request)?;
    if !scope.permits_scope(
        kiln_review_core::projection::authority::SourceViewOperation::RetrieveResult,
        &kiln_review_core::projection::authority::PathScope::root(),
    ) {
        return Err("overlay observation requires root RetrieveResult source authority".into());
    }
    let mut found = walk_overlay(overlay)?;
    found.sort_by(|left, right| left.destination.cmp(&right.destination));
    Ok(found)
}

fn walk_overlay(
    root: &std::path::Path,
) -> Result<Vec<kiln_review_core::projection::writeback::ObservedFile>, String> {
    let max_entries = kiln_review_core::projection::writeback::MAX_OBSERVED_FILES;
    let mut stack = vec![root.to_path_buf()];
    let mut found = Vec::new();
    while let Some(directory) = stack.pop() {
        for child in std::fs::read_dir(&directory).map_err(|error| error.to_string())? {
            let path = child.map_err(|error| error.to_string())?.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| error.to_string())?;
            if metadata.is_dir() {
                if stack.len() >= max_entries {
                    return Err(
                        "the overlay holds more directories than the observation bound".into(),
                    );
                }
                stack.push(path);
                continue;
            }
            if found.len() >= max_entries {
                return Err("the overlay holds more files than the observation bound".into());
            }
            found.push(observe_entry(root, &path, &metadata)?);
        }
    }
    Ok(found)
}

fn observe_entry(
    root: &std::path::Path,
    path: &std::path::Path,
    metadata: &std::fs::Metadata,
) -> Result<kiln_review_core::projection::writeback::ObservedFile, String> {
    let destination = path
        .strip_prefix(root)
        .map_err(|error| error.to_string())?
        .to_str()
        .ok_or("an overlay path is not UTF-8")?
        .to_owned();
    let (kind, bytes) = if metadata.file_type().is_symlink() {
        let target = std::fs::read_link(path).map_err(|error| error.to_string())?;
        (
            kiln_review_core::projection::EntryKind::Symlink,
            target.as_os_str().as_bytes().to_vec(),
        )
    } else if metadata.is_file() {
        let kind = if metadata.mode() & EXECUTE_BITS == 0 {
            kiln_review_core::projection::EntryKind::File
        } else {
            kiln_review_core::projection::EntryKind::Executable
        };
        (kind, super::support::read_file(path)?)
    } else {
        return Err(format!("{destination}: not a regular file or link"));
    };
    Ok(kiln_review_core::projection::writeback::ObservedFile {
        destination,
        kind,
        object: super::support::blob_ref(&bytes)?,
    })
}
