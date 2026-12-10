//! Opening, authority wiring, and clock control for the durable ledger.

use super::*;

const WRITER_CACHE_SIZE_KIB: i64 = -1_024;

impl Implementer {
    /// Open or create the durable ledger. The caller owns single-writer
    /// placement; conditional claims still serialize through SQLite.
    pub fn open(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        let mut connection = Connection::open(path).map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(text)?;
        connection
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        connection
            .pragma_update(None, "cache_size", WRITER_CACHE_SIZE_KIB)
            .map_err(text)?;
        connection
            .pragma_update(None, "mmap_size", 0_i64)
            .map_err(text)?;
        connection.execute_batch(SCHEMA).map_err(text)?;
        fleet::auto_migrate_legacy_fleet_if_needed(&mut connection)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Open or create the durable ledger in SQLite WAL mode for concurrent hot
    /// writer pools (`PRAGMA journal_mode = WAL`, `synchronous = NORMAL`,
    /// bounded `wal_autocheckpoint`, `busy_timeout = 5000`, `foreign_keys = ON`,
    /// `cache_size = -1024`, `mmap_size = 0`, and `temp_store = MEMORY`).
    ///
    /// # Errors
    /// Returns a diagnostic string when SQLite cannot open the database, enable
    /// WAL mode, or initialize the schema.
    // r[impl kiln.storage.wal_writer]
    pub fn open_wal(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        let mut connection = Connection::open(path).map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(WAL_BUSY_TIMEOUT_MS))
            .map_err(text)?;
        let journal_mode: String = connection
            .pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))
            .map_err(text)?;
        if !journal_mode.eq_ignore_ascii_case("wal") {
            return Err(format!(
                "failed to enable SQLite WAL journal mode (got `{journal_mode}`)"
            ));
        }
        connection
            .pragma_update(None, "synchronous", "NORMAL")
            .map_err(text)?;
        connection
            .pragma_update(None, "wal_autocheckpoint", WAL_AUTOCHECKPOINT_PAGES)
            .map_err(text)?;
        connection
            .pragma_update(None, "foreign_keys", true)
            .map_err(text)?;
        connection
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        connection
            .pragma_update(None, "cache_size", WRITER_CACHE_SIZE_KIB)
            .map_err(text)?;
        connection
            .pragma_update(None, "mmap_size", 0_i64)
            .map_err(text)?;
        connection.execute_batch(SCHEMA).map_err(text)?;
        fleet::auto_migrate_legacy_fleet_if_needed(&mut connection)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Construct an [`Implementer`] around a previously initialized [`PooledConnection`],
    /// skipping redundant SQLite open, `busy_timeout`, and schema initialization.
    #[must_use]
    pub fn from_pooled(pooled: PooledConnection, path: &Path, enrollment: Enrollment) -> Self {
        Self::with_connection(pooled.0, path, enrollment)
    }

    /// Reclaim the underlying initialized SQLite connection for reuse in a caller pool.
    /// Drops any request-scoped authority session or observer state and asks SQLite
    /// to release transient heap pages back to the allocator.
    #[must_use]
    pub fn into_pooled(self) -> PooledConnection {
        let _ = self.connection.execute_batch("PRAGMA shrink_memory;");
        PooledConnection(self.connection)
    }

    /// Open an existing ledger only to read it. [`Self::open`] creates a
    /// missing database file and its schema; this opens the file read-only
    /// with `query_only` set and never creates or initializes anything, so
    /// every mutating method fails inside SQLite before any change. A ledger
    /// in WAL mode is refused before SQLite opens it: a read-only connection
    /// to it may still create its `-wal` and `-shm` files
    /// (<https://www.sqlite.org/wal.html#read_only_databases>). Rollback-journal
    /// ledgers, which this crate creates, are read in place.
    ///
    /// # Errors
    /// Returns a message when the database is missing, unreadable or in WAL
    /// mode.
    // r[impl kiln.storage.read_only_snapshot.refusal]
    pub fn open_read_only(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        use std::io::Read;
        let mut header = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
            .map_err(text)?;
        if sqlite_header_names_wal(&header) {
            return Err(
                "the ledger is in WAL mode, which a read-only open may change by creating its -wal and -shm files; it is refused"
                    .into(),
            );
        }
        let connection = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(text)?;
        connection
            .busy_timeout(Duration::from_millis(BUSY_TIMEOUT_MS))
            .map_err(text)?;
        connection
            .pragma_update(None, "query_only", true)
            .map_err(text)?;
        Ok(Self::with_connection(connection, path, enrollment))
    }

    /// Open a consistent point-in-time read-only snapshot of an existing ledger
    /// (either WAL-mode or rollback-journal) into an isolated in-memory SQLite
    /// connection with `PRAGMA query_only = ON`.
    ///
    /// Refuses missing files without creating any database or sidecar files.
    /// For a cleanly closed WAL file without `-wal`/`-shm` sidecars, reads the
    /// source with SQLite's `immutable=1` URI flag so zero sidecar files are
    /// created next to `path`; for an active WAL writer with live `-wal`/`-shm`
    /// sidecars, reads through SQLite's online backup API without blocking or
    /// mutating the source file.
    ///
    /// # Errors
    /// Returns a diagnostic string when `path` does not exist, cannot be read,
    /// or fails online backup into memory.
    // r[impl kiln.storage.read_only_snapshot]
    pub fn open_read_only_snapshot(path: &Path, enrollment: Enrollment) -> Result<Self, String> {
        use std::io::Read;
        if !path.is_file() {
            return Err(format!(
                "database snapshot source does not exist: {}",
                path.display()
            ));
        }
        let mut header = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(SQLITE_HEADER_BYTES).read_to_end(&mut header))
            .map_err(text)?;

        let wal_mode = sqlite_header_names_wal(&header);
        let has_wal_sidecar = sqlite_sidecar_path(path, "-wal").exists()
            || sqlite_sidecar_path(path, "-shm").exists();

        let source = if wal_mode && !has_wal_sidecar {
            let uri = sqlite_immutable_uri(path)?;
            Connection::open_with_flags(
                uri,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_URI
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(text)?
        } else {
            let conn = Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(text)?;
            conn.busy_timeout(Duration::from_millis(WAL_BUSY_TIMEOUT_MS))
                .map_err(text)?;
            conn.pragma_update(None, "query_only", true).map_err(text)?;
            conn
        };

        let mut snapshot = Connection::open_in_memory().map_err(text)?;
        {
            let backup = rusqlite::backup::Backup::new(&source, &mut snapshot).map_err(text)?;
            backup
                .run_to_completion(
                    SNAPSHOT_BACKUP_PAGES_PER_STEP,
                    Duration::from_millis(SNAPSHOT_BACKUP_STEP_SLEEP_MS),
                    None,
                )
                .map_err(text)?;
        }
        drop(source);

        snapshot
            .pragma_update(None, "foreign_keys", true)
            .map_err(text)?;
        snapshot
            .pragma_update(None, "temp_store", "MEMORY")
            .map_err(text)?;
        snapshot
            .pragma_update(None, "query_only", true)
            .map_err(text)?;
        Ok(Self::with_connection(snapshot, path, enrollment))
    }

    pub(crate) fn with_connection(
        connection: Connection,
        path: &Path,
        enrollment: Enrollment,
    ) -> Self {
        Self {
            connection,
            database: path.to_path_buf(),
            enrollment,
            mirror: None,
            overlap: None,
            authority: None,
            authority_profile: AuthoritySelection::Absent,
            authority_last: None,
            clock_ms: None,
            dual_write_mode: DualWriteMode::NormalizedOnly,
            claim_index: ClaimIndexState::default(),
        }
    }

    /// Install one authority port with the profile selected for it. Shells
    /// compose through [`Self::select_authority`]; this seam exists for
    /// adapters and tests that wrap a composed port.
    pub fn set_authority(
        &mut self,
        authority: Box<dyn ProtectedAuthority>,
        selection: AuthoritySelection,
    ) {
        self.authority = Some(authority);
        self.authority_profile = selection;
        self.authority_last = None;
    }

    /// Select the explicit local-operator compatibility profile on this instance.
    ///
    /// # Errors
    /// Returns a message for an invalid operator identity.
    pub fn select_local_operator(&mut self, operator: impl Into<String>) -> Result<(), String> {
        // The local-operator profile loads no holder seed.
        self.select_authority(
            &authority_config::ImplementationAuthorityConfig::local_operator(operator),
            &std::collections::BTreeSet::new(),
        )
    }

    /// Open with the explicitly selected local-operator compatibility profile.
    ///
    /// This constructor exists for local operator shells and tests. It never
    /// authorizes projection-enabled routes and is not a fallback for a missing
    /// verified credential.
    ///
    /// # Errors
    /// Returns a message when the ledger cannot open or the operator is invalid.
    pub fn open_with_local_operator(
        path: &Path,
        enrollment: Enrollment,
        operator: impl Into<String>,
    ) -> Result<Self, String> {
        let mut implementer = Self::open(path, enrollment)?;
        implementer.select_local_operator(operator)?;
        Ok(implementer)
    }

    /// Open and select the authority profile resolved from a shell's explicit
    /// local operator or exported authority configuration; neither selects the
    /// absent profile, which denies every protected operation. Under the
    /// verified profile only the holder seeds of `roles`, the calling entry
    /// point's own holder roles, are loaded.
    ///
    /// # Errors
    /// Returns a message when the ledger cannot open or the selection is invalid.
    pub fn open_with_authority(
        path: &Path,
        enrollment: Enrollment,
        local_operator: Option<&str>,
        authority_config: Option<&Path>,
        roles: &std::collections::BTreeSet<kiln_impl_core::grant::GrantRole>,
    ) -> Result<Self, String> {
        let config = authority_config::ImplementationAuthorityConfig::resolve(
            local_operator,
            authority_config,
        )?;
        let mut implementer = Self::open(path, enrollment)?;
        implementer.select_authority(&config, roles)?;
        Ok(implementer)
    }

    /// Persisted redacted decisions of the verified profile's durable store.
    ///
    /// # Errors
    /// Returns a message when the store cannot be read.
    pub fn persisted_authority_decisions(
        &self,
        range: std::ops::Range<u64>,
    ) -> Result<Vec<(u64, AuthorityDecision)>, String> {
        use authority_state::AuthorityStateStore as _;
        authority_state::SqliteAuthorityState::open(&authority_state::authority_state_path(
            &self.database,
        )?)?
        .decisions(range)
    }

    /// Fix the shell clock for deterministic replay and fixtures.
    ///
    /// Production callers leave this unset and use the wall clock. A fixed
    /// clock never creates authority; it only makes currentness observations
    /// reproducible for a given ledger.
    pub fn set_clock_ms(&mut self, now_ms: u64) {
        self.clock_ms = Some(now_ms);
    }

    /// Shell time for effect boundaries without an explicit host time.
    pub(crate) fn now_ms(&self) -> u64 {
        self.clock_ms.unwrap_or_else(current_unix_ms)
    }

    /// Bounded redacted decisions retained by the configured adapter.
    #[must_use]
    pub fn authority_decisions(&self) -> &[AuthorityDecision] {
        self.authority
            .as_ref()
            .map_or(&[], |authority| authority.decisions())
    }
}
