//! SQLite row decoding, validation, encoding, and explicit initial state for merge train persistence.

use rusqlite::OptionalExtension;

/// Persisted envelope schema tag stored alongside the serialized state.
pub const MERGE_TRAIN_STORE_SCHEMA: &str = "kiln.merge-train-store.v1";
/// Persisted envelope schema tag for [`kiln_ci_core::speculative_train::SpeculativeTrainState`].
pub const SPECULATIVE_TRAIN_STORE_SCHEMA: &str = "kiln.speculative-train-store.v1";
/// Maximum serialized byte size of [`kiln_review_core::merge_train::MergeTrainState`] persisted in SQLite (2 MiB).
pub const MAX_MERGE_TRAIN_STATE_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn persist_state_tx(
    tx: &rusqlite::Transaction<'_>,
    state: &kiln_review_core::merge_train::MergeTrainState,
    updated_ms: u64,
) -> Result<(), super::ledger::MergeTrainStoreError> {
    let encoded = serde_json::to_vec(state).map_err(|error| {
        super::ledger::MergeTrainStoreError::Storage(format!(
            "cannot encode merge train state: {error}"
        ))
    })?;
    if encoded.len() > MAX_MERGE_TRAIN_STATE_BYTES {
        return Err(super::ledger::MergeTrainStoreError::Storage(format!(
            "merge train state ({} bytes) exceeds limit ({MAX_MERGE_TRAIN_STATE_BYTES} bytes)",
            encoded.len()
        )));
    }
    let updated_i64 = i64::try_from(updated_ms).map_err(|_| {
        super::ledger::MergeTrainStoreError::Storage(
            "merge train updated_ms exceeds SQLite i64 range".to_owned(),
        )
    })?;
    tx.execute(
        "INSERT INTO merge_train_state (id, schema, document, updated_ms)
         VALUES (1, ?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET
             schema = excluded.schema,
             document = excluded.document,
             updated_ms = excluded.updated_ms",
        rusqlite::params![MERGE_TRAIN_STORE_SCHEMA, encoded, updated_i64],
    )
    .map_err(|error| {
        super::ledger::MergeTrainStoreError::Storage(format!(
            "cannot persist merge train state: {error}"
        ))
    })?;
    Ok(())
}

pub(super) fn persist_speculative_state_tx(
    tx: &rusqlite::Transaction<'_>,
    state: &kiln_ci_core::speculative_train::SpeculativeTrainState,
    updated_ms: u64,
) -> Result<(), super::ledger::SpeculativeStoreError> {
    let encoded = serde_json::to_vec(state).map_err(|error| {
        super::ledger::SpeculativeStoreError::Storage(format!(
            "cannot encode speculative train state: {error}"
        ))
    })?;
    if encoded.len() > MAX_MERGE_TRAIN_STATE_BYTES {
        return Err(super::ledger::SpeculativeStoreError::Storage(format!(
            "speculative train state ({} bytes) exceeds limit ({MAX_MERGE_TRAIN_STATE_BYTES} bytes)",
            encoded.len()
        )));
    }
    let updated_i64 = i64::try_from(updated_ms).map_err(|_| {
        super::ledger::SpeculativeStoreError::Storage(
            "speculative train updated_ms exceeds SQLite i64 range".to_owned(),
        )
    })?;
    tx.execute(
        "INSERT INTO speculative_train_state (id, schema, document, updated_ms)
         VALUES (1, ?1, ?2, ?3)
         ON CONFLICT(id) DO UPDATE SET
             schema = excluded.schema,
             document = excluded.document,
             updated_ms = excluded.updated_ms",
        rusqlite::params![SPECULATIVE_TRAIN_STORE_SCHEMA, encoded, updated_i64],
    )
    .map_err(|error| {
        super::ledger::SpeculativeStoreError::Storage(format!(
            "cannot persist speculative train state: {error}"
        ))
    })?;
    Ok(())
}

pub(super) fn initial_state() -> kiln_review_core::merge_train::MergeTrainState {
    let mut allowed_targets = std::collections::BTreeSet::new();
    allowed_targets.insert(kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned());
    kiln_review_core::merge_train::MergeTrainState {
        schema_version: kiln_review_core::merge_train::MERGE_TRAIN_STATE_VERSION,
        repository: None,
        target_branch: kiln_review_core::merge_train::DEFAULT_TARGET_BRANCH.to_owned(),
        target_base_sha: None,
        policy: kiln_review_core::merge_train::MergeTrainPolicy {
            allowed_targets,
            forbid_main_target: true,
            max_train_entries: kiln_review_core::merge_train::MAX_TRAIN_ENTRIES,
            max_batch_size: kiln_review_core::merge_train::MAX_BATCH_SIZE,
            batch_wait_ms: kiln_review_core::merge_train::DEFAULT_BATCH_WAIT_MS,
            green_window_ms: kiln_review_core::merge_train::DEFAULT_GREEN_WINDOW_MS,
            max_conflict_iterations: kiln_review_core::merge_train::DEFAULT_MAX_CONFLICT_ITERATIONS,
            mechanical_allowlist: kiln_review_core::merge_train::MechanicalAllowlist {
                rules: Vec::new(),
            },
            grouping_mode: kiln_review_core::merge_train::BatchGroupingMode::StrictFifo,
            max_fifo_skips: kiln_review_core::merge_train::DEFAULT_MAX_FIFO_SKIPS,
        },
        paused: false,
        paused_by: None,
        paused_reason: None,
        paused_at_ms: None,
        last_resumed_by: None,
        last_resumed_at_ms: None,
        next_batch_seq: 0,
        queued: Vec::new(),
        active_batch: None,
        bisect: None,
        metrics: kiln_review_core::merge_train::MergeTrainMetrics {
            enqueued_total: 0,
            landed_total: 0,
            auto_dequeued_sync_total: 0,
            mechanical_autofix_total: 0,
            logic_kickback_total: 0,
            batch_ci_runs_total: 0,
            bisect_ejected_total: 0,
            interacting_pair_ejected_total: 0,
            target_drift_invalidations_total: 0,
            total_wait_ms: 0,
            conflict_iterations_total: 0,
            conflict_aware_reorders_total: 0,
        },
        recent_events: Vec::new(),
    }
}

pub(super) fn initial_speculative_state()
-> Result<kiln_ci_core::speculative_train::SpeculativeTrainState, String> {
    let base_revision = kiln_types::ContentId::from_blake3_hex("0".repeat(64))
        .map_err(|error| format!("invalid initial speculative base revision: {}", error.message))?;
    kiln_ci_core::speculative_train::SpeculativeTrainState::new(
        base_revision,
        kiln_ci_core::speculative_train::MAX_TRAIN_DEPTH,
    )
    .map_err(|error| format!("cannot build initial speculative train state: {error}"))
}

pub(super) fn load_state_from_conn(
    conn: &rusqlite::Connection,
) -> Result<kiln_review_core::merge_train::MergeTrainState, String> {
    Ok(load_state_with_updated_ms_from_conn(conn)?.0)
}

pub(super) fn load_state_with_updated_ms_from_conn(
    conn: &rusqlite::Connection,
) -> Result<(kiln_review_core::merge_train::MergeTrainState, u64), String> {
    let row: Option<(String, Vec<u8>, i64)> = conn
        .query_row(
            "SELECT schema, document, updated_ms FROM merge_train_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| format!("cannot read merge train state: {error}"))?;
    let Some((schema, bytes, updated_i64)) = row else {
        return Ok((initial_state(), 0));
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
    let state: kiln_review_core::merge_train::MergeTrainState = serde_json::from_slice(&bytes)
        .map_err(|error| format!("persisted merge train state is malformed: {error}"))?;
    if state.schema_version != kiln_review_core::merge_train::MERGE_TRAIN_STATE_VERSION {
        return Err(format!(
            "unsupported merge train state version {} (expected {})",
            state.schema_version,
            kiln_review_core::merge_train::MERGE_TRAIN_STATE_VERSION
        ));
    }
    state
        .policy
        .validate()
        .map_err(|error| format!("persisted merge train policy is invalid: {error}"))?;
    let updated_ms = u64::try_from(updated_i64)
        .map_err(|_| format!("persisted merge train updated_ms ({updated_i64}) is negative"))?;
    Ok((state, updated_ms))
}

pub(super) fn load_speculative_state_from_conn(
    conn: &rusqlite::Connection,
) -> Result<kiln_ci_core::speculative_train::SpeculativeTrainState, String> {
    let row: Option<(String, Vec<u8>, i64)> = conn
        .query_row(
            "SELECT schema, document, updated_ms FROM speculative_train_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|error| format!("cannot read speculative train state: {error}"))?;
    let Some((schema, bytes, updated_i64)) = row else {
        return initial_speculative_state();
    };
    if schema != SPECULATIVE_TRAIN_STORE_SCHEMA {
        return Err(format!(
            "unsupported speculative train store schema `{schema}` (expected `{SPECULATIVE_TRAIN_STORE_SCHEMA}`)"
        ));
    }
    if bytes.len() > MAX_MERGE_TRAIN_STATE_BYTES {
        return Err(format!(
            "persisted speculative train state ({} bytes) exceeds limit ({MAX_MERGE_TRAIN_STATE_BYTES} bytes)",
            bytes.len()
        ));
    }
    let _updated_ms = u64::try_from(updated_i64).map_err(|_| {
        format!("persisted speculative train updated_ms ({updated_i64}) is negative")
    })?;
    let state: kiln_ci_core::speculative_train::SpeculativeTrainState =
        serde_json::from_slice(&bytes)
            .map_err(|error| format!("persisted speculative train state is malformed: {error}"))?;
    if state.max_depth == 0
        || state.max_depth > kiln_ci_core::speculative_train::MAX_TRAIN_DEPTH
        || state.slots.len() > state.max_depth
    {
        return Err("persisted speculative train state exceeds depth bounds".to_owned());
    }
    Ok(state)
}
