//! Atomic temp-file + rename JSON persistence and bounded loading for `hc-connections.json`.

use std::io::Write;

pub(super) fn load_file_if_present(
    path: &std::path::Path,
) -> Result<super::defs::HcConnectionsFile, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "hc connections path {} must not be a symlink",
                    path.display()
                ));
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(super::defs::HcConnectionsFile::empty());
        }
        Err(err) => {
            return Err(format!(
                "cannot inspect hc connections file {}: {err}",
                path.display()
            ));
        }
    }

    let bytes = crate::config::read_bounded(path, super::defs::MAX_HC_CONNECTIONS_FILE_BYTES)?;
    let file: super::defs::HcConnectionsFile = serde_json::from_slice(&bytes)
        .map_err(|err| format!("hc connections file {} is malformed: {err}", path.display()))?;
    if file.schema != super::defs::HC_CONNECTIONS_SCHEMA {
        return Err(format!(
            "hc connections file schema must be {}",
            super::defs::HC_CONNECTIONS_SCHEMA
        ));
    }
    if file.entries.len() > crate::config::MAX_USER_HC_CONNECTIONS {
        return Err(format!(
            "hc connections file exceeds {} entries",
            crate::config::MAX_USER_HC_CONNECTIONS
        ));
    }
    for (key, entry) in &file.entries {
        validate_loaded_entry(key, entry)?;
    }
    Ok(file)
}

fn validate_loaded_entry(
    key: &str,
    entry: &super::defs::DynamicHcConnectionEntry,
) -> Result<(), String> {
    let canonical = kiln_fleet_core::wire_types::HcConnectionId::parse(key)?;
    if canonical.is_all() || canonical.as_str() != key || entry.id != *key {
        return Err(format!(
            "hc connections file entry `{key}` is invalid or reserved"
        ));
    }
    super::checks::validate_connection_label(&entry.label)?;
    if entry.owner.is_empty() || entry.owner.chars().any(char::is_control) {
        return Err(format!(
            "hc connections file entry `{key}` has invalid owner"
        ));
    }
    super::checks::validate_socket_path(entry.socket_path.as_deref())?;
    super::checks::validate_herdr_machine(entry.herdr_machine.as_deref())?;
    if let Some(ref machine) = entry.machine
        && !crate::config::machine_label(machine)
    {
        return Err(format!(
            "hc connections file entry `{key}` has invalid machine `{machine}`"
        ));
    }
    Ok(())
}

pub(super) fn persist_file_atomic(
    path: &std::path::Path,
    file_data: &super::defs::HcConnectionsFile,
    seq: u64,
) -> Result<(), String> {
    let encoded = serde_json::to_vec_pretty(file_data)
        .map_err(|err| format!("failed to serialize hc connections: {err}"))?;
    let Ok(encoded_len) = u64::try_from(encoded.len()) else {
        return Err(format!(
            "hc connections file exceeds {} bytes",
            super::defs::MAX_HC_CONNECTIONS_FILE_BYTES
        ));
    };
    if encoded_len > super::defs::MAX_HC_CONNECTIONS_FILE_BYTES {
        return Err(format!(
            "hc connections file exceeds {} bytes",
            super::defs::MAX_HC_CONNECTIONS_FILE_BYTES
        ));
    }

    let parent = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => std::path::Path::new("."),
    };
    std::fs::create_dir_all(parent).map_err(|err| {
        format!(
            "cannot create hc connections parent {}: {err}",
            parent.display()
        )
    })?;

    let leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "hc connections path {} has invalid file name",
                path.display()
            )
        })?;
    let temp_path = parent.join(format!(".{leaf}.tmp.{}.{seq}", std::process::id()));
    write_staged_temp_file(&temp_path, &encoded)?;

    if let Err(err) = std::fs::rename(&temp_path, path) {
        if let Err(cleanup_err) = std::fs::remove_file(&temp_path) {
            return Err(format!(
                "cannot rename hc connections temp file: {err} (cleanup failed: {cleanup_err})"
            ));
        }
        return Err(format!("cannot rename hc connections temp file: {err}"));
    }
    Ok(())
}

fn write_staged_temp_file(temp_path: &std::path::Path, encoded: &[u8]) -> Result<(), String> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp_path)
        .map_err(|err| {
            format!(
                "cannot create hc connections temp file {}: {err}",
                temp_path.display()
            )
        })?;

    let write_res = (|| -> Result<(), String> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let perms = std::fs::Permissions::from_mode(super::defs::CONNECTIONS_FILE_MODE);
            file.set_permissions(perms)
                .map_err(|err| format!("cannot chmod hc connections temp file: {err}"))?;
        }
        file.write_all(encoded)
            .map_err(|err| format!("cannot write hc connections temp file: {err}"))?;
        file.sync_all()
            .map_err(|err| format!("cannot sync hc connections temp file: {err}"))?;
        Ok(())
    })();

    drop(file);
    if let Err(err) = write_res {
        if let Err(cleanup_err) = std::fs::remove_file(temp_path) {
            return Err(format!("{err} (cleanup failed: {cleanup_err})"));
        }
        return Err(err);
    }
    Ok(())
}
