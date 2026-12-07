use std::os::unix::fs::MetadataExt as _;

const DATABASE_OVERHEAD_BYTES: u64 = 16 * 1024 * 1024;

pub(super) fn check_read_only_files(
    profile: &crate::profile::ServiceProfile,
) -> Result<(std::path::PathBuf, u64), String> {
    let directory = &profile.state_directory;
    let directory_meta =
        std::fs::symlink_metadata(directory).map_err(|_| "service state directory unavailable")?;
    if !directory_meta.is_dir()
        || directory_meta.file_type().is_symlink()
        || directory_meta.uid() != nix::unistd::geteuid().as_raw()
        || directory_meta.mode() & 0o777 != 0o700
    {
        return Err("service state directory is not private".into());
    }
    for ancestor in directory.ancestors() {
        let metadata = std::fs::symlink_metadata(ancestor)
            .map_err(|_| "service state ancestor unavailable")?;
        if metadata.file_type().is_symlink()
            || (metadata.mode() & 0o022 != 0 && metadata.mode() & 0o1000 == 0)
        {
            return Err("service state ancestors permit replacement".into());
        }
    }
    let path = directory.join("service.sqlite");
    let metadata = std::fs::symlink_metadata(&path).map_err(|_| "service database unavailable")?;
    let max_state_bytes =
        u64::try_from(profile.bounds.max_state_bytes).map_err(|_| "service state bound invalid")?;
    let database_bound = max_state_bytes.saturating_add(DATABASE_OVERHEAD_BYTES);
    if !metadata.is_file()
        || metadata.file_type().is_symlink()
        || metadata.uid() != nix::unistd::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
        || metadata.len() > database_bound
    {
        return Err("service database is not a bounded private regular file".into());
    }
    Ok((path, max_state_bytes))
}

// r[impl kiln.storage.web_relational_tables]
pub(super) fn read_state_snapshot(
    connection: &rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    max_state_bytes: u64,
) -> Result<crate::engine::model::DurableState, String> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|_| "database version unavailable")?;
    if !matches!(version, 1 | 2) {
        return Err("service database schema version unsupported".into());
    }
    let profile_id = crate::engine::identity(profile)?;
    let mut state = if super::db::table_exists(connection, "service_meta")? {
        let max_bytes = usize::try_from(max_state_bytes)
            .map_err(|_| "durable state exceeds its configured bound")?;
        super::db::load_relational_state(connection, profile_id.as_str(), max_bytes)?
    } else {
        read_legacy_service_state(connection, profile_id.as_str(), max_state_bytes)?
    };
    super::audit::bounds::validate(&state, &profile.bounds)?;
    if state
        .enrolled
        .iter()
        .any(|id| !profile.projects.iter().any(|project| &project.id == id))
    {
        return Err("stored enrollment is not allowlisted".into());
    }
    super::audit::runs::validate_restored(profile, &mut state)?;
    Ok(state)
}

fn read_legacy_service_state(
    connection: &rusqlite::Connection,
    profile_id: &str,
    max_state_bytes: u64,
) -> Result<crate::engine::model::DurableState, String> {
    let state_length: i64 = connection
        .query_row(
            "SELECT length(state) FROM service_state WHERE id=1",
            [],
            |row| row.get(0),
        )
        .map_err(|_| "durable state length unavailable")?;
    let state_len_u64 =
        u64::try_from(state_length).map_err(|_| "durable state exceeds its configured bound")?;
    if state_len_u64 > max_state_bytes {
        return Err("durable state exceeds its configured bound".into());
    }
    let expected_len = usize::try_from(state_len_u64)
        .map_err(|_| "durable profile binding or state size conflict")?;
    let (binding, bytes): (String, Vec<u8>) = connection
        .query_row(
            "SELECT profile,state FROM service_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "durable state unavailable")?;
    if binding != profile_id || bytes.len() != expected_len {
        return Err("durable profile binding or state size conflict".into());
    }
    let mut state: crate::engine::model::DurableState =
        serde_json::from_slice(&bytes).map_err(|_| "durable state is malformed")?;
    let rehydrated = super::db::rehydrate_legacy_media(connection, &mut state)?;
    state.version = state.version.saturating_add(rehydrated);
    Ok(state)
}
