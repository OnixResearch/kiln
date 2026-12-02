//! Filesystem persistence shell for `projects-overlay.json` and inventory checkouts.

use std::io::Write;

const MAX_INVENTORY_CHECKOUTS: usize = 4_096;

pub(super) fn load_coordinator_inventory_checkouts(
    config: &crate::config::FleetConfig,
) -> std::collections::BTreeMap<String, std::path::PathBuf> {
    let Ok(meta) = std::fs::symlink_metadata(&config.inventory) else {
        return std::collections::BTreeMap::new();
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return std::collections::BTreeMap::new();
    }
    let Ok(bytes) =
        crate::config::read_bounded(&config.inventory, crate::repositories::MAX_INVENTORY_BYTES)
    else {
        return std::collections::BTreeMap::new();
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return std::collections::BTreeMap::new();
    };
    let Ok(inv) = kiln_adapter_herdr::HerdrInventory::from_json(text) else {
        return std::collections::BTreeMap::new();
    };
    extract_inventory_checkouts(&inv, &config.machine)
}

pub(super) fn extract_inventory_checkouts(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    coordinator_machine: &str,
) -> std::collections::BTreeMap<String, std::path::PathBuf> {
    let mut checkouts = std::collections::BTreeMap::new();
    if let Some(machine) = inventory.machine(coordinator_machine) {
        for (repo, raw_path) in machine.repositories.iter().take(MAX_INVENTORY_CHECKOUTS) {
            if let Ok(canonical) = super::model::validate_repo_name(repo) {
                let path = std::path::PathBuf::from(raw_path);
                if super::model::validate_checkout_path(Some(&path)).is_ok() {
                    checkouts.insert(canonical, path);
                }
            }
        }
    }
    checkouts
}

pub(super) fn load_overlay_if_present(
    path: &std::path::Path,
) -> Result<super::model::ProjectsOverlay, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "projects overlay path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(super::model::ProjectsOverlay::default());
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect projects overlay {}: {err}",
                path.display()
            ));
        }
    }

    let bytes = crate::config::read_bounded(path, super::model::MAX_PROJECTS_OVERLAY_BYTES)?;
    let overlay: super::model::ProjectsOverlay = serde_json::from_slice(&bytes)
        .map_err(|err| format!("projects overlay {} is malformed: {err}", path.display()))?;
    if overlay.schema != super::model::PROJECTS_OVERLAY_SCHEMA {
        return Err(format!(
            "projects overlay schema must be {}",
            super::model::PROJECTS_OVERLAY_SCHEMA
        ));
    }
    for (key, entry) in &overlay.entries {
        let canonical = super::model::validate_repo_name(key)?;
        if canonical != *key || entry.repository != canonical {
            return Err(format!(
                "projects overlay entry `{key}` does not match canonical repository `{canonical}`"
            ));
        }
        super::model::validate_project_slug(Some(&entry.project), &canonical)?;
        super::model::validate_checkout_path(entry.checkout.as_deref())?;
    }
    for removed in &overlay.removed {
        let canonical = super::model::validate_repo_name(removed)?;
        if canonical != *removed {
            return Err(format!(
                "projects overlay removed entry `{removed}` is not canonical lowercase"
            ));
        }
    }
    Ok(overlay)
}

fn remove_temp_file(path: &std::path::Path) {
    if std::fs::remove_file(path).is_err() {
        // Best-effort cleanup of staged temp file on failure.
    }
}

pub(super) fn persist_overlay_atomic(
    path: &std::path::Path,
    overlay: &super::model::ProjectsOverlay,
    seq: u64,
) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(overlay)
        .map_err(|err| format!("failed to serialize projects overlay: {err}"))?;
    let encoded_bytes = u64::try_from(encoded.len())
        .map_err(|_| "projects overlay size exceeds u64 range".to_owned())?;
    if encoded_bytes > super::model::MAX_PROJECTS_OVERLAY_BYTES {
        return Err(format!(
            "projects overlay exceeds {} bytes",
            super::model::MAX_PROJECTS_OVERLAY_BYTES
        ));
    }

    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        Some(_) | None => std::path::Path::new("."),
    };
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("cannot create overlay parent {}: {err}", parent.display()))?;

    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("overlay path {} has invalid file name", path.display()))?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));

    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp_path)
        .map_err(|err| {
            format!(
                "cannot create overlay temp file {}: {err}",
                temp_path.display()
            )
        })?;

    let write_res = write_overlay_file(&mut file, &encoded);
    drop(file);
    if let Err(err) = write_res {
        remove_temp_file(&temp_path);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&temp_path, path) {
        remove_temp_file(&temp_path);
        return Err(format!("cannot rename overlay temp file: {err}"));
    }
    Ok(())
}

fn write_overlay_file(file: &mut std::fs::File, encoded: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = std::fs::Permissions::from_mode(super::model::OVERLAY_FILE_MODE);
        file.set_permissions(perms)
            .map_err(|err| format!("cannot chmod overlay temp file: {err}"))?;
    }
    file.write_all(encoded)
        .map_err(|err| format!("cannot write overlay temp file: {err}"))?;
    file.sync_all()
        .map_err(|err| format!("cannot sync overlay temp file: {err}"))?;
    Ok(())
}
