//! Persistent SQLite-backed shell around [`kiln_review_core::merge_train::MergeTrainState`].
//!
//! Stores a single bounded state document (`id = 1`) in a dedicated SQLite
//! database beside the fleet store (`<database>.merge-train.sqlite`) with
//! atomic `IMMEDIATE` transactions and `synchronous = FULL`, guaranteeing
//! zero unbounded table growth and clean restart replay.

use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use kiln_review_core::merge_train::{
    CommandOutcome, MERGE_TRAIN_STATE_VERSION, MergeTrainCommand, MergeTrainError, MergeTrainState,
    MergeTrainStatus,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

/// Persisted envelope schema tag stored alongside the serialized state.
pub const MERGE_TRAIN_STORE_SCHEMA: &str = "kiln.merge-train-store.v1";
/// Maximum serialized byte size of [`MergeTrainState`] persisted in SQLite (2 MiB).
pub const MAX_MERGE_TRAIN_STATE_BYTES: usize = 2 * 1024 * 1024;
/// Hard SQLite page ceiling (4096 * 4 KiB = 16 MiB) preventing unbounded DB growth.
const MAX_MERGE_TRAIN_DB_PAGES: u32 = 4_096;
/// SQLite busy timeout when serializing concurrent writers.
const MERGE_TRAIN_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Error returned by [`MergeTrainStore`] mutations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MergeTrainStoreError {
    /// Domain validation or state-machine refusal from `kiln-review-core`.
    Domain(MergeTrainError),
    /// SQLite I/O, locking, encoding, or corruption failure.
    Storage(String),
}

impl fmt::Display for MergeTrainStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Domain(err) => write!(f, "{err}"),
            Self::Storage(msg) => f.write_str(msg),
        }
    }
}

/// Durable SQLite-backed persistence shell for the merge train state machine.
pub struct MergeTrainStore {
    path: PathBuf,
    connection: Mutex<Connection>,
}

impl fmt::Debug for MergeTrainStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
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
    pub fn open(fleet_database: &Path) -> Result<Self, String> {
        let path = PathBuf::from(format!("{}.merge-train.sqlite", fleet_database.display()));
        Self::open_path(&path)
    }

    /// Open or initialize the merge train SQLite store at an explicit `path`.
    ///
    /// # Errors
    /// Returns a diagnostic if the SQLite database cannot be opened, schema
    /// initialization fails, or an existing persisted state document is corrupt.
    pub fn open_path(path: &Path) -> Result<Self, String> {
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
        let connection = Connection::open(path).map_err(|error| {
            format!(
                "cannot open merge train database {}: {error}",
                path.display()
            )
        })?;
        connection
            .busy_timeout(Duration::from_millis(MERGE_TRAIN_BUSY_TIMEOUT_MS))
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
                 );",
            )
            .map_err(|error| format!("cannot initialize merge train schema: {error}"))?;

        // Validate any pre-existing persisted state eagerly on startup so corrupt
        // storage fails closed instead of silently serving stale defaults.
        let _ = load_state_from_conn(&connection)?;

        Ok(Self {
            path: path.to_path_buf(),
            connection: Mutex::new(connection),
        })
    }

    /// Path to the underlying SQLite database file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Load the latest persisted [`MergeTrainState`] snapshot.
    ///
    /// # Errors
    /// Returns a diagnostic if the lock is poisoned or SQLite read/decode fails.
    pub fn load_state(&self) -> Result<MergeTrainState, String> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        load_state_from_conn(&guard)
    }

    /// Return the read-only [`MergeTrainStatus`] summary from persisted state.
    ///
    /// # Errors
    /// Returns a diagnostic if loading state fails.
    pub fn status(&self) -> Result<MergeTrainStatus, String> {
        Ok(self.load_state()?.status())
    }

    /// Atomically apply one [`MergeTrainCommand`] inside an `IMMEDIATE` SQLite
    /// transaction and persist the updated state before returning the new status
    /// and [`CommandOutcome`].
    ///
    /// On domain error, the transaction is rolled back and SQLite is unchanged.
    ///
    /// # Errors
    /// Returns [`MergeTrainStoreError::Domain`] for domain refusals or
    /// [`MergeTrainStoreError::Storage`] for persistence errors.
    pub fn apply(
        &self,
        command: MergeTrainCommand,
        updated_ms: u64,
    ) -> Result<(MergeTrainStatus, CommandOutcome), MergeTrainStoreError> {
        let mut guard = self.connection.lock().map_err(|_| {
            MergeTrainStoreError::Storage("merge train store lock is poisoned".to_owned())
        })?;
        let tx = guard
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| {
                MergeTrainStoreError::Storage(format!(
                    "cannot start merge train transaction: {error}"
                ))
            })?;
        let mut state = load_state_from_conn(&tx).map_err(MergeTrainStoreError::Storage)?;
        let outcome = state.apply(command).map_err(MergeTrainStoreError::Domain)?;
        let encoded = serde_json::to_vec(&state).map_err(|error| {
            MergeTrainStoreError::Storage(format!("cannot encode merge train state: {error}"))
        })?;
        if encoded.len() > MAX_MERGE_TRAIN_STATE_BYTES {
            return Err(MergeTrainStoreError::Storage(format!(
                "merge train state ({} bytes) exceeds limit ({MAX_MERGE_TRAIN_STATE_BYTES} bytes)",
                encoded.len()
            )));
        }
        let updated_i64 = i64::try_from(updated_ms).unwrap_or(i64::MAX);
        tx.execute(
            "INSERT INTO merge_train_state (id, schema, document, updated_ms)
             VALUES (1, ?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                 schema = excluded.schema,
                 document = excluded.document,
                 updated_ms = excluded.updated_ms",
            params![MERGE_TRAIN_STORE_SCHEMA, encoded, updated_i64],
        )
        .map_err(|error| {
            MergeTrainStoreError::Storage(format!("cannot persist merge train state: {error}"))
        })?;
        tx.commit().map_err(|error| {
            MergeTrainStoreError::Storage(format!("cannot commit merge train state: {error}"))
        })?;
        Ok((state.status(), outcome))
    }
}

fn load_state_from_conn(conn: &Connection) -> Result<MergeTrainState, String> {
    let row: Option<(String, Vec<u8>)> = conn
        .query_row(
            "SELECT schema, document FROM merge_train_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|error| format!("cannot read merge train state: {error}"))?;
    let Some((schema, bytes)) = row else {
        return Ok(MergeTrainState::default());
    };
    if schema != MERGE_TRAIN_STORE_SCHEMA {
        return Err(format!(
            "unsupported merge train store schema `{schema}` (expected `{MERGE_TRAIN_STORE_SCHEMA}`)"
        ));
    }
    if bytes.len() > MAX_MERGE_TRAIN_STATE_BYTES {
        return Err(format!(
            "persisted merge train state ({} bytes) exceeds limit ({MAX_MERGE_TRAIN_STATE_BYTES} bytes)",
            bytes.len()
        ));
    }
    let state: MergeTrainState = serde_json::from_slice(&bytes)
        .map_err(|error| format!("persisted merge train state is malformed: {error}"))?;
    if state.schema_version != MERGE_TRAIN_STATE_VERSION {
        return Err(format!(
            "unsupported merge train state version {} (expected {MERGE_TRAIN_STATE_VERSION})",
            state.schema_version
        ));
    }
    state
        .policy
        .validate()
        .map_err(|error| format!("persisted merge train policy is invalid: {error}"))?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_store_persists_state_across_reopen_and_rolls_back_domain_errors() -> Result<(), String>
    {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let fleet_db = dir.path().join("fleet.sqlite");
        let store = MergeTrainStore::open(&fleet_db)?;

        let initial = store.status()?;
        assert!(!initial.paused);
        assert_eq!(initial.target_branch, "dev");
        assert!(initial.queue.is_empty());

        let (after_enq, outcome) = store
            .apply(
                MergeTrainCommand::Enqueue {
                    pr_number: 42,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    change_id: Some("kzvqplmx".to_owned()),
                    author: "alice".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_000),
                    enqueued_at_ms: 10_000,
                },
                10_000,
            )
            .map_err(|error| error.to_string())?;
        assert_eq!(outcome.queue_position, Some(1));
        assert_eq!(after_enq.queue.len(), 1);

        // Domain error (targeting main) fails closed without mutating persisted state.
        let main_err = store.apply(
            MergeTrainCommand::Enqueue {
                pr_number: 43,
                repository: "OnixResearch/kiln".to_owned(),
                target_branch: "main".to_owned(),
                head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                change_id: None,
                author: "bob".to_owned(),
                reviewed: true,
                last_green_ms: Some(9_500),
                enqueued_at_ms: 10_500,
            },
            10_500,
        );
        assert!(matches!(
            main_err,
            Err(MergeTrainStoreError::Domain(
                MergeTrainError::TargetBranchForbidden { .. }
            ))
        ));

        let (paused, _) = store
            .apply(
                MergeTrainCommand::Pause {
                    actor: "zulip:britton".to_owned(),
                    reason: "hotfix window".to_owned(),
                    at_ms: 11_000,
                },
                11_000,
            )
            .map_err(|error| error.to_string())?;
        assert!(paused.paused);
        assert_eq!(paused.paused_by.as_deref(), Some("zulip:britton"));
        assert_eq!(paused.paused_reason.as_deref(), Some("hotfix window"));
        drop(store);

        // Reopen from disk and verify exact state survived cleanly.
        let reopened = MergeTrainStore::open(&fleet_db)?;
        let status = reopened.status()?;
        assert!(status.paused);
        assert_eq!(status.paused_by.as_deref(), Some("zulip:britton"));
        assert_eq!(status.paused_reason.as_deref(), Some("hotfix window"));
        assert_eq!(status.queue.len(), 1);
        assert_eq!(
            status.queue.first().map(|entry| entry.entry.pr_number),
            Some(42)
        );
        assert_eq!(status.metrics.enqueued_total, 1);
        Ok(())
    }
}
