//! Durable SQLite-backed persistence shell for the merge train state machine
//! and speculative bisecting train state machine.

/// Hard SQLite page ceiling (4096 * 4 KiB = 16 MiB) preventing unbounded DB growth.
const MAX_MERGE_TRAIN_DB_PAGES: u32 = 4_096;
/// SQLite busy timeout when serializing concurrent writers.
const MERGE_TRAIN_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Error returned by [`MergeTrainStore`] mutations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeTrainStoreError {
    /// Domain validation or state-machine refusal from `kiln-review-core`.
    Domain(kiln_review_core::merge_train::MergeTrainError),
    /// SQLite I/O, locking, encoding, or corruption failure.
    Storage(String),
}

impl std::fmt::Display for MergeTrainStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Domain(err) => write!(f, "{err}"),
            Self::Storage(msg) => f.write_str(msg),
        }
    }
}

/// Error returned by [`MergeTrainStore`] speculative train mutations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpeculativeStoreError {
    /// Domain validation or transition refusal from `kiln_ci_core::speculative_train`.
    Domain(kiln_ci_core::speculative_train::TrainError),
    /// SQLite I/O, locking, encoding, or corruption failure.
    Storage(String),
}

impl std::fmt::Display for SpeculativeStoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Domain(err) => write!(f, "{err}"),
            Self::Storage(msg) => f.write_str(msg),
        }
    }
}

/// Durable SQLite-backed persistence shell for the merge train state machine.
pub struct MergeTrainStore {
    path: std::path::PathBuf,
    connection: std::sync::Mutex<rusqlite::Connection>,
}

impl std::fmt::Debug for MergeTrainStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MergeTrainStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl MergeTrainStore {
    /// Open or initialize the merge train SQLite store beside `fleet_database`.
    ///
    /// # Errors
    /// Returns a diagnostic if the SQLite database cannot be opened, schema
    /// initialization fails, or an existing persisted state document is corrupt.
    pub fn open(fleet_database: &std::path::Path) -> Result<Self, String> {
        let path =
            std::path::PathBuf::from(format!("{}.merge-train.sqlite", fleet_database.display()));
        Self::open_path(&path)
    }

    /// Open or initialize the merge train SQLite store at an explicit `path`.
    ///
    /// # Errors
    /// Returns a diagnostic if the SQLite database cannot be opened, schema
    /// initialization fails, or an existing persisted state document is corrupt.
    pub fn open_path(path: &std::path::Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "cannot create merge train store directory {}: {error}",
                    parent.display()
                )
            })?;
        }
        let connection = rusqlite::Connection::open(path).map_err(|error| {
            format!(
                "cannot open merge train database {}: {error}",
                path.display()
            )
        })?;
        connection
            .busy_timeout(std::time::Duration::from_millis(
                MERGE_TRAIN_BUSY_TIMEOUT_MS,
            ))
            .map_err(|error| format!("cannot set merge train busy_timeout: {error}"))?;
        connection
            .pragma_update(None, "max_page_count", MAX_MERGE_TRAIN_DB_PAGES)
            .map_err(|error| format!("cannot set merge train max_page_count: {error}"))?;
        connection
            .execute_batch(
                "PRAGMA journal_mode=WAL;
                 PRAGMA synchronous=FULL;
                 CREATE TABLE IF NOT EXISTS merge_train_state (
                     id INTEGER PRIMARY KEY CHECK (id = 1),
                     schema TEXT NOT NULL,
                     document BLOB NOT NULL,
                     updated_ms INTEGER NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS speculative_train_state (
                     id INTEGER PRIMARY KEY CHECK (id = 1),
                     schema TEXT NOT NULL,
                     document BLOB NOT NULL,
                     updated_ms INTEGER NOT NULL
                 );",
            )
            .map_err(|error| format!("cannot initialize merge train schema: {error}"))?;

        let _initial_state = super::codec::load_state_from_conn(&connection)?;
        let _initial_spec = super::codec::load_speculative_state_from_conn(&connection)?;

        Ok(Self {
            path: path.to_path_buf(),
            connection: std::sync::Mutex::new(connection),
        })
    }

    /// Path to the underlying SQLite database file.
    #[must_use]
    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Load the latest persisted [`kiln_review_core::merge_train::MergeTrainState`] snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if the lock is poisoned or SQLite read/decode fails.
    pub fn load_state(&self) -> Result<kiln_review_core::merge_train::MergeTrainState, String> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        super::codec::load_state_from_conn(&guard)
    }

    /// Load the latest persisted [`kiln_ci_core::speculative_train::SpeculativeTrainState`].
    ///
    /// # Errors
    /// Returns a diagnostic if the lock is poisoned or SQLite read/decode fails.
    pub fn load_speculative_state(
        &self,
    ) -> Result<kiln_ci_core::speculative_train::SpeculativeTrainState, String> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        super::codec::load_speculative_state_from_conn(&guard)
    }

    /// Return the read-only [`kiln_review_core::merge_train::MergeTrainStatus`] summary from persisted state.
    ///
    /// # Errors
    /// Returns a diagnostic if loading state fails.
    pub fn status(&self) -> Result<kiln_review_core::merge_train::MergeTrainStatus, String> {
        Ok(self.load_state()?.status())
    }

    /// Return the read-only [`kiln_review_core::merge_train::MergeTrainStatus`] summary evaluated at `now_ms`.
    ///
    /// # Errors
    /// Returns a diagnostic if loading state fails.
    pub fn status_at(
        &self,
        now_ms: u64,
    ) -> Result<kiln_review_core::merge_train::MergeTrainStatus, String> {
        Ok(self.load_state()?.status_at(now_ms))
    }

    /// Return the live [`kiln_review_core::merge_train::MergeTrainStatus`] evaluated at `now_ms` together with
    /// the persisted SQLite `updated_ms` timestamp (`0` when no row exists yet).
    ///
    /// # Errors
    /// Returns a diagnostic if the lock is poisoned or SQLite read/decode fails.
    pub fn status_with_updated_ms(
        &self,
        now_ms: u64,
    ) -> Result<(kiln_review_core::merge_train::MergeTrainStatus, u64), String> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        let (state, updated_ms) = super::codec::load_state_with_updated_ms_from_conn(&guard)?;
        Ok((state.status_at(now_ms), updated_ms))
    }

    /// Atomically apply one [`kiln_review_core::merge_train::MergeTrainCommand`] inside an `IMMEDIATE` SQLite
    /// transaction and persist the updated state before returning the new status
    /// and [`kiln_review_core::merge_train::CommandOutcome`].
    ///
    /// # Errors
    /// Returns [`MergeTrainStoreError::Domain`] for domain refusals or
    /// [`MergeTrainStoreError::Storage`] for persistence errors.
    pub fn apply(
        &self,
        command: kiln_review_core::merge_train::MergeTrainCommand,
        updated_ms: u64,
    ) -> Result<
        (
            kiln_review_core::merge_train::MergeTrainStatus,
            kiln_review_core::merge_train::CommandOutcome,
        ),
        MergeTrainStoreError,
    > {
        let (status, outcomes) = self.apply_sequence(vec![command], updated_ms)?;
        let outcome = outcomes.into_iter().next().ok_or_else(|| {
            MergeTrainStoreError::Storage("missing merge train command outcome".to_owned())
        })?;
        Ok((status, outcome))
    }

    /// Atomically apply an ordered sequence of [`kiln_review_core::merge_train::MergeTrainCommand`]s inside ONE
    /// `IMMEDIATE` SQLite transaction and persist the updated state.
    ///
    /// # Errors
    /// Returns [`MergeTrainStoreError::Domain`] for domain refusals or
    /// [`MergeTrainStoreError::Storage`] for persistence errors.
    pub fn apply_sequence(
        &self,
        commands: Vec<kiln_review_core::merge_train::MergeTrainCommand>,
        updated_ms: u64,
    ) -> Result<
        (
            kiln_review_core::merge_train::MergeTrainStatus,
            Vec<kiln_review_core::merge_train::CommandOutcome>,
        ),
        MergeTrainStoreError,
    > {
        let mut guard = self.connection.lock().map_err(|_| {
            MergeTrainStoreError::Storage("merge train store lock is poisoned".to_owned())
        })?;
        let tx = guard
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| {
                MergeTrainStoreError::Storage(format!(
                    "cannot start merge train transaction: {error}"
                ))
            })?;
        let mut state =
            super::codec::load_state_from_conn(&tx).map_err(MergeTrainStoreError::Storage)?;
        if commands.is_empty() {
            return Ok((state.status_at(updated_ms), Vec::new()));
        }
        let mut outcomes = Vec::with_capacity(commands.len());
        for command in commands {
            let outcome = state.apply(command).map_err(MergeTrainStoreError::Domain)?;
            outcomes.push(outcome);
        }
        super::codec::persist_state_tx(&tx, &state, updated_ms)?;
        tx.commit().map_err(|error| {
            MergeTrainStoreError::Storage(format!("cannot commit merge train state: {error}"))
        })?;
        Ok((state.status_at(updated_ms), outcomes))
    }

    /// Atomically validate and update the persisted [`kiln_review_core::merge_train::MergeTrainPolicy`]
    /// (for example enabling `ConflictAware` grouping or tuning `idle_fast_flush_ms`)
    /// inside an `IMMEDIATE` SQLite transaction.
    ///
    /// # Errors
    /// Returns [`MergeTrainStoreError::Domain`] if `policy` fails validation or forbids the
    /// train's active `target_branch`, or [`MergeTrainStoreError::Storage`] on persistence failure.
    pub fn update_policy(
        &self,
        policy: kiln_review_core::merge_train::MergeTrainPolicy,
        updated_ms: u64,
    ) -> Result<kiln_review_core::merge_train::MergeTrainStatus, MergeTrainStoreError> {
        policy.validate().map_err(MergeTrainStoreError::Domain)?;
        let mut guard = self.connection.lock().map_err(|_| {
            MergeTrainStoreError::Storage("merge train store lock is poisoned".to_owned())
        })?;
        let tx = guard
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| {
                MergeTrainStoreError::Storage(format!(
                    "cannot start merge train policy transaction: {error}"
                ))
            })?;
        let mut state =
            super::codec::load_state_from_conn(&tx).map_err(MergeTrainStoreError::Storage)?;
        policy
            .check_target_branch(&state.target_branch)
            .map_err(MergeTrainStoreError::Domain)?;
        state.policy = policy;
        super::codec::persist_state_tx(&tx, &state, updated_ms)?;
        tx.commit().map_err(|error| {
            MergeTrainStoreError::Storage(format!("cannot commit merge train policy: {error}"))
        })?;
        Ok(state.status_at(updated_ms))
    }

    /// Atomically apply one [`kiln_ci_core::speculative_train::TrainEvent`] to
    /// the persisted [`kiln_ci_core::speculative_train::SpeculativeTrainState`]
    /// inside an `IMMEDIATE` SQLite transaction.
    ///
    /// # Errors
    /// Returns [`SpeculativeStoreError::Domain`] on state-machine refusal or
    /// [`SpeculativeStoreError::Storage`] on persistence errors.
    pub fn apply_speculative_event(
        &self,
        event: kiln_ci_core::speculative_train::TrainEvent,
        updated_ms: u64,
    ) -> Result<
        (
            kiln_ci_core::speculative_train::SpeculativeTrainState,
            Vec<kiln_ci_core::speculative_train::TrainEffect>,
        ),
        SpeculativeStoreError,
    > {
        let mut guard = self.connection.lock().map_err(|_| {
            SpeculativeStoreError::Storage("merge train store lock is poisoned".to_owned())
        })?;
        let tx = guard
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| {
                SpeculativeStoreError::Storage(format!(
                    "cannot start speculative train transaction: {error}"
                ))
            })?;
        let current = super::codec::load_speculative_state_from_conn(&tx)
            .map_err(SpeculativeStoreError::Storage)?;
        let (next, effects) = current.apply(event).map_err(SpeculativeStoreError::Domain)?;
        super::codec::persist_speculative_state_tx(&tx, &next, updated_ms)?;
        tx.commit().map_err(|error| {
            SpeculativeStoreError::Storage(format!(
                "cannot commit speculative train state: {error}"
            ))
        })?;
        Ok((next, effects))
    }

    /// Initialize or reconfigure the persisted speculative train `base_revision`
    /// and `max_depth` when the train is idle (no active slots).
    ///
    /// # Errors
    /// Returns a diagnostic if the train is currently active, `max_depth` is
    /// out of bounds, or SQLite persistence fails.
    pub fn configure_speculative_train_when_idle(
        &self,
        base_revision: kiln_types::ContentId,
        max_depth: usize,
        updated_ms: u64,
    ) -> Result<kiln_ci_core::speculative_train::SpeculativeTrainState, String> {
        let mut guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        let tx = guard
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|error| format!("cannot start speculative train transaction: {error}"))?;
        let current = super::codec::load_speculative_state_from_conn(&tx)?;
        if !current.slots.is_empty() {
            return Err("cannot reconfigure speculative train while slots are active".to_owned());
        }
        let next =
            kiln_ci_core::speculative_train::SpeculativeTrainState::new(base_revision, max_depth)
                .map_err(|error| error.to_string())?;
        super::codec::persist_speculative_state_tx(&tx, &next, updated_ms)
            .map_err(|error| error.to_string())?;
        tx.commit()
            .map_err(|error| format!("cannot commit speculative train state: {error}"))?;
        Ok(next)
    }

    /// Capture a consistent SQLite snapshot image of the merge train store.
    ///
    /// # Errors
    /// Returns a diagnostic if locking, `VACUUM INTO`, or bounded reading fails.
    pub fn snapshot_sqlite_bytes(&self, max_bytes: usize) -> Result<Vec<u8>, String> {
        let _guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        crate::base::ledger::snapshot_sqlite_file(&self.path, max_bytes)
    }

    /// Install a verified snapshot image into the live merge train SQLite
    /// connection via the WAL-safe SQLite Online Backup API (`rusqlite::backup`).
    ///
    /// # Errors
    /// Returns a diagnostic if verification, page-size check, backup, or
    /// state reload fails.
    pub fn install_sqlite_snapshot(&self, bytes: &[u8], max_bytes: usize) -> Result<(), String> {
        let tmp_path =
            crate::base::ledger::stage_verified_sqlite_snapshot(&self.path, bytes, max_bytes)?;
        let install_res = (|| -> Result<(), String> {
            let mut guard = self
                .connection
                .lock()
                .map_err(|_| "merge train store lock is poisoned".to_owned())?;
            crate::base::ledger::backup_staged_sqlite_into_conn(&tmp_path, &mut guard)?;
            let _verified = super::codec::load_state_from_conn(&guard)?;
            let _verified_spec = super::codec::load_speculative_state_from_conn(&guard)?;
            Ok(())
        })();
        if std::fs::remove_file(&tmp_path).is_err() {
            // Best-effort cleanup of staged temp file.
        }
        install_res
    }
}
