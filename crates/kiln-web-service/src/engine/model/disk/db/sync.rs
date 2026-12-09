use super::SyncedState;
use super::encode::{
    EncodedAudit, EncodedFanout, EncodedFeed, EncodedMeta, EncodedNotification, EncodedRequest,
    EncodedRun, EncodedState, u64_to_i64,
};
use super::schema::{
    INSERT_ARTIFACT_SQL, INSERT_LOG_CHUNK_SQL, INSERT_RUN_SQL, INSERT_SERVICE_META_SQL,
    UPDATE_RUN_SQL, UPDATE_SERVICE_META_SQL,
};

pub(super) fn insert_service_meta(
    tx: &rusqlite::Transaction<'_>,
    profile_id: &str,
    meta: &EncodedMeta,
) -> Result<(), String> {
    tx.execute(
        INSERT_SERVICE_META_SQL,
        rusqlite::params![
            profile_id,
            meta.version,
            meta.access_policy_identity,
            meta.automation_policy_identity,
            meta.automation_next_registration,
            meta.automation_settings_json,
            meta.automation_sources_json,
            meta.automation_requests_json,
            meta.automation_heads_json,
            meta.snapshots_json,
        ],
    )
    .map_err(|_| "service_meta insert failed")?;
    Ok(())
}

fn update_service_meta(
    tx: &rusqlite::Transaction<'_>,
    meta: &EncodedMeta,
) -> Result<(), String> {
    tx.execute(
        UPDATE_SERVICE_META_SQL,
        rusqlite::params![
            meta.version,
            meta.access_policy_identity,
            meta.automation_policy_identity,
            meta.automation_next_registration,
            meta.automation_settings_json,
            meta.automation_sources_json,
            meta.automation_requests_json,
            meta.automation_heads_json,
            meta.snapshots_json,
        ],
    )
    .map_err(|_| "durable state write failed")?;
    Ok(())
}

fn execute_insert_run(
    stmt: &mut rusqlite::Statement<'_>,
    row: &EncodedRun,
) -> Result<(), String> {
    let params: [&dyn rusqlite::ToSql; 33] = [
        &row.run_id,
        &row.ordinal,
        &row.project_id,
        &row.pipeline_identity,
        &row.source_json,
        &row.requested_reference,
        &row.requested_pull_request,
        &row.requested_trigger,
        &row.plan_json,
        &row.events_json,
        &row.event_recorded_at_ms_json,
        &row.phase,
        &row.observation_json,
        &row.error_code,
        &row.superseded_by,
        &row.superseded_revision,
        &row.created_at_ms,
        &row.started_at_ms,
        &row.completed_at_ms,
        &row.parent_run_id,
        &row.auto_retry,
        &row.selected_nodes_json,
        &row.node_timing_json,
        &row.reports_json,
        &row.step_telemetry_json,
        &row.dirty_snapshot_json,
        &row.affected_json,
        &row.scope_json,
        &row.untrusted_json,
        &row.implementation_verification_json,
        &row.preview_build_json,
        &row.runbook_json,
        &row.fanout_run_id,
    ];
    stmt.execute(params.as_slice())
        .map_err(|_| "run relational insert failed")?;
    Ok(())
}

fn execute_update_run(
    stmt: &mut rusqlite::Statement<'_>,
    row: &EncodedRun,
) -> Result<(), String> {
    let params: [&dyn rusqlite::ToSql; 33] = [
        &row.ordinal,
        &row.project_id,
        &row.pipeline_identity,
        &row.source_json,
        &row.requested_reference,
        &row.requested_pull_request,
        &row.requested_trigger,
        &row.plan_json,
        &row.events_json,
        &row.event_recorded_at_ms_json,
        &row.phase,
        &row.observation_json,
        &row.error_code,
        &row.superseded_by,
        &row.superseded_revision,
        &row.created_at_ms,
        &row.started_at_ms,
        &row.completed_at_ms,
        &row.parent_run_id,
        &row.auto_retry,
        &row.selected_nodes_json,
        &row.node_timing_json,
        &row.reports_json,
        &row.step_telemetry_json,
        &row.dirty_snapshot_json,
        &row.affected_json,
        &row.scope_json,
        &row.untrusted_json,
        &row.implementation_verification_json,
        &row.preview_build_json,
        &row.runbook_json,
        &row.fanout_run_id,
        &row.run_id,
    ];
    stmt.execute(params.as_slice())
        .map_err(|_| "run relational update failed")?;
    Ok(())
}

fn sync_enrolled_deltas(
    tx: &rusqlite::Transaction<'_>,
    enrolled: &std::collections::BTreeSet<String>,
    synced: &std::collections::BTreeSet<String>,
) -> Result<(), String> {
    for removed in synced.difference(enrolled) {
        tx.execute(
            "DELETE FROM enrolled_projects WHERE project_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "enrolled project delete failed")?;
    }
    for added in enrolled.difference(synced) {
        tx.execute(
            "INSERT INTO enrolled_projects (project_id) VALUES (?1)",
            rusqlite::params![added],
        )
        .map_err(|_| "enrolled project insert failed")?;
    }
    Ok(())
}

fn sync_runs_deltas(
    tx: &rusqlite::Transaction<'_>,
    runs: &std::collections::BTreeMap<String, EncodedRun>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !runs.contains_key(*id)) {
        tx.execute("DELETE FROM runs WHERE run_id=?1", rusqlite::params![removed])
            .map_err(|_| "run relational delete failed")?;
        tx.execute(
            "DELETE FROM run_logs WHERE run_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "run_logs relational delete failed")?;
        tx.execute(
            "DELETE FROM artifacts WHERE run_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "artifacts relational delete failed")?;
    }
    let mut insert_stmt: Option<rusqlite::Statement<'_>> = None;
    let mut update_stmt: Option<rusqlite::Statement<'_>> = None;
    for (run_id, row) in runs {
        match synced.get(run_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                if update_stmt.is_none() {
                    update_stmt = Some(
                        tx.prepare(UPDATE_RUN_SQL)
                            .map_err(|_| "run relational update statement unavailable")?,
                    );
                }
                if let Some(stmt) = update_stmt.as_mut() {
                    execute_update_run(stmt, row)?;
                }
            }
            None => {
                if insert_stmt.is_none() {
                    insert_stmt = Some(
                        tx.prepare(INSERT_RUN_SQL)
                            .map_err(|_| "run relational insert statement unavailable")?,
                    );
                }
                if let Some(stmt) = insert_stmt.as_mut() {
                    execute_insert_run(stmt, row)?;
                }
            }
        }
    }
    Ok(())
}

fn sync_notifications_deltas(
    tx: &rusqlite::Transaction<'_>,
    notifications: &std::collections::BTreeMap<(String, String), EncodedNotification>,
    synced: &std::collections::BTreeMap<(String, String), [u8; 32]>,
) -> Result<(), String> {
    for (kind, id) in synced
        .keys()
        .filter(|key| !notifications.contains_key(*key))
    {
        tx.execute(
            "DELETE FROM notifications WHERE kind=?1 AND id=?2",
            rusqlite::params![kind, id],
        )
        .map_err(|_| "notification relational delete failed")?;
    }
    for (key, row) in notifications {
        match synced.get(key) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE notifications SET registration_id=?1, subject_kind=?2, subject_id=?3, \
                     runbook_id=?4, reserved_at_ms=?5, completed_at_ms=?6, status=?7, \
                     http_status=?8, error_code=?9 WHERE kind=?10 AND id=?11",
                    rusqlite::params![
                        row.registration_id,
                        row.subject_kind,
                        row.subject_id,
                        row.runbook_id,
                        row.reserved_at_ms,
                        row.completed_at_ms,
                        row.status,
                        row.http_status,
                        row.error_code,
                        row.kind,
                        row.id,
                    ],
                )
                .map_err(|_| "notification relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO notifications \
                     (kind, id, registration_id, subject_kind, subject_id, runbook_id, \
                      reserved_at_ms, completed_at_ms, status, http_status, error_code) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    rusqlite::params![
                        row.kind,
                        row.id,
                        row.registration_id,
                        row.subject_kind,
                        row.subject_id,
                        row.runbook_id,
                        row.reserved_at_ms,
                        row.completed_at_ms,
                        row.status,
                        row.http_status,
                        row.error_code,
                    ],
                )
                .map_err(|_| "notification relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_feeds_deltas(
    tx: &rusqlite::Transaction<'_>,
    feeds: &std::collections::BTreeMap<String, EncodedFeed>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !feeds.contains_key(*id)) {
        tx.execute(
            "DELETE FROM feeds WHERE feed_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "feed relational delete failed")?;
    }
    for (feed_id, row) in feeds {
        match synced.get(feed_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE feeds SET url=?1, label=?2, title=?3, fetched_at_ms=?4, \
                     last_success_ms=?5, error=?6, etag=?7, last_modified=?8, failures=?9, \
                     enabled=?10, entries_json=?11 WHERE feed_id=?12",
                    rusqlite::params![
                        row.url,
                        row.label,
                        row.title,
                        row.fetched_at_ms,
                        row.last_success_ms,
                        row.error,
                        row.etag,
                        row.last_modified,
                        row.failures,
                        row.enabled,
                        row.entries_json,
                        row.feed_id,
                    ],
                )
                .map_err(|_| "feed relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO feeds \
                     (feed_id, url, label, title, fetched_at_ms, last_success_ms, error, \
                      etag, last_modified, failures, enabled, entries_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                    rusqlite::params![
                        row.feed_id,
                        row.url,
                        row.label,
                        row.title,
                        row.fetched_at_ms,
                        row.last_success_ms,
                        row.error,
                        row.etag,
                        row.last_modified,
                        row.failures,
                        row.enabled,
                        row.entries_json,
                    ],
                )
                .map_err(|_| "feed relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_requests_deltas(
    tx: &rusqlite::Transaction<'_>,
    requests: &std::collections::BTreeMap<String, EncodedRequest>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !requests.contains_key(*id)) {
        tx.execute(
            "DELETE FROM requests WHERE request_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "request relational delete failed")?;
    }
    for (request_id, row) in requests {
        match synced.get(request_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE requests SET fingerprint=?1, resource=?2, kind=?3, status=?4, \
                     response_json=?5 WHERE request_id=?6",
                    rusqlite::params![
                        row.fingerprint,
                        row.resource,
                        row.kind,
                        row.status,
                        row.response_json,
                        row.request_id,
                    ],
                )
                .map_err(|_| "request relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO requests (request_id, fingerprint, resource, kind, status, response_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![
                        row.request_id,
                        row.fingerprint,
                        row.resource,
                        row.kind,
                        row.status,
                        row.response_json,
                    ],
                )
                .map_err(|_| "request relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_fanouts_deltas(
    tx: &rusqlite::Transaction<'_>,
    fanouts: &std::collections::BTreeMap<String, EncodedFanout>,
    synced: &std::collections::BTreeMap<String, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|id| !fanouts.contains_key(*id)) {
        tx.execute(
            "DELETE FROM fanouts WHERE fanout_id=?1",
            rusqlite::params![removed],
        )
        .map_err(|_| "fanout relational delete failed")?;
    }
    for (fanout_id, row) in fanouts {
        match synced.get(fanout_id) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE fanouts SET payload_json=?1 WHERE fanout_id=?2",
                    rusqlite::params![row.payload_json, row.fanout_id],
                )
                .map_err(|_| "fanout relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO fanouts (fanout_id, payload_json) VALUES (?1, ?2)",
                    rusqlite::params![row.fanout_id, row.payload_json],
                )
                .map_err(|_| "fanout relational insert failed")?;
            }
        }
    }
    Ok(())
}

fn sync_audit_deltas(
    tx: &rusqlite::Transaction<'_>,
    audits: &std::collections::BTreeMap<u64, EncodedAudit>,
    synced: &std::collections::BTreeMap<u64, [u8; 32]>,
) -> Result<(), String> {
    for removed in synced.keys().filter(|ord| !audits.contains_key(*ord)) {
        let ord_i64 = u64_to_i64(*removed, "audit ordinal")?;
        tx.execute(
            "DELETE FROM audit_events WHERE ordinal=?1",
            rusqlite::params![ord_i64],
        )
        .map_err(|_| "audit relational delete failed")?;
    }
    for (ordinal, row) in audits {
        match synced.get(ordinal) {
            Some(prev) if *prev == row.hash => {}
            Some(_) => {
                tx.execute(
                    "UPDATE audit_events SET recorded_at_ms=?1, actor_id=?2, actor_label=?3, \
                     role=?4, method=?5, target=?6, decision=?7, status=?8, run_id=?9, \
                     agent_json=?10 WHERE ordinal=?11",
                    rusqlite::params![
                        row.recorded_at_ms,
                        row.actor_id,
                        row.actor_label,
                        row.role,
                        row.method,
                        row.target,
                        row.decision,
                        row.status,
                        row.run_id,
                        row.agent_json,
                        row.ordinal_i64,
                    ],
                )
                .map_err(|_| "audit relational update failed")?;
            }
            None => {
                tx.execute(
                    "INSERT INTO audit_events \
                     (ordinal, recorded_at_ms, actor_id, actor_label, role, method, target, \
                      decision, status, run_id, agent_json) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                    rusqlite::params![
                        row.ordinal_i64,
                        row.recorded_at_ms,
                        row.actor_id,
                        row.actor_label,
                        row.role,
                        row.method,
                        row.target,
                        row.decision,
                        row.status,
                        row.run_id,
                        row.agent_json,
                    ],
                )
                .map_err(|_| "audit relational insert failed")?;
            }
        }
    }
    Ok(())
}

// r[impl kiln.storage.web_relational_tables]
pub(super) fn apply_state_deltas(
    tx: &rusqlite::Transaction<'_>,
    state: &crate::engine::model::DurableState,
    encoded: &EncodedState,
    synced: &SyncedState,
) -> Result<(), String> {
    if synced.meta_hash != Some(encoded.meta.hash) {
        update_service_meta(tx, &encoded.meta)?;
    }
    sync_enrolled_deltas(tx, &state.enrolled, &synced.enrolled)?;
    sync_runs_deltas(tx, &encoded.runs, &synced.runs)?;
    sync_unsynced_media_rows(tx, state, &synced.log_counts, &synced.artifact_counts)?;
    sync_notifications_deltas(tx, &encoded.notifications, &synced.notifications)?;
    sync_feeds_deltas(tx, &encoded.feeds, &synced.feeds)?;
    sync_requests_deltas(tx, &encoded.requests, &synced.requests)?;
    sync_fanouts_deltas(tx, &encoded.fanouts, &synced.fanouts)?;
    sync_audit_deltas(tx, &encoded.audit_events, &synced.audit_events)?;
    Ok(())
}

pub(super) fn media_counts(
    state: &crate::engine::model::DurableState,
) -> (
    std::collections::BTreeMap<String, usize>,
    std::collections::BTreeMap<String, usize>,
) {
    let logs = state
        .runs
        .iter()
        .map(|(id, run)| (id.clone(), run.logs.len()))
        .collect();
    let artifacts = state
        .runs
        .iter()
        .map(|(id, run)| (id.clone(), run.artifacts.len()))
        .collect();
    (logs, artifacts)
}

pub(super) fn insert_log_chunk_with_stmt(
    stmt: &mut rusqlite::Statement<'_>,
    run_id: &str,
    seq: usize,
    chunk: &crate::engine::model::LogChunk,
) -> Result<(), String> {
    let seq_i64 = i64::try_from(seq).map_err(|_| "log sequence overflow")?;
    let cursor_i64 = i64::try_from(chunk.cursor).map_err(|_| "log cursor overflow")?;
    let bytes_i64 = i64::try_from(chunk.bytes).map_err(|_| "log byte count overflow")?;
    let execution_json =
        serde_json::to_string(&chunk.execution).map_err(|_| "log execution encoding failed")?;
    let truncated_i64: i64 = i64::from(chunk.truncated);
    stmt.execute(rusqlite::params![
        run_id,
        seq_i64,
        chunk.id,
        chunk.attempt_id.as_str(),
        execution_json,
        chunk.source_revision,
        chunk.node_id,
        chunk.stream,
        cursor_i64,
        bytes_i64,
        chunk.blake3,
        truncated_i64,
    ])
    .map_err(|_| "log chunk relational write failed")?;
    Ok(())
}

pub(super) fn insert_artifact_row(
    tx: &rusqlite::Transaction<'_>,
    run_id: &str,
    seq: usize,
    artifact: &crate::engine::model::ArtifactView,
) -> Result<(), String> {
    let seq_i64 = i64::try_from(seq).map_err(|_| "artifact sequence overflow")?;
    let bytes_i64 = i64::try_from(artifact.bytes).map_err(|_| "artifact byte count overflow")?;
    tx.execute(
        INSERT_ARTIFACT_SQL,
        rusqlite::params![
            run_id,
            seq_i64,
            artifact.id,
            artifact.name,
            artifact.node_id,
            artifact.attempt_id.as_str(),
            bytes_i64,
            artifact.blake3,
            artifact.download_path,
        ],
    )
    .map_err(|_| "artifact relational write failed")?;
    Ok(())
}

fn sync_unsynced_media_rows(
    tx: &rusqlite::Transaction<'_>,
    state: &crate::engine::model::DurableState,
    synced_logs: &std::collections::BTreeMap<String, usize>,
    synced_artifacts: &std::collections::BTreeMap<String, usize>,
) -> Result<(), String> {
    let mut log_stmt: Option<rusqlite::Statement<'_>> = None;
    for (run_id, run) in &state.runs {
        let log_start = synced_logs.get(run_id).copied().unwrap_or(0);
        let logs_to_write: &[crate::engine::model::LogChunk] = if run.logs.len() < log_start {
            tx.execute(
                "DELETE FROM run_logs WHERE run_id=?1",
                rusqlite::params![run_id],
            )
            .map_err(|_| "log chunk relational reset failed")?;
            run.logs.as_slice()
        } else {
            run.logs.get(log_start..).unwrap_or(&[])
        };
        let log_base = if run.logs.len() < log_start {
            0
        } else {
            log_start
        };
        if !logs_to_write.is_empty() {
            if log_stmt.is_none() {
                log_stmt = Some(
                    tx.prepare(INSERT_LOG_CHUNK_SQL)
                        .map_err(|_| "log chunk relational statement unavailable")?,
                );
            }
            if let Some(stmt) = log_stmt.as_mut() {
                for (offset, chunk) in logs_to_write.iter().enumerate() {
                    let seq = log_base
                        .checked_add(offset)
                        .ok_or("log sequence overflow")?;
                    insert_log_chunk_with_stmt(stmt, run_id, seq, chunk)?;
                }
            }
        }
        let art_start = synced_artifacts.get(run_id).copied().unwrap_or(0);
        let arts_to_write: &[crate::engine::model::ArtifactView] =
            if run.artifacts.len() < art_start {
                tx.execute(
                    "DELETE FROM artifacts WHERE run_id=?1",
                    rusqlite::params![run_id],
                )
                .map_err(|_| "artifact relational reset failed")?;
                run.artifacts.as_slice()
            } else {
                run.artifacts.get(art_start..).unwrap_or(&[])
            };
        let art_base = if run.artifacts.len() < art_start {
            0
        } else {
            art_start
        };
        for (offset, artifact) in arts_to_write.iter().enumerate() {
            let seq = art_base
                .checked_add(offset)
                .ok_or("artifact sequence overflow")?;
            insert_artifact_row(tx, run_id, seq, artifact)?;
        }
    }
    Ok(())
}
