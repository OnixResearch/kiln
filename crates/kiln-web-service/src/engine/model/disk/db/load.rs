use super::encode::{
    decode_json, decode_opt_json, decode_request_kind, i64_to_u64, opt_i64_to_u64, opt_str_len,
};

pub(super) fn parse_log_chunk_row(
    row: &rusqlite::Row<'_>,
) -> Result<(String, crate::engine::model::LogChunk, usize), String> {
    let run_id: String = row.get(0).map_err(|_| "retained log run_id invalid")?;
    let id: String = row.get(1).map_err(|_| "retained log chunk_id invalid")?;
    let attempt_raw: String = row.get(2).map_err(|_| "retained log attempt invalid")?;
    let exec_json: String = row.get(3).map_err(|_| "retained log execution invalid")?;
    let source_revision: String = row.get(4).map_err(|_| "retained log revision invalid")?;
    let node_id: String = row.get(5).map_err(|_| "retained log node invalid")?;
    let stream: String = row.get(6).map_err(|_| "retained log stream invalid")?;
    let cursor_i64: i64 = row.get(7).map_err(|_| "retained log cursor invalid")?;
    let bytes_i64: i64 = row.get(8).map_err(|_| "retained log bytes invalid")?;
    let blake3: String = row.get(9).map_err(|_| "retained log blake3 invalid")?;
    let truncated_i64: i64 = row.get(10).map_err(|_| "retained log truncated invalid")?;

    let row_bytes = run_id
        .len()
        .saturating_add(id.len())
        .saturating_add(attempt_raw.len())
        .saturating_add(exec_json.len())
        .saturating_add(source_revision.len())
        .saturating_add(node_id.len())
        .saturating_add(stream.len())
        .saturating_add(blake3.len());

    let attempt_id = kiln_types::AttemptId::new(attempt_raw)
        .map_err(|_| "retained log attempt identity invalid")?;
    let execution: kiln_types::ExternalRef =
        serde_json::from_str(&exec_json).map_err(|_| "retained log execution malformed")?;
    let cursor = u64::try_from(cursor_i64).map_err(|_| "retained log cursor negative")?;
    let bytes = usize::try_from(bytes_i64).map_err(|_| "retained log size invalid")?;
    let blake3 = crate::reports::Blake3Hex::parse(blake3)
        .map_err(|_| "retained log blake3 digest invalid")?;
    let chunk = crate::engine::model::LogChunk {
        id,
        attempt_id,
        execution,
        source_revision,
        node_id,
        stream,
        cursor,
        bytes,
        blake3,
        truncated: truncated_i64 != 0,
    };
    Ok((run_id, chunk, row_bytes))
}

pub(super) fn parse_artifact_row(
    row: &rusqlite::Row<'_>,
) -> Result<(String, crate::engine::model::ArtifactView, usize), String> {
    let run_id: String = row.get(0).map_err(|_| "retained artifact run_id invalid")?;
    let id: String = row.get(1).map_err(|_| "retained artifact id invalid")?;
    let name: String = row.get(2).map_err(|_| "retained artifact name invalid")?;
    let node_id: String = row.get(3).map_err(|_| "retained artifact node invalid")?;
    let attempt_raw: String = row
        .get(4)
        .map_err(|_| "retained artifact attempt invalid")?;
    let bytes_i64: i64 = row.get(5).map_err(|_| "retained artifact bytes invalid")?;
    let blake3: String = row.get(6).map_err(|_| "retained artifact blake3 invalid")?;
    let download_path: String = row.get(7).map_err(|_| "retained artifact path invalid")?;

    let row_bytes = run_id
        .len()
        .saturating_add(id.len())
        .saturating_add(name.len())
        .saturating_add(node_id.len())
        .saturating_add(attempt_raw.len())
        .saturating_add(blake3.len())
        .saturating_add(download_path.len());

    let attempt_id = kiln_types::AttemptId::new(attempt_raw)
        .map_err(|_| "retained artifact attempt identity invalid")?;
    let bytes = usize::try_from(bytes_i64).map_err(|_| "retained artifact size invalid")?;
    let blake3 = crate::reports::Blake3Hex::parse(blake3)
        .map_err(|_| "retained artifact blake3 digest invalid")?;
    let view = crate::engine::model::ArtifactView {
        id,
        name,
        node_id,
        attempt_id,
        bytes,
        blake3,
        download_path,
    };
    Ok((run_id, view, row_bytes))
}

fn load_service_meta(
    connection: &rusqlite::Connection,
    profile_id: &str,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let row = connection
        .query_row(
            "SELECT profile, version, access_policy_identity, automation_policy_identity, \
             automation_next_registration, automation_settings_json, automation_sources_json, \
             automation_requests_json, automation_heads_json, snapshots_json \
             FROM service_meta WHERE id=1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, String>(7)?,
                    r.get::<_, String>(8)?,
                    r.get::<_, String>(9)?,
                ))
            },
        )
        .map_err(|_| "durable state unavailable")?;
    let (
        binding,
        version_i64,
        access_policy_identity,
        automation_policy_identity,
        next_reg_i64,
        settings_json,
        sources_json,
        requests_json,
        heads_json,
        snapshots_json,
    ) = row;
    if binding != profile_id {
        return Err("durable profile binding or size conflict".into());
    }
    let bytes = opt_str_len(access_policy_identity.as_ref())
        .saturating_add(opt_str_len(automation_policy_identity.as_ref()))
        .saturating_add(settings_json.len())
        .saturating_add(sources_json.len())
        .saturating_add(requests_json.len())
        .saturating_add(heads_json.len())
        .saturating_add(snapshots_json.len());

    state.version = i64_to_u64(version_i64, "state version")?;
    state.access_policy_identity = access_policy_identity;
    state.automation.policy_identity = automation_policy_identity;
    state.automation.next_registration =
        usize::try_from(next_reg_i64).map_err(|_| "automation next_registration invalid")?;
    state.automation.settings = decode_json(&settings_json, "automation settings")?;
    state.automation.sources = decode_json(&sources_json, "automation sources")?;
    state.automation.requests = decode_json(&requests_json, "automation requests")?;
    state.automation.heads = decode_json(&heads_json, "automation heads")?;
    state.snapshots = decode_json(&snapshots_json, "snapshots")?;
    Ok(bytes)
}

fn load_rows(
    connection: &rusqlite::Connection,
    sql: &str,
    query_err: &str,
    cursor_err: &str,
    row_err: &str,
    mut on_row: impl FnMut(&rusqlite::Row<'_>) -> Result<usize, String>,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection.prepare(sql).map_err(|_| query_err)?;
    let mut rows = stmt.query([]).map_err(|_| cursor_err)?;
    while let Some(row) = rows.next().map_err(|_| row_err)? {
        bytes = bytes.saturating_add(on_row(row)?);
    }
    Ok(bytes)
}

fn load_enrolled_projects(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    load_rows(
        connection,
        "SELECT project_id FROM enrolled_projects ORDER BY project_id ASC",
        "enrolled projects query failed",
        "enrolled projects cursor failed",
        "enrolled project row failed",
        |row| {
            let project_id: String = row.get(0).map_err(|_| "enrolled project_id invalid")?;
            let len = project_id.len();
            state.enrolled.insert(project_id);
            Ok(len)
        },
    )
}

fn parse_run_row(
    row: &rusqlite::Row<'_>,
) -> Result<(crate::engine::model::RunRecord, usize), String> {
    let id: String = row.get(0).map_err(|_| "stored run_id invalid")?;
    let ordinal_i64: i64 = row.get(1).map_err(|_| "stored run ordinal invalid")?;
    let project_id: String = row.get(2).map_err(|_| "stored run project_id invalid")?;
    let pipeline_raw: String = row.get(3).map_err(|_| "stored run pipeline invalid")?;
    let source_json: String = row.get(4).map_err(|_| "stored run source invalid")?;
    let requested_reference: Option<String> = row.get(5).map_err(|_| "stored run ref invalid")?;
    let requested_pr_i64: Option<i64> = row.get(6).map_err(|_| "stored run pr invalid")?;
    let requested_trigger: Option<String> = row.get(7).map_err(|_| "stored run trigger invalid")?;
    let plan_json: String = row.get(8).map_err(|_| "stored run plan invalid")?;
    let events_json: String = row.get(9).map_err(|_| "stored run events invalid")?;
    let event_times_json: String = row.get(10).map_err(|_| "stored run event_times invalid")?;
    let phase: String = row.get(11).map_err(|_| "stored run phase invalid")?;
    let observation_json: Option<String> = row.get(12).map_err(|_| "stored run obs invalid")?;
    let error_code: Option<String> = row.get(13).map_err(|_| "stored run error invalid")?;
    let superseded_by: Option<String> = row.get(14).map_err(|_| "stored run supersede invalid")?;
    let superseded_revision: Option<String> = row
        .get(15)
        .map_err(|_| "stored run supersede rev invalid")?;
    let created_i64: Option<i64> = row.get(16).map_err(|_| "stored run created invalid")?;
    let started_i64: Option<i64> = row.get(17).map_err(|_| "stored run started invalid")?;
    let completed_i64: Option<i64> = row.get(18).map_err(|_| "stored run completed invalid")?;
    let parent_run_id: Option<String> = row.get(19).map_err(|_| "stored run parent invalid")?;
    let auto_retry_i64: Option<i64> = row.get(20).map_err(|_| "stored run auto_retry invalid")?;
    let selected_nodes_json: String = row.get(21).map_err(|_| "stored run selected invalid")?;
    let node_timing_json: String = row.get(22).map_err(|_| "stored run node_timing invalid")?;
    let reports_json: String = row.get(23).map_err(|_| "stored run reports invalid")?;
    let step_telemetry_json: String = row.get(24).map_err(|_| "stored run telemetry invalid")?;
    let dirty_snapshot_json: Option<String> = row
        .get(25)
        .map_err(|_| "stored run dirty_snapshot invalid")?;
    let affected_json: Option<String> = row.get(26).map_err(|_| "stored run affected invalid")?;
    let scope_json: Option<String> = row.get(27).map_err(|_| "stored run scope invalid")?;
    let untrusted_json: Option<String> = row.get(28).map_err(|_| "stored run untrusted invalid")?;
    let impl_ver_json: Option<String> = row.get(29).map_err(|_| "stored run impl_ver invalid")?;
    let preview_build_json: Option<String> = row
        .get(30)
        .map_err(|_| "stored run preview_build invalid")?;
    let runbook_json: Option<String> = row.get(31).map_err(|_| "stored run runbook invalid")?;
    let fanout_run_id: Option<String> = row.get(32).map_err(|_| "stored run fanout invalid")?;

    let row_bytes = id
        .len()
        .saturating_add(project_id.len())
        .saturating_add(pipeline_raw.len())
        .saturating_add(source_json.len())
        .saturating_add(opt_str_len(requested_reference.as_ref()))
        .saturating_add(opt_str_len(requested_trigger.as_ref()))
        .saturating_add(plan_json.len())
        .saturating_add(events_json.len())
        .saturating_add(event_times_json.len())
        .saturating_add(phase.len())
        .saturating_add(opt_str_len(observation_json.as_ref()))
        .saturating_add(opt_str_len(error_code.as_ref()))
        .saturating_add(opt_str_len(superseded_by.as_ref()))
        .saturating_add(opt_str_len(superseded_revision.as_ref()))
        .saturating_add(opt_str_len(parent_run_id.as_ref()))
        .saturating_add(selected_nodes_json.len())
        .saturating_add(node_timing_json.len())
        .saturating_add(reports_json.len())
        .saturating_add(step_telemetry_json.len())
        .saturating_add(opt_str_len(dirty_snapshot_json.as_ref()))
        .saturating_add(opt_str_len(affected_json.as_ref()))
        .saturating_add(opt_str_len(scope_json.as_ref()))
        .saturating_add(opt_str_len(untrusted_json.as_ref()))
        .saturating_add(opt_str_len(impl_ver_json.as_ref()))
        .saturating_add(opt_str_len(preview_build_json.as_ref()))
        .saturating_add(opt_str_len(runbook_json.as_ref()))
        .saturating_add(opt_str_len(fanout_run_id.as_ref()));

    let pipeline_identity = kiln_types::ContentId::from_blake3_hex(pipeline_raw)
        .map_err(|_| "stored run pipeline identity rejected")?;
    let auto_retry = auto_retry_i64
        .map(|val| u32::try_from(val).map_err(|_| "stored run auto_retry invalid"))
        .transpose()?;

    let record = crate::engine::model::RunRecord {
        id,
        ordinal: i64_to_u64(ordinal_i64, "run ordinal")?,
        project_id,
        pipeline_identity,
        source: decode_json(&source_json, "run source")?,
        requested_reference,
        requested_pull_request: opt_i64_to_u64(requested_pr_i64, "run pull_request")?,
        requested_trigger,
        plan: decode_json(&plan_json, "run plan")?,
        events: decode_json(&events_json, "run events")?,
        event_recorded_at_ms: decode_json(&event_times_json, "run event_recorded_at_ms")?,
        phase,
        observation: decode_opt_json(observation_json, "run observation")?,
        error_code,
        superseded_by,
        superseded_revision,
        artifacts: Vec::new(),
        logs: Vec::new(),
        created_at_ms: opt_i64_to_u64(created_i64, "run created_at_ms")?,
        started_at_ms: opt_i64_to_u64(started_i64, "run started_at_ms")?,
        completed_at_ms: opt_i64_to_u64(completed_i64, "run completed_at_ms")?,
        parent_run_id,
        auto_retry,
        selected_nodes: decode_json(&selected_nodes_json, "run selected_nodes")?,
        node_timing: decode_json(&node_timing_json, "run node_timing")?,
        reports: decode_json(&reports_json, "run reports")?,
        step_telemetry: decode_json(&step_telemetry_json, "run step_telemetry")?,
        dirty_snapshot: decode_opt_json(dirty_snapshot_json, "run dirty_snapshot")?,
        affected: decode_opt_json(affected_json, "run affected")?,
        scope: decode_opt_json(scope_json, "run scope")?,
        untrusted: decode_opt_json(untrusted_json, "run untrusted")?,
        implementation_verification: decode_opt_json(
            impl_ver_json,
            "run implementation_verification",
        )?,
        preview_build: decode_opt_json(preview_build_json, "run preview_build")?,
        runbook: decode_opt_json(runbook_json, "run runbook")?,
        fanout_run_id,
        state: crate::engine::model::def::alpha::empty_state(),
    };
    Ok((record, row_bytes))
}

fn load_runs_and_media(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, ordinal, project_id, pipeline_identity, source_json, \
                 requested_reference, requested_pull_request, requested_trigger, plan_json, \
                 events_json, event_recorded_at_ms_json, phase, observation_json, error_code, \
                 superseded_by, superseded_revision, created_at_ms, started_at_ms, \
                 completed_at_ms, parent_run_id, auto_retry, selected_nodes_json, \
                 node_timing_json, reports_json, step_telemetry_json, dirty_snapshot_json, \
                 affected_json, scope_json, untrusted_json, implementation_verification_json, \
                 preview_build_json, runbook_json, fanout_run_id \
                 FROM runs ORDER BY run_id ASC",
            )
            .map_err(|_| "runs query failed")?;
        let mut rows = stmt.query([]).map_err(|_| "runs cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "run row failed")? {
            let (record, row_bytes) = parse_run_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            state.runs.insert(record.id.clone(), record);
        }
    }
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, chunk_id, attempt_id, execution_json, source_revision, \
                 node_id, stream, cursor, bytes, blake3, truncated \
                 FROM run_logs ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained log query failed")?;
        let mut rows = stmt.query([]).map_err(|_| "retained log cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained log row failed")? {
            let (run_id, chunk, row_bytes) = parse_log_chunk_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained log run missing")?;
            run.logs.push(chunk);
        }
    }
    {
        let mut stmt = connection
            .prepare(
                "SELECT run_id, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path \
                 FROM artifacts ORDER BY run_id ASC, seq ASC",
            )
            .map_err(|_| "retained artifact query failed")?;
        let mut rows = stmt
            .query([])
            .map_err(|_| "retained artifact cursor failed")?;
        while let Some(row) = rows.next().map_err(|_| "retained artifact row failed")? {
            let (run_id, view, row_bytes) = parse_artifact_row(row)?;
            bytes = bytes.saturating_add(row_bytes);
            let run = state
                .runs
                .get_mut(&run_id)
                .ok_or("retained artifact run missing")?;
            run.artifacts.push(view);
        }
    }
    Ok(bytes)
}

fn load_notifications(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT kind, id, registration_id, subject_kind, subject_id, runbook_id, \
             reserved_at_ms, completed_at_ms, status, http_status, error_code \
             FROM notifications ORDER BY kind ASC, id ASC",
        )
        .map_err(|_| "notifications query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "notifications cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "notification row failed")? {
        let kind: String = row.get(0).map_err(|_| "notification kind invalid")?;
        let id: String = row.get(1).map_err(|_| "notification id invalid")?;
        let registration_id: String = row
            .get(2)
            .map_err(|_| "notification registration invalid")?;
        let subject_kind: String = row
            .get(3)
            .map_err(|_| "notification subject_kind invalid")?;
        let subject_id: String = row.get(4).map_err(|_| "notification subject_id invalid")?;
        let runbook_id: Option<String> =
            row.get(5).map_err(|_| "notification runbook_id invalid")?;
        let reserved_i64: i64 = row.get(6).map_err(|_| "notification reserved invalid")?;
        let completed_i64: Option<i64> =
            row.get(7).map_err(|_| "notification completed invalid")?;
        let status: String = row.get(8).map_err(|_| "notification status invalid")?;
        let http_i64: Option<i64> = row.get(9).map_err(|_| "notification http_status invalid")?;
        let error_code: Option<String> =
            row.get(10).map_err(|_| "notification error_code invalid")?;

        bytes = bytes
            .saturating_add(kind.len())
            .saturating_add(id.len())
            .saturating_add(registration_id.len())
            .saturating_add(subject_kind.len())
            .saturating_add(subject_id.len())
            .saturating_add(opt_str_len(runbook_id.as_ref()))
            .saturating_add(status.len())
            .saturating_add(opt_str_len(error_code.as_ref()));

        let reserved_at_ms = i64_to_u64(reserved_i64, "notification reserved_at_ms")?;
        let completed_at_ms = opt_i64_to_u64(completed_i64, "notification completed_at_ms")?;
        let http_status = http_i64
            .map(|v| u16::try_from(v).map_err(|_| "notification http_status invalid"))
            .transpose()?;

        match kind.as_str() {
            "runbook_summary" => {
                let runbook = runbook_id.ok_or("runbook notification runbook_id missing")?;
                let record = crate::engine::model::SummaryDeliveryRecord {
                    id: id.clone(),
                    registration_id,
                    subject_kind,
                    subject_id,
                    runbook_id: runbook,
                    reserved_at_ms,
                    completed_at_ms,
                    status,
                    http_status,
                    error_code,
                };
                state.runbook_notifications.insert(id, record);
            }
            "automation" => {
                let record = crate::automation::DeliveryRecord {
                    id: id.clone(),
                    registration_id,
                    run_id: subject_id,
                    reserved_at_ms,
                    completed_at_ms,
                    status,
                    http_status,
                    error_code,
                };
                state.automation.deliveries.insert(id, record);
            }
            _ => return Err("stored notification kind rejected".into()),
        }
    }
    Ok(bytes)
}

fn load_feeds(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT feed_id, url, label, title, fetched_at_ms, last_success_ms, error, \
             etag, last_modified, failures, enabled, entries_json \
             FROM feeds ORDER BY feed_id ASC",
        )
        .map_err(|_| "feeds query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "feeds cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "feed row failed")? {
        let feed_id: String = row.get(0).map_err(|_| "feed id invalid")?;
        let url: String = row.get(1).map_err(|_| "feed url invalid")?;
        let label: String = row.get(2).map_err(|_| "feed label invalid")?;
        let title: Option<String> = row.get(3).map_err(|_| "feed title invalid")?;
        let fetched_i64: Option<i64> = row.get(4).map_err(|_| "feed fetched_at_ms invalid")?;
        let last_ok_i64: Option<i64> = row.get(5).map_err(|_| "feed last_success_ms invalid")?;
        let error: Option<String> = row.get(6).map_err(|_| "feed error invalid")?;
        let etag: Option<String> = row.get(7).map_err(|_| "feed etag invalid")?;
        let last_modified: Option<String> = row.get(8).map_err(|_| "feed last_modified invalid")?;
        let failures_i64: i64 = row.get(9).map_err(|_| "feed failures invalid")?;
        let enabled_i64: i64 = row.get(10).map_err(|_| "feed enabled invalid")?;
        let entries_json: String = row.get(11).map_err(|_| "feed entries invalid")?;

        bytes = bytes
            .saturating_add(feed_id.len())
            .saturating_add(url.len())
            .saturating_add(label.len())
            .saturating_add(opt_str_len(title.as_ref()))
            .saturating_add(opt_str_len(error.as_ref()))
            .saturating_add(opt_str_len(etag.as_ref()))
            .saturating_add(opt_str_len(last_modified.as_ref()))
            .saturating_add(entries_json.len());

        let failures = u32::try_from(failures_i64).map_err(|_| "feed failures invalid")?;
        let sub = crate::feeds::FeedSubscription {
            id: feed_id.clone(),
            url,
            label,
            title,
            fetched_at_ms: opt_i64_to_u64(fetched_i64, "feed fetched_at_ms")?,
            last_success_ms: opt_i64_to_u64(last_ok_i64, "feed last_success_ms")?,
            error,
            etag,
            last_modified,
            failures,
            enabled: enabled_i64 != 0,
            entries: decode_json(&entries_json, "feed entries")?,
        };
        state.feeds.subscriptions.insert(feed_id, sub);
    }
    Ok(bytes)
}

fn load_requests(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT request_id, fingerprint, resource, kind, status, response_json \
             FROM requests ORDER BY request_id ASC",
        )
        .map_err(|_| "requests query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "requests cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "request row failed")? {
        let request_id: String = row.get(0).map_err(|_| "request id invalid")?;
        let fingerprint_raw: String = row.get(1).map_err(|_| "request fingerprint invalid")?;
        let resource: String = row.get(2).map_err(|_| "request resource invalid")?;
        let kind_raw: String = row.get(3).map_err(|_| "request kind invalid")?;
        let status_i64: i64 = row.get(4).map_err(|_| "request status invalid")?;
        let response_json: Option<String> = row.get(5).map_err(|_| "request response invalid")?;

        bytes = bytes
            .saturating_add(request_id.len())
            .saturating_add(fingerprint_raw.len())
            .saturating_add(resource.len())
            .saturating_add(kind_raw.len())
            .saturating_add(opt_str_len(response_json.as_ref()));

        let fingerprint = kiln_types::ContentId::from_blake3_hex(fingerprint_raw)
            .map_err(|_| "stored request fingerprint rejected")?;
        let kind = decode_request_kind(&kind_raw)?;
        let status = u16::try_from(status_i64).map_err(|_| "stored request status invalid")?;
        let response = decode_opt_json(response_json, "request response")?;
        state.requests.insert(
            request_id,
            crate::engine::model::RequestRecord {
                fingerprint,
                resource,
                kind,
                response,
                status,
            },
        );
    }
    Ok(bytes)
}

fn load_fanouts(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    load_rows(
        connection,
        "SELECT fanout_id, payload_json FROM fanouts ORDER BY fanout_id ASC",
        "fanouts query failed",
        "fanouts cursor failed",
        "fanout row failed",
        |row| {
            let fanout_id: String = row.get(0).map_err(|_| "fanout id invalid")?;
            let payload_json: String = row.get(1).map_err(|_| "fanout payload invalid")?;
            let len = fanout_id.len().saturating_add(payload_json.len());
            let fanout: kiln_impl_core::FanOutRun = decode_json(&payload_json, "fanout")?;
            state.fanouts.insert(fanout_id, fanout);
            Ok(len)
        },
    )
}

fn load_audit_events(
    connection: &rusqlite::Connection,
    state: &mut crate::engine::model::DurableState,
) -> Result<usize, String> {
    let mut bytes = 0usize;
    let mut stmt = connection
        .prepare(
            "SELECT ordinal, recorded_at_ms, actor_id, actor_label, role, method, target, \
             decision, status, run_id, agent_json \
             FROM audit_events ORDER BY ordinal ASC",
        )
        .map_err(|_| "audit events query failed")?;
    let mut rows = stmt.query([]).map_err(|_| "audit events cursor failed")?;
    while let Some(row) = rows.next().map_err(|_| "audit event row failed")? {
        let ordinal_i64: i64 = row.get(0).map_err(|_| "audit ordinal invalid")?;
        let recorded_i64: i64 = row.get(1).map_err(|_| "audit recorded_at_ms invalid")?;
        let actor_id: String = row.get(2).map_err(|_| "audit actor_id invalid")?;
        let actor_label: String = row.get(3).map_err(|_| "audit actor_label invalid")?;
        let role: String = row.get(4).map_err(|_| "audit role invalid")?;
        let method: String = row.get(5).map_err(|_| "audit method invalid")?;
        let target: String = row.get(6).map_err(|_| "audit target invalid")?;
        let decision: String = row.get(7).map_err(|_| "audit decision invalid")?;
        let status_i64: i64 = row.get(8).map_err(|_| "audit status invalid")?;
        let run_id: Option<String> = row.get(9).map_err(|_| "audit run_id invalid")?;
        let agent_json: Option<String> = row.get(10).map_err(|_| "audit agent invalid")?;

        bytes = bytes
            .saturating_add(actor_id.len())
            .saturating_add(actor_label.len())
            .saturating_add(role.len())
            .saturating_add(method.len())
            .saturating_add(target.len())
            .saturating_add(decision.len())
            .saturating_add(opt_str_len(run_id.as_ref()))
            .saturating_add(opt_str_len(agent_json.as_ref()));

        state.audit.push(crate::engine::model::AuditRecord {
            ordinal: i64_to_u64(ordinal_i64, "audit ordinal")?,
            recorded_at_ms: i64_to_u64(recorded_i64, "audit recorded_at_ms")?,
            actor_id,
            actor_label,
            role,
            method,
            target,
            decision,
            status: u16::try_from(status_i64).map_err(|_| "audit status invalid")?,
            run_id,
            agent: decode_opt_json(agent_json, "audit agent")?,
        });
    }
    Ok(bytes)
}

// r[impl kiln.storage.web_relational_tables]
pub(in crate::engine::model::disk) fn load_relational_state(
    connection: &rusqlite::Connection,
    profile_id: &str,
    max_state_bytes: usize,
) -> Result<crate::engine::model::DurableState, String> {
    let mut state = crate::engine::model::empty_durable_state();
    let mut total_bytes = load_service_meta(connection, profile_id, &mut state)?;
    total_bytes = total_bytes.saturating_add(load_enrolled_projects(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_runs_and_media(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_notifications(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_feeds(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_requests(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_fanouts(connection, &mut state)?);
    total_bytes = total_bytes.saturating_add(load_audit_events(connection, &mut state)?);
    if total_bytes > max_state_bytes {
        return Err("durable profile binding or size conflict".into());
    }
    Ok(state)
}

// r[impl kiln.storage.web_relational_tables]
// r[impl kiln.storage.web_lazy_blob_verify]
pub(super) fn load_and_verify_state(
    connection: &rusqlite::Connection,
    profile: &crate::profile::ServiceProfile,
    profile_id: &str,
) -> Result<crate::engine::model::DurableState, String> {
    let mut state = load_relational_state(connection, profile_id, profile.bounds.max_state_bytes)?;
    super::super::audit::bounds::validate(&state, &profile.bounds)?;
    if state
        .enrolled
        .iter()
        .any(|id| !profile.projects.iter().any(|project| &project.id == id))
    {
        return Err("stored enrollment is not allowlisted".into());
    }
    super::super::audit::runs::validate_restored(profile, &mut state)?;
    super::super::audit::reconcile::sync_retained(profile, &state, "artifacts")?;
    super::super::audit::reconcile::sync_retained(profile, &state, "logs")?;
    let artifacts_dir = profile.state_directory.join("artifacts");
    let logs_dir = profile.state_directory.join("logs");
    super::super::fs::private_directory(&artifacts_dir)?;
    super::super::fs::private_directory(&logs_dir)?;
    for run in state.runs.values() {
        for artifact in &run.artifacts {
            super::super::fs::verify_retained_metadata(
                &artifacts_dir,
                &artifact.id,
                artifact.bytes,
                &artifact.blake3,
            )?;
        }
        for chunk in &run.logs {
            super::super::fs::verify_retained_metadata(
                &logs_dir,
                &chunk.id,
                chunk.bytes,
                &chunk.blake3,
            )?;
        }
    }
    Ok(state)
}
