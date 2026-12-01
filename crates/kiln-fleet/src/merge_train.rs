//! Persistent SQLite-backed shell around [`kiln_review_core::merge_train::MergeTrainState`].
//!
//! Stores a single bounded state document (`id = 1`) in a dedicated SQLite
//! database beside the fleet store (`<database>.merge-train.sqlite`) with
//! atomic `IMMEDIATE` transactions and `synchronous = FULL`, guaranteeing
//! zero unbounded table growth and clean restart replay.

use std::fmt;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kiln_review_core::merge_train::{
    CommandOutcome, MERGE_TRAIN_STATE_VERSION, MergeTrainCommand, MergeTrainError, MergeTrainEvent,
    MergeTrainEventKind, MergeTrainState, MergeTrainStatus,
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::json;

use crate::config::MergeTrainHookConfig;

/// Persisted envelope schema tag stored alongside the serialized state.
pub const MERGE_TRAIN_STORE_SCHEMA: &str = "kiln.merge-train-store.v1";
/// Maximum serialized byte size of [`MergeTrainState`] persisted in SQLite (2 MiB).
pub const MAX_MERGE_TRAIN_STATE_BYTES: usize = 2 * 1024 * 1024;
/// Hard SQLite page ceiling (4096 * 4 KiB = 16 MiB) preventing unbounded DB growth.
const MAX_MERGE_TRAIN_DB_PAGES: u32 = 4_096;
/// SQLite busy timeout when serializing concurrent writers.
const MERGE_TRAIN_BUSY_TIMEOUT_MS: u64 = 5_000;

/// Environment variable set to the matching hook identifier for command hooks.
pub const ENV_MERGE_TRAIN_HOOK_ID: &str = "KILN_MERGE_TRAIN_HOOK_ID";
/// Environment variable set to the event kind (`snake_case`) for command hooks.
pub const ENV_MERGE_TRAIN_EVENT_KIND: &str = "KILN_MERGE_TRAIN_EVENT_KIND";
/// Environment variable set to the repository slug for command hooks.
pub const ENV_MERGE_TRAIN_REPO: &str = "KILN_MERGE_TRAIN_REPO";
/// Environment variable set to the target branch for command hooks.
pub const ENV_MERGE_TRAIN_TARGET: &str = "KILN_MERGE_TRAIN_TARGET";
/// Upper bound on concurrent background merge-train hook execution threads.
pub const MAX_CONCURRENT_HOOK_DISPATCHES: usize = 32;
/// Maximum stderr bytes retained from a failing hook command for diagnostics.
const MAX_HOOK_STDERR_BYTES: usize = 4_096;
/// Chunk size used while draining hook stderr.
const STDERR_READ_CHUNK_BYTES: usize = 1_024;
/// Poll cadence while waiting on a hook process with a bounded timeout.
const HOOK_POLL_INTERVAL_MS: u64 = 10;

static IN_FLIGHT_HOOK_DISPATCHES: AtomicUsize = AtomicUsize::new(0);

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

    /// Return the read-only [`MergeTrainStatus`] summary evaluated at `now_ms`.
    ///
    /// # Errors
    /// Returns a diagnostic if loading state fails.
    pub fn status_at(&self, now_ms: u64) -> Result<MergeTrainStatus, String> {
        Ok(self.load_state()?.status_at(now_ms))
    }

    /// Return the live [`MergeTrainStatus`] evaluated at `now_ms` together with
    /// the persisted SQLite `updated_ms` timestamp (`0` when no row exists yet).
    ///
    /// # Errors
    /// Returns a diagnostic if the lock is poisoned or SQLite read/decode fails.
    pub fn status_with_updated_ms(&self, now_ms: u64) -> Result<(MergeTrainStatus, u64), String> {
        let guard = self
            .connection
            .lock()
            .map_err(|_| "merge train store lock is poisoned".to_owned())?;
        let (state, updated_ms) = load_state_with_updated_ms_from_conn(&guard)?;
        Ok((state.status_at(now_ms), updated_ms))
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
        let (status, outcomes) = self.apply_sequence(vec![command], updated_ms)?;
        let outcome = outcomes.into_iter().next().unwrap_or_default();
        Ok((status, outcome))
    }

    /// Atomically apply an ordered sequence of [`MergeTrainCommand`]s inside ONE
    /// `IMMEDIATE` SQLite transaction and persist the updated state before
    /// returning the new status and per-command [`CommandOutcome`]s.
    ///
    /// If any command in `commands` fails validation or state transition, the
    /// entire transaction rolls back cleanly and SQLite is unchanged.
    ///
    /// # Errors
    /// Returns [`MergeTrainStoreError::Domain`] for domain refusals or
    /// [`MergeTrainStoreError::Storage`] for persistence errors.
    pub fn apply_sequence(
        &self,
        commands: Vec<MergeTrainCommand>,
        updated_ms: u64,
    ) -> Result<(MergeTrainStatus, Vec<CommandOutcome>), MergeTrainStoreError> {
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
        if commands.is_empty() {
            return Ok((state.status_at(updated_ms), Vec::new()));
        }
        let mut outcomes = Vec::with_capacity(commands.len());
        for command in commands {
            let outcome = state.apply(command).map_err(MergeTrainStoreError::Domain)?;
            outcomes.push(outcome);
        }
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
        Ok((state.status_at(updated_ms), outcomes))
    }
}

/// Pure filter returning enabled merge-train hooks subscribed to `kind`.
#[must_use]
pub fn matching_merge_train_hooks(
    hooks: &[MergeTrainHookConfig],
    kind: MergeTrainEventKind,
) -> Vec<&MergeTrainHookConfig> {
    hooks.iter().filter(|hook| hook.matches(kind)).collect()
}

struct InFlightHookGuard;

impl InFlightHookGuard {
    fn try_acquire() -> Option<Self> {
        IN_FLIGHT_HOOK_DISPATCHES
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                (current < MAX_CONCURRENT_HOOK_DISPATCHES).then_some(current + 1)
            })
            .ok()
            .map(|_| Self)
    }
}

impl Drop for InFlightHookGuard {
    fn drop(&mut self) {
        IN_FLIGHT_HOOK_DISPATCHES.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Best-effort, non-blocking dispatch of one provider-neutral [`MergeTrainEvent`]
/// to every enabled hook in `hooks` matching `event.kind`.
///
/// Each matching hook executes on a bounded background thread using explicit
/// `argv` (never a shell), receives the JSON-serialized [`MergeTrainEvent`] on
/// stdin, sees `KILN_MERGE_TRAIN_{HOOK_ID,EVENT_KIND,REPO,TARGET}` in its
/// environment, and is killed if it exceeds `timeout_ms`.
pub fn dispatch_merge_train_event(hooks: &[MergeTrainHookConfig], event: &MergeTrainEvent) {
    let matching = matching_merge_train_hooks(hooks, event.kind);
    if matching.is_empty() {
        return;
    }
    let payload = match serde_json::to_vec(event) {
        Ok(bytes) => Arc::new(bytes),
        Err(error) => {
            crate::log::warn(
                "merge_train.hook_encode_failed",
                json!({
                    "event_kind": event.kind.as_str(),
                    "repository": event.repository,
                    "target_branch": event.target_branch,
                    "error": error.to_string(),
                }),
            );
            return;
        }
    };

    for hook in matching {
        let Some(guard) = InFlightHookGuard::try_acquire() else {
            crate::log::warn(
                "merge_train.hook_dropped",
                json!({
                    "hook_id": hook.id,
                    "event_kind": event.kind.as_str(),
                    "repository": event.repository,
                    "target_branch": event.target_branch,
                    "reason": "concurrency_limit_reached",
                }),
            );
            continue;
        };
        let hook_owned = hook.clone();
        let event_owned = event.clone();
        let payload_ref = Arc::clone(&payload);
        let thread_name = format!("kiln-mt-hook-{}", hook.id);
        let spawn_result = std::thread::Builder::new()
            .name(thread_name)
            .spawn(move || {
                let _guard = guard;
                let started = Instant::now();
                match execute_merge_train_hook(&hook_owned, &event_owned, &payload_ref) {
                    Ok(()) => {
                        let duration_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        crate::log::info(
                            "merge_train.hook_delivered",
                            json!({
                                "hook_id": hook_owned.id,
                                "event_kind": event_owned.kind.as_str(),
                                "repository": event_owned.repository,
                                "target_branch": event_owned.target_branch,
                                "duration_ms": duration_ms,
                            }),
                        );
                    }
                    Err(error) => {
                        let duration_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        crate::log::warn(
                            "merge_train.hook_failed",
                            json!({
                                "hook_id": hook_owned.id,
                                "event_kind": event_owned.kind.as_str(),
                                "repository": event_owned.repository,
                                "target_branch": event_owned.target_branch,
                                "duration_ms": duration_ms,
                                "error": error,
                            }),
                        );
                    }
                }
            });
        if let Err(error) = spawn_result {
            crate::log::warn(
                "merge_train.hook_spawn_failed",
                json!({
                    "hook_id": hook.id,
                    "event_kind": event.kind.as_str(),
                    "repository": event.repository,
                    "target_branch": event.target_branch,
                    "error": error.to_string(),
                }),
            );
        }
    }
}

/// Synchronously execute one validated command hook with explicit `argv`, JSON
/// event payload on stdin, `KILN_MERGE_TRAIN_*` env vars, and a hard timeout.
pub(crate) fn execute_merge_train_hook(
    hook: &MergeTrainHookConfig,
    event: &MergeTrainEvent,
    payload: &[u8],
) -> Result<(), String> {
    let mut child = Command::new(&hook.executable)
        .args(&hook.args)
        .env(ENV_MERGE_TRAIN_HOOK_ID, &hook.id)
        .env(ENV_MERGE_TRAIN_EVENT_KIND, event.kind.as_str())
        .env(ENV_MERGE_TRAIN_REPO, &event.repository)
        .env(ENV_MERGE_TRAIN_TARGET, &event.target_branch)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("failed to spawn hook command: {error}"))?;

    let payload_owned = payload.to_vec();
    let stdin_writer = child.stdin.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let _ = pipe.write_all(&payload_owned);
            let _ = pipe.flush();
        })
    });

    let stderr_reader = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut captured = Vec::new();
            let mut buf = [0u8; STDERR_READ_CHUNK_BYTES];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(read_len) => {
                        let remaining = MAX_HOOK_STDERR_BYTES.saturating_sub(captured.len());
                        if remaining > 0 {
                            let take = remaining.min(read_len);
                            if let Some(chunk) = buf.get(..take) {
                                captured.extend_from_slice(chunk);
                            }
                        }
                    }
                }
            }
            captured
        })
    });

    let deadline = Instant::now() + Duration::from_millis(hook.timeout_ms);
    let wait_outcome = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(Some(status)),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break Ok(None);
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(remaining.min(Duration::from_millis(HOOK_POLL_INTERVAL_MS)));
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("failed waiting on hook command: {error}"));
            }
        }
    };

    match wait_outcome {
        Err(reason) => Err(reason),
        Ok(None) => Err(format!(
            "hook command timed out after {}ms",
            hook.timeout_ms
        )),
        Ok(Some(status)) => {
            if let Some(handle) = stdin_writer {
                let _ = handle.join();
            }
            let stderr_bytes = stderr_reader
                .and_then(|handle| handle.join().ok())
                .unwrap_or_default();
            if status.success() {
                Ok(())
            } else {
                let code_desc = status
                    .code()
                    .map_or_else(|| "signal".to_owned(), |code| format!("exit code {code}"));
                let snippet = String::from_utf8_lossy(&stderr_bytes);
                let trimmed = snippet.trim();
                if trimmed.is_empty() {
                    Err(format!("hook command failed ({code_desc})"))
                } else {
                    Err(format!("hook command failed ({code_desc}): {trimmed}"))
                }
            }
        }
    }
}

fn load_state_from_conn(conn: &Connection) -> Result<MergeTrainState, String> {
    Ok(load_state_with_updated_ms_from_conn(conn)?.0)
}

fn load_state_with_updated_ms_from_conn(
    conn: &Connection,
) -> Result<(MergeTrainState, u64), String> {
    let row: Option<(String, Vec<u8>, i64)> = conn
        .query_row(
            "SELECT schema, document, updated_ms FROM merge_train_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| format!("cannot read merge train state: {error}"))?;
    let Some((schema, bytes, updated_i64)) = row else {
        return Ok((MergeTrainState::default(), 0));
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
    let updated_ms = u64::try_from(updated_i64).unwrap_or(0);
    Ok((state, updated_ms))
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

    #[test]
    fn apply_sequence_persists_touched_paths_and_rolls_back_atomically_on_invalid_paths()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let fleet_db = dir.path().join("fleet.sqlite");
        let store = MergeTrainStore::open(&fleet_db)?;

        let (status, outcomes) = store
            .apply_sequence(
                vec![
                    MergeTrainCommand::Enqueue {
                        pr_number: 51,
                        repository: "OnixResearch/kiln".to_owned(),
                        target_branch: "dev".to_owned(),
                        head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                        change_id: None,
                        author: "alice".to_owned(),
                        reviewed: true,
                        last_green_ms: Some(9_000),
                        enqueued_at_ms: 10_000,
                    },
                    MergeTrainCommand::SetTouchedPaths {
                        pr_number: 51,
                        touched_paths: vec![
                            "crates/z/src/lib.rs".to_owned(),
                            "crates/a/src/lib.rs".to_owned(),
                            "crates/a/src/lib.rs".to_owned(),
                        ],
                    },
                ],
                10_000,
            )
            .map_err(|error| error.to_string())?;
        assert_eq!(outcomes.len(), 2);
        assert_eq!(
            outcomes.first().and_then(|outcome| outcome.queue_position),
            Some(1)
        );
        assert_eq!(
            status
                .queue
                .first()
                .map(|entry| entry.entry.touched_paths.as_slice()),
            Some(
                [
                    "crates/a/src/lib.rs".to_owned(),
                    "crates/z/src/lib.rs".to_owned(),
                ]
                .as_slice()
            )
        );

        // Invalid path traversal rolls back the whole sequence so PR 52 is NOT enqueued.
        let bad_path_err = store.apply_sequence(
            vec![
                MergeTrainCommand::Enqueue {
                    pr_number: 52,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_owned(),
                    change_id: None,
                    author: "bob".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_500),
                    enqueued_at_ms: 10_500,
                },
                MergeTrainCommand::SetTouchedPaths {
                    pr_number: 52,
                    touched_paths: vec!["../etc/passwd".to_owned()],
                },
            ],
            10_500,
        );
        assert!(matches!(
            bad_path_err,
            Err(MergeTrainStoreError::Domain(
                MergeTrainError::InvalidInput { ref field, .. }
            )) if field == "touched_paths"
        ));

        // Oversized touched_paths (> 512) also rolls back atomically.
        let too_many: Vec<String> = (0..513).map(|i| format!("crates/p{i}/lib.rs")).collect();
        let too_many_err = store.apply_sequence(
            vec![
                MergeTrainCommand::Enqueue {
                    pr_number: 53,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "cccccccccccccccccccccccccccccccccccccccc".to_owned(),
                    change_id: None,
                    author: "carol".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_600),
                    enqueued_at_ms: 10_600,
                },
                MergeTrainCommand::SetTouchedPaths {
                    pr_number: 53,
                    touched_paths: too_many,
                },
            ],
            10_600,
        );
        assert!(matches!(
            too_many_err,
            Err(MergeTrainStoreError::Domain(
                MergeTrainError::InvalidInput { ref field, .. }
            )) if field == "touched_paths"
        ));

        let persisted = store.status()?;
        assert_eq!(persisted.queue.len(), 1);
        assert_eq!(
            persisted.queue.first().map(|entry| entry.entry.pr_number),
            Some(51)
        );
        assert_eq!(persisted.metrics.enqueued_total, 1);
        Ok(())
    }

    #[test]
    fn hook_filtering_and_execution_delivers_payload_and_enforces_timeout() -> Result<(), String> {
        use std::collections::BTreeSet;
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let out_payload = dir.path().join("payload.json");
        let out_env = dir.path().join("env.txt");
        let hook_script = dir.path().join("capture-hook.sh");
        let script = format!(
            "#!/bin/sh\nset -eu\ncat > '{}'\nprintf '%s|%s|%s|%s|%s\\n' \"$KILN_MERGE_TRAIN_HOOK_ID\" \"$KILN_MERGE_TRAIN_EVENT_KIND\" \"$KILN_MERGE_TRAIN_REPO\" \"$KILN_MERGE_TRAIN_TARGET\" \"$*\" > '{}'\n",
            out_payload.display(),
            out_env.display()
        );
        std::fs::write(&hook_script, script).map_err(|error| error.to_string())?;
        std::fs::set_permissions(&hook_script, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;

        let paused_hook = MergeTrainHookConfig {
            id: "pause-only".to_owned(),
            events: BTreeSet::from([MergeTrainEventKind::Paused]),
            executable: hook_script,
            args: vec!["--flag".to_owned(), "v1".to_owned()],
            timeout_ms: 5_000,
            enabled: true,
        };
        let disabled_hook = MergeTrainHookConfig {
            id: "disabled-wildcard".to_owned(),
            events: BTreeSet::new(),
            executable: PathBuf::from("/usr/bin/true"),
            args: Vec::new(),
            timeout_ms: 5_000,
            enabled: false,
        };

        let hooks = vec![paused_hook.clone(), disabled_hook];
        assert!(matching_merge_train_hooks(&hooks, MergeTrainEventKind::Enqueued).is_empty());
        let matched = matching_merge_train_hooks(&hooks, MergeTrainEventKind::Paused);
        assert_eq!(matched.len(), 1);
        assert_eq!(
            matched.first().map(|hook| hook.id.as_str()),
            Some("pause-only")
        );

        let event = MergeTrainEvent::new(
            MergeTrainEventKind::Paused,
            "OnixResearch/kiln",
            "dev",
            123_456,
        )
        .with_actor("operator:alice")
        .with_details("maintenance window");
        let payload = serde_json::to_vec(&event).map_err(|error| error.to_string())?;
        execute_merge_train_hook(&paused_hook, &event, &payload)?;

        let captured_payload = std::fs::read(&out_payload).map_err(|error| error.to_string())?;
        let decoded: MergeTrainEvent =
            serde_json::from_slice(&captured_payload).map_err(|error| error.to_string())?;
        assert_eq!(decoded, event);
        let captured_env = std::fs::read_to_string(&out_env).map_err(|error| error.to_string())?;
        assert_eq!(
            captured_env.trim(),
            "pause-only|paused|OnixResearch/kiln|dev|--flag v1"
        );

        // Timeout kills long-running hook cleanly.
        let slow_script = dir.path().join("slow-hook.sh");
        std::fs::write(&slow_script, "#!/bin/sh\nsleep 10\n").map_err(|error| error.to_string())?;
        std::fs::set_permissions(&slow_script, std::fs::Permissions::from_mode(0o755))
            .map_err(|error| error.to_string())?;
        let slow_hook = MergeTrainHookConfig {
            id: "slow".to_owned(),
            events: BTreeSet::new(),
            executable: slow_script,
            args: Vec::new(),
            timeout_ms: 50,
            enabled: true,
        };
        let timeout_err = execute_merge_train_hook(&slow_hook, &event, &payload);
        assert!(
            matches!(timeout_err, Err(ref msg) if msg.contains("timed out")),
            "expected timeout error, got {timeout_err:?}"
        );
        Ok(())
    }

    #[test]
    fn status_at_and_status_with_updated_ms_track_live_preview_events_and_timestamp()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| error.to_string())?;
        let fleet_db = dir.path().join("fleet.sqlite");
        let store = MergeTrainStore::open(&fleet_db)?;

        let (initial, initial_updated_ms) = store.status_with_updated_ms(5_000)?;
        assert_eq!(initial_updated_ms, 0);
        assert!(initial.next_batch_preview.is_none());
        assert!(initial.recent_events.is_empty());
        assert!(initial.policy.max_batch_size > 0);

        let (after_enq, _) = store
            .apply(
                MergeTrainCommand::Enqueue {
                    pr_number: 77,
                    repository: "OnixResearch/kiln".to_owned(),
                    target_branch: "dev".to_owned(),
                    head_sha: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned(),
                    change_id: None,
                    author: "alice".to_owned(),
                    reviewed: true,
                    last_green_ms: Some(9_000),
                    enqueued_at_ms: 10_000,
                },
                10_000,
            )
            .map_err(|error| error.to_string())?;
        assert!(after_enq.next_batch_preview.is_some());
        assert_eq!(after_enq.recent_events.len(), 1);

        let (live, updated_ms) = store.status_with_updated_ms(12_000)?;
        assert_eq!(updated_ms, 10_000);
        let preview = live
            .next_batch_preview
            .as_ref()
            .ok_or_else(|| "expected next_batch_preview".to_owned())?;
        assert_eq!(preview.planned_prs, vec![77]);
        assert_eq!(store.status_at(12_000)?, live);
        Ok(())
    }
}
