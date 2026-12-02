use std::os::unix::fs::MetadataExt as _;

pub(crate) fn sync_retained(
    profile: &crate::profile::ServiceProfile,
    state: &crate::engine::model::DurableState,
    kind: &str,
) -> Result<(), String> {
    let mut retained = std::collections::BTreeSet::new();
    for run in state.runs.values() {
        if kind == "logs" {
            retained.extend(run.logs.iter().map(|chunk| chunk.id.as_str()));
        } else {
            retained.extend(run.artifacts.iter().map(|artifact| artifact.id.as_str()));
        }
    }
    let directory = profile.state_directory.join(kind);
    sync_temp_pairs(&directory)?;
    prune_unretained(&directory, &retained)
}

// A crash between link and unlink can leave the temporary and final names.
// Accept only that exact owned pair, then restore the single-link invariant.
fn sync_temp_pairs(directory: &std::path::Path) -> Result<(), String> {
    for entry in std::fs::read_dir(directory).map_err(|_| "retained directory unavailable")? {
        let entry = entry.map_err(|_| "retained entry unavailable")?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".tmp")) else {
            continue;
        };
        if !super::super::fs::hex_identity(id) {
            return Err("unexpected retained temporary name".into());
        }
        let metadata = std::fs::symlink_metadata(entry.path())
            .map_err(|_| "retained temporary unavailable")?;
        if metadata.nlink() == 2 {
            let final_meta = std::fs::symlink_metadata(directory.join(id))
                .map_err(|_| "retained publication pair missing")?;
            if !metadata.is_file()
                || metadata.uid() != nix::unistd::geteuid().as_raw()
                || metadata.mode() & 0o777 != 0o600
                || !final_meta.is_file()
                || final_meta.dev() != metadata.dev()
                || final_meta.ino() != metadata.ino()
                || final_meta.nlink() != 2
            {
                return Err("retained publication pair conflict".into());
            }
            std::fs::remove_file(entry.path()).map_err(|_| "retained temporary cleanup failed")?;
            std::fs::File::open(directory)
                .and_then(|file| file.sync_all())
                .map_err(|_| "retained pair synchronization failed")?;
        }
    }
    Ok(())
}

fn prune_unretained(
    directory: &std::path::Path,
    retained: &std::collections::BTreeSet<&str>,
) -> Result<(), String> {
    let mut is_removed = false;
    for entry in std::fs::read_dir(directory).map_err(|_| "artifact directory unavailable")? {
        let entry = entry.map_err(|_| "artifact directory entry unavailable")?;
        let name = entry.file_name();
        let name = name.to_str().ok_or("artifact filename is not UTF-8")?;
        if !super::super::fs::hex_identity(name)
            && !name
                .strip_suffix(".tmp")
                .is_some_and(super::super::fs::hex_identity)
        {
            return Err("unexpected artifact storage entry".into());
        }
        let metadata = std::fs::symlink_metadata(entry.path())
            .map_err(|_| "artifact recovery metadata unavailable")?;
        if !metadata.is_file()
            || metadata.uid() != nix::unistd::geteuid().as_raw()
            || metadata.mode() & 0o777 != 0o600
            || metadata.nlink() != 1
        {
            return Err("artifact recovery ownership rejected".into());
        }
        if !retained.contains(name) {
            std::fs::remove_file(entry.path())
                .map_err(|_| "unadmitted artifact recovery cleanup failed")?;
            is_removed = true;
        }
    }
    if is_removed {
        std::fs::File::open(directory)
            .and_then(|file| file.sync_all())
            .map_err(|_| "artifact recovery synchronization failed")?;
    }
    Ok(())
}
