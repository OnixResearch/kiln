const BUSY_TIMEOUT_MS: u64 = 500;

pub struct Store {
    connection: rusqlite::Connection,
}

impl Store {
    pub fn open(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        Self::open_bound(profile, true)
    }

    pub(crate) fn open_existing(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        Self::open_bound(profile, false)
    }

    pub(crate) fn open_read_only(
        profile: &crate::profile::ServiceProfile,
    ) -> Result<(Self, crate::engine::model::DurableState), String> {
        let (path, max_state_bytes) = super::readonly::check_read_only_files(profile)?;
        let connection = rusqlite::Connection::open_with_flags(
            &path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|_| "service database cannot be opened read-only")?;
        connection
            .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(|_| "database timeout admission failed")?;
        connection
            .execute_batch("BEGIN DEFERRED")
            .map_err(|_| "canonical CI read snapshot unavailable")?;
        let state = super::readonly::read_state_snapshot(&connection, profile, max_state_bytes)?;
        connection
            .execute_batch("COMMIT")
            .map_err(|_| "canonical CI read snapshot could not finish")?;
        Ok((Self { connection }, state))
    }

    // r[impl kiln.web.lifecycle]
    fn open_bound(
        profile: &crate::profile::ServiceProfile,
        is_initialize: bool,
    ) -> Result<
        (
            Self,
            crate::engine::model::DurableState,
            super::fs::StateLock,
        ),
        String,
    > {
        if !is_initialize
            && std::fs::symlink_metadata(profile.state_directory.join("service.sqlite")).is_err()
        {
            return Err("project extension requires an existing service database".into());
        }
        let (lock, path) = prepare_writable_paths(profile)?;
        let mut connection = configure_wal_connection(&path)?;
        let profile_id = crate::engine::identity(profile)?;
        initialize_or_check_schema(&mut connection, profile_id.as_str(), is_initialize)?;
        let state = load_and_verify_state(&connection, profile, profile_id.as_str())?;
        Ok((Self { connection }, state, lock))
    }

    pub(crate) fn extend_binding(&mut self, previous: &str, next: &str) -> Result<(), String> {
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "project extension transaction unavailable")?;
        let changed = tx
            .execute(
                "UPDATE service_state SET profile=?1 WHERE id=1 AND profile=?2",
                rusqlite::params![next, previous],
            )
            .map_err(|_| "project extension binding write failed")?;
        if changed != 1 {
            return Err("project extension previous binding changed".into());
        }
        tx.commit()
            .map_err(|_| "project extension commit failed".to_owned())
    }

    pub fn save(
        &mut self,
        state: &crate::engine::model::DurableState,
        bounds: &crate::profile::ServiceBounds,
    ) -> Result<(), String> {
        super::audit::bounds::validate(state, bounds)?;
        let bytes = serde_json::to_vec(state).map_err(|_| "durable state encoding failed")?;
        if bytes.len() > bounds.max_state_bytes {
            return Err("durable state retention exhausted".into());
        }
        let tx = self
            .connection
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|_| "state transaction unavailable")?;
        tx.execute(
            "UPDATE service_state SET state=?1 WHERE id=1",
            rusqlite::params![bytes],
        )
        .map_err(|_| "durable state write failed")?;
        tx.commit()
            .map_err(|_| "durable state commit failed".to_owned())
    }
}

fn prepare_writable_paths(
    profile: &crate::profile::ServiceProfile,
) -> Result<(super::fs::StateLock, std::path::PathBuf), String> {
    super::fs::private_directory(&profile.state_directory)?;
    let lock = super::fs::StateLock::acquire(&profile.state_directory.join("service.lock"))?;
    super::fs::private_directory(&profile.state_directory.join("artifacts"))?;
    super::fs::private_directory(&profile.state_directory.join("logs"))?;
    let path = profile.state_directory.join("service.sqlite");
    let _file = super::fs::owned_file(&path)?;
    for suffix in ["service.sqlite-wal", "service.sqlite-shm"] {
        let sidecar = profile.state_directory.join(suffix);
        if std::fs::symlink_metadata(&sidecar).is_ok() {
            let _sidecar_file = super::fs::owned_file(&sidecar)?;
        }
    }
    Ok((lock, path))
}

fn configure_wal_connection(path: &std::path::Path) -> Result<rusqlite::Connection, String> {
    let connection =
        rusqlite::Connection::open(path).map_err(|_| "state database cannot be opened")?;
    connection
        .busy_timeout(std::time::Duration::from_millis(BUSY_TIMEOUT_MS))
        .map_err(|_| "database timeout admission failed")?;
    connection
        .pragma_update(None, "journal_mode", "WAL")
        .map_err(|_| "database WAL admission failed")?;
    connection
        .pragma_update(None, "synchronous", "FULL")
        .map_err(|_| "database FULL durability admission failed")?;
    let journal: String = connection
        .pragma_query_value(None, "journal_mode", |row| row.get(0))
        .map_err(|_| "database journal mode unavailable")?;
    let synchronous: i64 = connection
        .pragma_query_value(None, "synchronous", |row| row.get(0))
        .map_err(|_| "database synchronization mode unavailable")?;
    if journal != "wal" || synchronous != 2 {
        return Err("database did not admit WAL/FULL durability".into());
    }
    Ok(connection)
}

fn initialize_or_check_schema(
    connection: &mut rusqlite::Connection,
    profile_id: &str,
    is_initialize: bool,
) -> Result<(), String> {
    let version: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|_| "database version unavailable")?;
    if version == 0 {
        if !is_initialize {
            return Err("project extension requires versioned service state".into());
        }
        let count: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
                [],
                |row| row.get(0),
            )
            .map_err(|_| "database schema unavailable")?;
        if count != 0 {
            return Err("unversioned database cannot be adopted".into());
        }
        let initial = serde_json::to_vec(&crate::engine::model::empty_durable_state())
            .map_err(|_| "state encoding failed")?;
        let tx = connection
            .transaction()
            .map_err(|_| "database transaction unavailable")?;
        tx.execute_batch(
            "CREATE TABLE service_state (id INTEGER PRIMARY KEY CHECK(id=1),profile TEXT NOT NULL,state BLOB NOT NULL); PRAGMA user_version=1;",
        )
        .map_err(|_| "database schema initialization failed")?;
        tx.execute(
            "INSERT INTO service_state VALUES(1,?1,?2)",
            rusqlite::params![profile_id, initial],
        )
        .map_err(|_| "database profile binding failed")?;
        tx.commit()
            .map_err(|_| "database initialization commit failed")?;
    } else if version != 1 {
        return Err("database schema version unsupported".into());
    }
    Ok(())
}

fn load_and_verify_state(
    connection: &rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
) -> Result<crate::engine::model::DurableState, String> {
    let (binding, bytes): (String, Vec<u8>) = connection
        .query_row(
            "SELECT profile,state FROM service_state WHERE id=1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .map_err(|_| "durable state unavailable")?;
    if binding != profile_id || bytes.len() > profile.bounds.max_state_bytes {
        return Err("durable profile binding or size conflict".into());
    }
    let mut state: crate::engine::model::DurableState =
        serde_json::from_slice(&bytes).map_err(|_| "durable state is malformed")?;
    super::audit::bounds::validate(&state, &profile.bounds)?;
    if state
        .enrolled
        .iter()
        .any(|id| !profile.projects.iter().any(|project| &project.id == id))
    {
        return Err("stored enrollment is not allowlisted".into());
    }
    super::audit::runs::validate_restored(profile, &mut state)?;
    super::audit::reconcile::sync_retained(profile, &state, "artifacts")?;
    super::audit::reconcile::sync_retained(profile, &state, "logs")?;
    for run in state.runs.values() {
        for artifact in &run.artifacts {
            super::fs::read_retained(
                &profile.state_directory.join("artifacts"),
                &artifact.id,
                artifact.bytes,
                &artifact.blake3,
            )?;
        }
        for chunk in &run.logs {
            super::fs::read_retained(
                &profile.state_directory.join("logs"),
                &chunk.id,
                chunk.bytes,
                &chunk.blake3,
            )?;
        }
        crate::engine::api::rep::verify_retained(run, &profile.state_directory.join("artifacts"))?;
    }
    Ok(state)
}
