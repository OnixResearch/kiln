//! Bounded, symlink-safe filesystem readers and iterative spec tree scanner.

pub(in crate::delivery::lifecycle) fn require_checkout(
    project: &crate::projects::ProjectRecord,
) -> Result<&std::path::Path, super::super::model::CairnError> {
    let Some(checkout) = project.checkout.as_deref() else {
        return Err(super::super::model::CairnError::invalid(
            "cairn_checkout_missing",
            format!(
                "project `{}` has no configured local checkout path",
                project.repository
            ),
        ));
    };
    let meta = std::fs::symlink_metadata(checkout).map_err(|err| {
        super::super::model::CairnError::invalid(
            "cairn_checkout_unavailable",
            format!(
                "checkout `{}` for `{}` is unavailable: {err}",
                checkout.display(),
                project.repository
            ),
        )
    })?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(super::super::model::CairnError::invalid(
            "cairn_checkout_unavailable",
            format!(
                "checkout `{}` for `{}` must be a plain directory",
                checkout.display(),
                project.repository
            ),
        ));
    }
    Ok(checkout)
}

pub(in crate::delivery::lifecycle) use crate::base::is_non_symlink_dir as is_plain_dir;

pub(in crate::delivery::lifecycle) fn read_optional_bounded(
    path: &std::path::Path,
) -> Result<Option<String>, super::super::model::CairnError> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(super::super::model::CairnError::invalid(
                    "cairn_unsafe_file",
                    format!("cairn artifact `{}` must be a regular file", path.display()),
                ));
            }
            if meta.len() > super::super::model::MAX_CAIRN_ARTIFACT_BYTES_U64 {
                return Err(super::super::model::CairnError::invalid(
                    "cairn_artifact_oversized",
                    format!(
                        "cairn artifact `{}` exceeds {} bytes",
                        path.display(),
                        super::super::model::MAX_CAIRN_ARTIFACT_BYTES
                    ),
                ));
            }
            let text = std::fs::read_to_string(path).map_err(|err| {
                super::super::model::CairnError::internal(
                    "cairn_read_failed",
                    format!("cannot read `{}`: {err}", path.display()),
                )
            })?;
            Ok(Some(text))
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(super::super::model::CairnError::internal(
            "cairn_read_failed",
            format!("cannot inspect `{}`: {err}", path.display()),
        )),
    }
}

fn file_mtime_ms(path: &std::path::Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let duration = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    let secs_ms = duration.as_secs().saturating_mul(1_000);
    let subsec_ms = u64::from(duration.subsec_millis());
    Some(secs_ms.saturating_add(subsec_ms))
}

pub(in crate::delivery::lifecycle) fn latest_mtime_ms(paths: &[&std::path::Path]) -> u64 {
    let mut latest = 0_u64;
    for path in paths {
        if let Some(ms) = file_mtime_ms(path) {
            latest = latest.max(ms);
        }
    }
    latest
}

struct SpecWalkState {
    pending_dirs: Vec<std::path::PathBuf>,
    out: Vec<String>,
}

pub(in crate::delivery::lifecycle) fn collect_specs(change_dir: &std::path::Path) -> Vec<String> {
    let specs_dir = change_dir.join("specs");
    if !is_plain_dir(&specs_dir) {
        return Vec::new();
    }
    let mut state = SpecWalkState {
        pending_dirs: vec![specs_dir.clone()],
        out: Vec::new(),
    };
    let mut visited_dirs = 0_usize;

    while let Some(current) = state.pending_dirs.pop() {
        if visited_dirs >= super::super::model::MAX_SPECS_DIRS_VISIT
            || state.out.len() >= super::super::model::MAX_CAIRN_SPECS_SCAN
        {
            break;
        }
        visited_dirs = visited_dirs.saturating_add(1);
        scan_specs_dir_step(&specs_dir, &current, &mut state);
    }

    state.out.sort();
    state
        .out
        .truncate(super::super::model::MAX_CAIRN_SPECS_SCAN);
    state.out
}

pub(in crate::delivery::lifecycle) fn collect_spec_docs(
    change_dir: &std::path::Path,
    specs: &[String],
) -> Vec<(String, String)> {
    let mut docs = Vec::with_capacity(specs.len());
    for rel in specs.iter().take(super::super::model::MAX_CAIRN_SPECS_SCAN) {
        let full_path = change_dir.join(rel);
        if let Ok(Some(markdown)) = read_optional_bounded(&full_path) {
            docs.push((rel.clone(), markdown));
        }
    }
    docs
}

fn scan_specs_dir_step(
    root: &std::path::Path,
    current: &std::path::Path,
    state: &mut SpecWalkState,
) {
    let Ok(entries) = std::fs::read_dir(current) else {
        return;
    };
    let mut paths: Vec<std::path::PathBuf> = entries
        .take(super::super::model::MAX_SPECS_DIRS_VISIT)
        .filter_map(|entry| entry.ok().map(|val| val.path()))
        .collect();
    paths.sort();

    let mut subdirs = Vec::new();
    for path in paths {
        if state.out.len() >= super::super::model::MAX_CAIRN_SPECS_SCAN {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if subdirs.len() < super::super::model::MAX_SPECS_DIRS_VISIT {
                subdirs.push(path);
            }
        } else if meta.is_file()
            && path.extension().is_some_and(|ext| ext == "md")
            && let Ok(rel) = path.strip_prefix(root)
        {
            state.out.push(format!("specs/{}", rel.to_string_lossy()));
        }
    }
    for subdir in subdirs.into_iter().rev() {
        if state.pending_dirs.len() >= super::super::model::MAX_SPECS_DIRS_VISIT {
            break;
        }
        state.pending_dirs.push(subdir);
    }
}
