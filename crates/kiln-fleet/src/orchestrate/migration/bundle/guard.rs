//! Path containment, symlink refusal, and move-identity validation.

pub(in crate::orchestrate::migration) fn validate_move_id(move_id: &str) -> Result<(), String> {
    if move_id.len() != 64
        || !move_id
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(format!(
            "guest_move_invalid_id: move id '{move_id}' must be a 64-character lowercase hex digest"
        ));
    }
    Ok(())
}

pub(in crate::orchestrate::migration) fn validate_clean_root_path(
    path: &std::path::Path,
    label: &str,
) -> Result<(), String> {
    if path.as_os_str().is_empty() {
        return Err(format!("guest_move_path: {label} path must not be empty"));
    }
    let text = path
        .to_str()
        .ok_or_else(|| format!("guest_move_path: {label} path must be valid UTF-8"))?;
    if text.chars().any(char::is_control) {
        return Err(format!(
            "guest_move_path: {label} path must not contain control characters"
        ));
    }
    for component in path.components() {
        if matches!(component, std::path::Component::ParentDir) {
            return Err(format!(
                "guest_move_path: {label} path traversal component '..' is forbidden"
            ));
        }
    }
    Ok(())
}

pub(in crate::orchestrate::migration) fn safe_move_subdir(
    snapshot_root: &std::path::Path,
    move_id: &str,
) -> Result<std::path::PathBuf, String> {
    validate_clean_root_path(snapshot_root, "snapshot_dir")?;
    validate_move_id(move_id)?;
    let joined = snapshot_root.join(move_id);
    if joined.parent() != Some(snapshot_root) {
        return Err("guest_move_path: resolved move directory escaped snapshot root".into());
    }
    if let Ok(meta) = std::fs::symlink_metadata(&joined)
        && meta.file_type().is_symlink()
    {
        return Err(format!(
            "guest_move_path: snapshot move directory {} must not be a symlink",
            joined.display()
        ));
    }
    Ok(joined)
}

pub(super) fn validate_rel_snapshot_path(rel_path: &str) -> Result<(), String> {
    if rel_path.is_empty() || rel_path.chars().any(char::is_control) {
        return Err(format!(
            "guest_move_checkpoint: invalid relative snapshot path '{rel_path}'"
        ));
    }
    let rel_as_path = std::path::Path::new(rel_path);
    for comp in rel_as_path.components() {
        if !matches!(comp, std::path::Component::Normal(_)) {
            return Err(format!(
                "guest_move_transfer: refusing unsafe relative snapshot path '{rel_path}'"
            ));
        }
    }
    Ok(())
}

fn inspect_contained_component(
    cur: &std::path::Path,
    is_last: bool,
    should_check_parents_only: bool,
) -> Result<(), String> {
    if should_check_parents_only && is_last {
        if let Ok(meta) = std::fs::symlink_metadata(cur)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "guest_move_checkpoint: symlink refused at snapshot target {}",
                cur.display()
            ));
        }
        return Ok(());
    }
    if let Ok(meta) = std::fs::symlink_metadata(cur) {
        if meta.file_type().is_symlink() {
            return Err(format!(
                "guest_move_checkpoint: symlink refused inside snapshot directory: {}",
                cur.display()
            ));
        }
        if !is_last && !meta.file_type().is_dir() {
            return Err(format!(
                "guest_move_checkpoint: non-directory parent component {}",
                cur.display()
            ));
        }
        return Ok(());
    }
    if is_last {
        return Err(format!(
            "guest_move_checkpoint: missing snapshot file {}",
            cur.display()
        ));
    }
    Ok(())
}

pub(super) fn resolve_contained_snapshot_path(
    root: &std::path::Path,
    rel_path: &str,
    should_check_parents_only: bool,
) -> Result<std::path::PathBuf, String> {
    validate_clean_root_path(root, "snapshot_dir")?;
    validate_rel_snapshot_path(rel_path)?;
    let root_meta = std::fs::symlink_metadata(root).map_err(|e| {
        format!(
            "guest_move_checkpoint: cannot inspect snapshot root {}: {e}",
            root.display()
        )
    })?;
    if root_meta.file_type().is_symlink() || !root_meta.file_type().is_dir() {
        return Err(format!(
            "guest_move_checkpoint: snapshot root {} must be a regular directory",
            root.display()
        ));
    }

    let mut cur = root.to_path_buf();
    let components: Vec<_> = std::path::Path::new(rel_path).components().collect();
    for (idx, comp) in components.iter().enumerate() {
        let std::path::Component::Normal(segment) = comp else {
            return Err(format!(
                "guest_move_transfer: refusing unsafe relative snapshot path '{rel_path}'"
            ));
        };
        cur.push(segment);
        if !cur.starts_with(root) {
            return Err(format!(
                "guest_move_transfer: path escaped snapshot root for '{rel_path}'"
            ));
        }
        let is_last = idx + 1 == components.len();
        inspect_contained_component(&cur, is_last, should_check_parents_only)?;
    }
    Ok(cur)
}
