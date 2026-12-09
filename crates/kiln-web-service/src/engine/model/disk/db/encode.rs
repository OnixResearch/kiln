use super::SyncedState;
use super::sync::media_counts;

struct RowHasher(blake3::Hasher);

impl RowHasher {
    fn new() -> Self {
        Self(blake3::Hasher::new())
    }

    fn str(&mut self, value: &str) {
        let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
        self.0.update(&len.to_le_bytes());
        self.0.update(value.as_bytes());
    }

    fn opt_str(&mut self, value: Option<&str>) {
        match value {
            Some(inner) => {
                self.0.update(&[1]);
                self.str(inner);
            }
            None => {
                self.0.update(&[0]);
            }
        }
    }

    fn i64(&mut self, value: i64) {
        self.0.update(&value.to_le_bytes());
    }

    fn opt_i64(&mut self, value: Option<i64>) {
        match value {
            Some(inner) => {
                self.0.update(&[1]);
                self.i64(inner);
            }
            None => {
                self.0.update(&[0]);
            }
        }
    }

    fn finish(self) -> [u8; 32] {
        *self.0.finalize().as_bytes()
    }
}

pub(super) fn u64_to_i64(value: u64, label: &str) -> Result<i64, String> {
    i64::try_from(value).map_err(|_| format!("{label} overflow"))
}

pub(super) fn opt_u64_to_i64(value: Option<u64>, label: &str) -> Result<Option<i64>, String> {
    value.map(|inner| u64_to_i64(inner, label)).transpose()
}

pub(super) fn i64_to_u64(value: i64, label: &str) -> Result<u64, String> {
    u64::try_from(value).map_err(|_| format!("{label} negative"))
}

pub(super) fn opt_i64_to_u64(value: Option<i64>, label: &str) -> Result<Option<u64>, String> {
    value.map(|inner| i64_to_u64(inner, label)).transpose()
}

fn encode_json<T: serde::Serialize>(value: &T, label: &str) -> Result<String, String> {
    serde_json::to_string(value).map_err(|_| format!("{label} encoding failed"))
}

fn encode_opt_json<T: serde::Serialize>(
    value: Option<&T>,
    label: &str,
) -> Result<Option<String>, String> {
    value.map(|inner| encode_json(inner, label)).transpose()
}

pub(super) fn decode_json<T: serde::de::DeserializeOwned>(
    raw: &str,
    label: &str,
) -> Result<T, String> {
    serde_json::from_str(raw).map_err(|_| format!("{label} is malformed"))
}

pub(super) fn decode_opt_json<T: serde::de::DeserializeOwned>(
    raw: Option<String>,
    label: &str,
) -> Result<Option<T>, String> {
    raw.as_deref()
        .map(|text| decode_json(text, label))
        .transpose()
}

fn encode_request_kind(kind: crate::engine::model::RequestKind) -> &'static str {
    match kind {
        crate::engine::model::RequestKind::Enroll => "enroll",
        crate::engine::model::RequestKind::Start => "start",
        crate::engine::model::RequestKind::Control => "control",
        crate::engine::model::RequestKind::RunbookDispatch => "runbook_dispatch",
        crate::engine::model::RequestKind::FanoutDispatch => "fanout_dispatch",
        crate::engine::model::RequestKind::FanoutControl => "fanout_control",
    }
}

pub(super) fn decode_request_kind(raw: &str) -> Result<crate::engine::model::RequestKind, String> {
    match raw {
        "enroll" => Ok(crate::engine::model::RequestKind::Enroll),
        "start" => Ok(crate::engine::model::RequestKind::Start),
        "control" => Ok(crate::engine::model::RequestKind::Control),
        "runbook_dispatch" => Ok(crate::engine::model::RequestKind::RunbookDispatch),
        "fanout_dispatch" => Ok(crate::engine::model::RequestKind::FanoutDispatch),
        "fanout_control" => Ok(crate::engine::model::RequestKind::FanoutControl),
        _ => Err("stored request kind rejected".into()),
    }
}

pub(super) fn opt_str_len(value: Option<&String>) -> usize {
    value.map_or(0, String::len)
}

pub(super) struct EncodedMeta {
    pub(super) version: i64,
    pub(super) access_policy_identity: Option<String>,
    pub(super) automation_policy_identity: Option<String>,
    pub(super) automation_next_registration: i64,
    pub(super) automation_settings_json: String,
    pub(super) automation_sources_json: String,
    pub(super) automation_requests_json: String,
    pub(super) automation_heads_json: String,
    pub(super) snapshots_json: String,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedRun {
    pub(super) run_id: String,
    pub(super) ordinal: i64,
    pub(super) project_id: String,
    pub(super) pipeline_identity: String,
    pub(super) source_json: String,
    pub(super) requested_reference: Option<String>,
    pub(super) requested_pull_request: Option<i64>,
    pub(super) requested_trigger: Option<String>,
    pub(super) plan_json: String,
    pub(super) events_json: String,
    pub(super) event_recorded_at_ms_json: String,
    pub(super) phase: String,
    pub(super) observation_json: Option<String>,
    pub(super) error_code: Option<String>,
    pub(super) superseded_by: Option<String>,
    pub(super) superseded_revision: Option<String>,
    pub(super) created_at_ms: Option<i64>,
    pub(super) started_at_ms: Option<i64>,
    pub(super) completed_at_ms: Option<i64>,
    pub(super) parent_run_id: Option<String>,
    pub(super) auto_retry: Option<i64>,
    pub(super) selected_nodes_json: String,
    pub(super) node_timing_json: String,
    pub(super) reports_json: String,
    pub(super) step_telemetry_json: String,
    pub(super) dirty_snapshot_json: Option<String>,
    pub(super) affected_json: Option<String>,
    pub(super) scope_json: Option<String>,
    pub(super) untrusted_json: Option<String>,
    pub(super) implementation_verification_json: Option<String>,
    pub(super) preview_build_json: Option<String>,
    pub(super) runbook_json: Option<String>,
    pub(super) fanout_run_id: Option<String>,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedNotification {
    pub(super) kind: &'static str,
    pub(super) id: String,
    pub(super) registration_id: String,
    pub(super) subject_kind: String,
    pub(super) subject_id: String,
    pub(super) runbook_id: Option<String>,
    pub(super) reserved_at_ms: i64,
    pub(super) completed_at_ms: Option<i64>,
    pub(super) status: String,
    pub(super) http_status: Option<i64>,
    pub(super) error_code: Option<String>,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedFeed {
    pub(super) feed_id: String,
    pub(super) url: String,
    pub(super) label: String,
    pub(super) title: Option<String>,
    pub(super) fetched_at_ms: Option<i64>,
    pub(super) last_success_ms: Option<i64>,
    pub(super) error: Option<String>,
    pub(super) etag: Option<String>,
    pub(super) last_modified: Option<String>,
    pub(super) failures: i64,
    pub(super) enabled: i64,
    pub(super) entries_json: String,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedRequest {
    pub(super) request_id: String,
    pub(super) fingerprint: String,
    pub(super) resource: String,
    pub(super) kind: &'static str,
    pub(super) status: i64,
    pub(super) response_json: Option<String>,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedFanout {
    pub(super) fanout_id: String,
    pub(super) payload_json: String,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedAudit {
    pub(super) ordinal: u64,
    pub(super) ordinal_i64: i64,
    pub(super) recorded_at_ms: i64,
    pub(super) actor_id: String,
    pub(super) actor_label: String,
    pub(super) role: String,
    pub(super) method: String,
    pub(super) target: String,
    pub(super) decision: String,
    pub(super) status: i64,
    pub(super) run_id: Option<String>,
    pub(super) agent_json: Option<String>,
    pub(super) hash: [u8; 32],
    pub(super) byte_len: usize,
}

pub(super) struct EncodedState {
    pub(super) meta: EncodedMeta,
    pub(super) runs: std::collections::BTreeMap<String, EncodedRun>,
    pub(super) notifications: std::collections::BTreeMap<(String, String), EncodedNotification>,
    pub(super) feeds: std::collections::BTreeMap<String, EncodedFeed>,
    pub(super) requests: std::collections::BTreeMap<String, EncodedRequest>,
    pub(super) fanouts: std::collections::BTreeMap<String, EncodedFanout>,
    pub(super) audit_events: std::collections::BTreeMap<u64, EncodedAudit>,
    pub(super) total_bytes: usize,
}

impl EncodedState {
    pub(super) fn to_synced(&self, state: &crate::engine::model::DurableState) -> SyncedState {
        let (log_counts, artifact_counts) = media_counts(state);
        SyncedState {
            meta_hash: Some(self.meta.hash),
            enrolled: state.enrolled.clone(),
            runs: self
                .runs
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            log_counts,
            artifact_counts,
            notifications: self
                .notifications
                .iter()
                .map(|(key, row)| (key.clone(), row.hash))
                .collect(),
            feeds: self
                .feeds
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            requests: self
                .requests
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            fanouts: self
                .fanouts
                .iter()
                .map(|(id, row)| (id.clone(), row.hash))
                .collect(),
            audit_events: self
                .audit_events
                .iter()
                .map(|(ord, row)| (*ord, row.hash))
                .collect(),
        }
    }
}

pub(super) fn encode_meta(
    state: &crate::engine::model::DurableState,
) -> Result<EncodedMeta, String> {
    let version = u64_to_i64(state.version, "state version")?;
    let automation_next_registration = i64::try_from(state.automation.next_registration)
        .map_err(|_| "automation next_registration overflow")?;
    let automation_settings_json =
        encode_json(&state.automation.settings, "automation settings")?;
    let automation_sources_json = encode_json(&state.automation.sources, "automation sources")?;
    let automation_requests_json =
        encode_json(&state.automation.requests, "automation requests")?;
    let automation_heads_json = encode_json(&state.automation.heads, "automation heads")?;
    let snapshots_json = encode_json(&state.snapshots, "snapshots")?;

    let mut hasher = RowHasher::new();
    hasher.i64(version);
    hasher.opt_str(state.access_policy_identity.as_deref());
    hasher.opt_str(state.automation.policy_identity.as_deref());
    hasher.i64(automation_next_registration);
    hasher.str(&automation_settings_json);
    hasher.str(&automation_sources_json);
    hasher.str(&automation_requests_json);
    hasher.str(&automation_heads_json);
    hasher.str(&snapshots_json);

    let byte_len = opt_str_len(state.access_policy_identity.as_ref())
        .saturating_add(opt_str_len(state.automation.policy_identity.as_ref()))
        .saturating_add(automation_settings_json.len())
        .saturating_add(automation_sources_json.len())
        .saturating_add(automation_requests_json.len())
        .saturating_add(automation_heads_json.len())
        .saturating_add(snapshots_json.len());

    Ok(EncodedMeta {
        version,
        access_policy_identity: state.access_policy_identity.clone(),
        automation_policy_identity: state.automation.policy_identity.clone(),
        automation_next_registration,
        automation_settings_json,
        automation_sources_json,
        automation_requests_json,
        automation_heads_json,
        snapshots_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_run(
    run_id: &str,
    run: &crate::engine::model::RunRecord,
) -> Result<EncodedRun, String> {
    let ordinal = u64_to_i64(run.ordinal, "run ordinal")?;
    let pipeline_identity = run.pipeline_identity.as_str().to_owned();
    let source_json = encode_json(&run.source, "run source")?;
    let requested_pull_request = opt_u64_to_i64(run.requested_pull_request, "run pull_request")?;
    let plan_json = encode_json(&run.plan, "run plan")?;
    let events_json = encode_json(&run.events, "run events")?;
    let event_recorded_at_ms_json =
        encode_json(&run.event_recorded_at_ms, "run event_recorded_at_ms")?;
    let observation_json = encode_opt_json(run.observation.as_ref(), "run observation")?;
    let created_at_ms = opt_u64_to_i64(run.created_at_ms, "run created_at_ms")?;
    let started_at_ms = opt_u64_to_i64(run.started_at_ms, "run started_at_ms")?;
    let completed_at_ms = opt_u64_to_i64(run.completed_at_ms, "run completed_at_ms")?;
    let auto_retry = run.auto_retry.map(i64::from);
    let selected_nodes_json = encode_json(&run.selected_nodes, "run selected_nodes")?;
    let node_timing_json = encode_json(&run.node_timing, "run node_timing")?;
    let reports_json = encode_json(&run.reports, "run reports")?;
    let step_telemetry_json = encode_json(&run.step_telemetry, "run step_telemetry")?;
    let dirty_snapshot_json = encode_opt_json(run.dirty_snapshot.as_ref(), "run dirty_snapshot")?;
    let affected_json = encode_opt_json(run.affected.as_ref(), "run affected")?;
    let scope_json = encode_opt_json(run.scope.as_ref(), "run scope")?;
    let untrusted_json = encode_opt_json(run.untrusted.as_ref(), "run untrusted")?;
    let implementation_verification_json = encode_opt_json(
        run.implementation_verification.as_ref(),
        "run implementation_verification",
    )?;
    let preview_build_json = encode_opt_json(run.preview_build.as_ref(), "run preview_build")?;
    let runbook_json = encode_opt_json(run.runbook.as_ref(), "run runbook")?;

    let mut hasher = RowHasher::new();
    hasher.str(run_id);
    hasher.i64(ordinal);
    hasher.str(&run.project_id);
    hasher.str(&pipeline_identity);
    hasher.str(&source_json);
    hasher.opt_str(run.requested_reference.as_deref());
    hasher.opt_i64(requested_pull_request);
    hasher.opt_str(run.requested_trigger.as_deref());
    hasher.str(&plan_json);
    hasher.str(&events_json);
    hasher.str(&event_recorded_at_ms_json);
    hasher.str(&run.phase);
    hasher.opt_str(observation_json.as_deref());
    hasher.opt_str(run.error_code.as_deref());
    hasher.opt_str(run.superseded_by.as_deref());
    hasher.opt_str(run.superseded_revision.as_deref());
    hasher.opt_i64(created_at_ms);
    hasher.opt_i64(started_at_ms);
    hasher.opt_i64(completed_at_ms);
    hasher.opt_str(run.parent_run_id.as_deref());
    hasher.opt_i64(auto_retry);
    hasher.str(&selected_nodes_json);
    hasher.str(&node_timing_json);
    hasher.str(&reports_json);
    hasher.str(&step_telemetry_json);
    hasher.opt_str(dirty_snapshot_json.as_deref());
    hasher.opt_str(affected_json.as_deref());
    hasher.opt_str(scope_json.as_deref());
    hasher.opt_str(untrusted_json.as_deref());
    hasher.opt_str(implementation_verification_json.as_deref());
    hasher.opt_str(preview_build_json.as_deref());
    hasher.opt_str(runbook_json.as_deref());
    hasher.opt_str(run.fanout_run_id.as_deref());

    let byte_len = run_id
        .len()
        .saturating_add(run.project_id.len())
        .saturating_add(pipeline_identity.len())
        .saturating_add(source_json.len())
        .saturating_add(opt_str_len(run.requested_reference.as_ref()))
        .saturating_add(opt_str_len(run.requested_trigger.as_ref()))
        .saturating_add(plan_json.len())
        .saturating_add(events_json.len())
        .saturating_add(event_recorded_at_ms_json.len())
        .saturating_add(run.phase.len())
        .saturating_add(opt_str_len(observation_json.as_ref()))
        .saturating_add(opt_str_len(run.error_code.as_ref()))
        .saturating_add(opt_str_len(run.superseded_by.as_ref()))
        .saturating_add(opt_str_len(run.superseded_revision.as_ref()))
        .saturating_add(opt_str_len(run.parent_run_id.as_ref()))
        .saturating_add(selected_nodes_json.len())
        .saturating_add(node_timing_json.len())
        .saturating_add(reports_json.len())
        .saturating_add(step_telemetry_json.len())
        .saturating_add(opt_str_len(dirty_snapshot_json.as_ref()))
        .saturating_add(opt_str_len(affected_json.as_ref()))
        .saturating_add(opt_str_len(scope_json.as_ref()))
        .saturating_add(opt_str_len(untrusted_json.as_ref()))
        .saturating_add(opt_str_len(implementation_verification_json.as_ref()))
        .saturating_add(opt_str_len(preview_build_json.as_ref()))
        .saturating_add(opt_str_len(runbook_json.as_ref()))
        .saturating_add(opt_str_len(run.fanout_run_id.as_ref()));

    Ok(EncodedRun {
        run_id: run_id.to_owned(),
        ordinal,
        project_id: run.project_id.clone(),
        pipeline_identity,
        source_json,
        requested_reference: run.requested_reference.clone(),
        requested_pull_request,
        requested_trigger: run.requested_trigger.clone(),
        plan_json,
        events_json,
        event_recorded_at_ms_json,
        phase: run.phase.clone(),
        observation_json,
        error_code: run.error_code.clone(),
        superseded_by: run.superseded_by.clone(),
        superseded_revision: run.superseded_revision.clone(),
        created_at_ms,
        started_at_ms,
        completed_at_ms,
        parent_run_id: run.parent_run_id.clone(),
        auto_retry,
        selected_nodes_json,
        node_timing_json,
        reports_json,
        step_telemetry_json,
        dirty_snapshot_json,
        affected_json,
        scope_json,
        untrusted_json,
        implementation_verification_json,
        preview_build_json,
        runbook_json,
        fanout_run_id: run.fanout_run_id.clone(),
        hash: hasher.finish(),
        byte_len,
    })
}

struct NotificationInput<'a> {
    kind: &'static str,
    id: &'a str,
    registration_id: &'a str,
    subject_kind: &'a str,
    subject_id: &'a str,
    runbook_id: Option<&'a str>,
    reserved_at_ms: u64,
    completed_at_ms: Option<u64>,
    status: &'a str,
    http_status: Option<u16>,
    error_code: Option<&'a str>,
}

fn encode_notification_row(input: NotificationInput<'_>) -> Result<EncodedNotification, String> {
    let reserved = u64_to_i64(input.reserved_at_ms, "notification reserved_at_ms")?;
    let completed = opt_u64_to_i64(input.completed_at_ms, "notification completed_at_ms")?;
    let http = input.http_status.map(i64::from);

    let mut hasher = RowHasher::new();
    hasher.str(input.kind);
    hasher.str(input.id);
    hasher.str(input.registration_id);
    hasher.str(input.subject_kind);
    hasher.str(input.subject_id);
    hasher.opt_str(input.runbook_id);
    hasher.i64(reserved);
    hasher.opt_i64(completed);
    hasher.str(input.status);
    hasher.opt_i64(http);
    hasher.opt_str(input.error_code);

    let byte_len = input
        .kind
        .len()
        .saturating_add(input.id.len())
        .saturating_add(input.registration_id.len())
        .saturating_add(input.subject_kind.len())
        .saturating_add(input.subject_id.len())
        .saturating_add(input.runbook_id.map_or(0, str::len))
        .saturating_add(input.status.len())
        .saturating_add(input.error_code.map_or(0, str::len));

    Ok(EncodedNotification {
        kind: input.kind,
        id: input.id.to_owned(),
        registration_id: input.registration_id.to_owned(),
        subject_kind: input.subject_kind.to_owned(),
        subject_id: input.subject_id.to_owned(),
        runbook_id: input.runbook_id.map(str::to_owned),
        reserved_at_ms: reserved,
        completed_at_ms: completed,
        status: input.status.to_owned(),
        http_status: http,
        error_code: input.error_code.map(str::to_owned),
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_feed(
    feed_id: &str,
    sub: &crate::feeds::FeedSubscription,
) -> Result<EncodedFeed, String> {
    let fetched_at_ms = opt_u64_to_i64(sub.fetched_at_ms, "feed fetched_at_ms")?;
    let last_success_ms = opt_u64_to_i64(sub.last_success_ms, "feed last_success_ms")?;
    let failures = i64::from(sub.failures);
    let enabled = i64::from(sub.enabled);
    let entries_json = encode_json(&sub.entries, "feed entries")?;

    let mut hasher = RowHasher::new();
    hasher.str(feed_id);
    hasher.str(&sub.url);
    hasher.str(&sub.label);
    hasher.opt_str(sub.title.as_deref());
    hasher.opt_i64(fetched_at_ms);
    hasher.opt_i64(last_success_ms);
    hasher.opt_str(sub.error.as_deref());
    hasher.opt_str(sub.etag.as_deref());
    hasher.opt_str(sub.last_modified.as_deref());
    hasher.i64(failures);
    hasher.i64(enabled);
    hasher.str(&entries_json);

    let byte_len = feed_id
        .len()
        .saturating_add(sub.url.len())
        .saturating_add(sub.label.len())
        .saturating_add(opt_str_len(sub.title.as_ref()))
        .saturating_add(opt_str_len(sub.error.as_ref()))
        .saturating_add(opt_str_len(sub.etag.as_ref()))
        .saturating_add(opt_str_len(sub.last_modified.as_ref()))
        .saturating_add(entries_json.len());

    Ok(EncodedFeed {
        feed_id: feed_id.to_owned(),
        url: sub.url.clone(),
        label: sub.label.clone(),
        title: sub.title.clone(),
        fetched_at_ms,
        last_success_ms,
        error: sub.error.clone(),
        etag: sub.etag.clone(),
        last_modified: sub.last_modified.clone(),
        failures,
        enabled,
        entries_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_request(
    request_id: &str,
    rec: &crate::engine::model::RequestRecord,
) -> Result<EncodedRequest, String> {
    let fingerprint = rec.fingerprint.as_str().to_owned();
    let kind = encode_request_kind(rec.kind);
    let status = i64::from(rec.status);
    let response_json = encode_opt_json(rec.response.as_ref(), "request response")?;

    let mut hasher = RowHasher::new();
    hasher.str(request_id);
    hasher.str(&fingerprint);
    hasher.str(&rec.resource);
    hasher.str(kind);
    hasher.i64(status);
    hasher.opt_str(response_json.as_deref());

    let byte_len = request_id
        .len()
        .saturating_add(fingerprint.len())
        .saturating_add(rec.resource.len())
        .saturating_add(kind.len())
        .saturating_add(opt_str_len(response_json.as_ref()));

    Ok(EncodedRequest {
        request_id: request_id.to_owned(),
        fingerprint,
        resource: rec.resource.clone(),
        kind,
        status,
        response_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_fanout(
    fanout_id: &str,
    fanout: &kiln_impl_core::FanOutRun,
) -> Result<EncodedFanout, String> {
    let payload_json = encode_json(fanout, "fanout")?;
    let mut hasher = RowHasher::new();
    hasher.str(fanout_id);
    hasher.str(&payload_json);
    let byte_len = fanout_id.len().saturating_add(payload_json.len());
    Ok(EncodedFanout {
        fanout_id: fanout_id.to_owned(),
        payload_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn encode_audit(rec: &crate::engine::model::AuditRecord) -> Result<EncodedAudit, String> {
    let ordinal_i64 = u64_to_i64(rec.ordinal, "audit ordinal")?;
    let recorded_at_ms = u64_to_i64(rec.recorded_at_ms, "audit recorded_at_ms")?;
    let status = i64::from(rec.status);
    let agent_json = encode_opt_json(rec.agent.as_ref(), "audit agent")?;

    let mut hasher = RowHasher::new();
    hasher.i64(ordinal_i64);
    hasher.i64(recorded_at_ms);
    hasher.str(&rec.actor_id);
    hasher.str(&rec.actor_label);
    hasher.str(&rec.role);
    hasher.str(&rec.method);
    hasher.str(&rec.target);
    hasher.str(&rec.decision);
    hasher.i64(status);
    hasher.opt_str(rec.run_id.as_deref());
    hasher.opt_str(agent_json.as_deref());

    let byte_len = rec
        .actor_id
        .len()
        .saturating_add(rec.actor_label.len())
        .saturating_add(rec.role.len())
        .saturating_add(rec.method.len())
        .saturating_add(rec.target.len())
        .saturating_add(rec.decision.len())
        .saturating_add(opt_str_len(rec.run_id.as_ref()))
        .saturating_add(opt_str_len(agent_json.as_ref()));

    Ok(EncodedAudit {
        ordinal: rec.ordinal,
        ordinal_i64,
        recorded_at_ms,
        actor_id: rec.actor_id.clone(),
        actor_label: rec.actor_label.clone(),
        role: rec.role.clone(),
        method: rec.method.clone(),
        target: rec.target.clone(),
        decision: rec.decision.clone(),
        status,
        run_id: rec.run_id.clone(),
        agent_json,
        hash: hasher.finish(),
        byte_len,
    })
}

fn estimate_media_bytes(state: &crate::engine::model::DurableState) -> usize {
    let mut total: usize = 0;
    for run in state.runs.values() {
        for chunk in &run.logs {
            total = total
                .saturating_add(chunk.id.len())
                .saturating_add(chunk.attempt_id.as_str().len())
                .saturating_add(chunk.source_revision.len())
                .saturating_add(chunk.node_id.len())
                .saturating_add(chunk.stream.len())
                .saturating_add(chunk.blake3.len())
                .saturating_add(64);
        }
        for artifact in &run.artifacts {
            total = total
                .saturating_add(artifact.id.len())
                .saturating_add(artifact.name.len())
                .saturating_add(artifact.node_id.len())
                .saturating_add(artifact.attempt_id.as_str().len())
                .saturating_add(artifact.blake3.len())
                .saturating_add(artifact.download_path.len())
                .saturating_add(32);
        }
    }
    total
}

pub(super) fn encode_state(
    state: &crate::engine::model::DurableState,
) -> Result<EncodedState, String> {
    let meta = encode_meta(state)?;
    let mut total_bytes = meta.byte_len;
    for project_id in &state.enrolled {
        total_bytes = total_bytes.saturating_add(project_id.len());
    }
    let mut runs = std::collections::BTreeMap::new();
    for (run_id, run) in &state.runs {
        let encoded = encode_run(run_id, run)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        runs.insert(run_id.clone(), encoded);
    }
    let mut notifications = std::collections::BTreeMap::new();
    for (id, rec) in &state.runbook_notifications {
        let encoded = encode_notification_row(NotificationInput {
            kind: "runbook_summary",
            id,
            registration_id: &rec.registration_id,
            subject_kind: &rec.subject_kind,
            subject_id: &rec.subject_id,
            runbook_id: Some(rec.runbook_id.as_str()),
            reserved_at_ms: rec.reserved_at_ms,
            completed_at_ms: rec.completed_at_ms,
            status: &rec.status,
            http_status: rec.http_status,
            error_code: rec.error_code.as_deref(),
        })?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        notifications.insert(("runbook_summary".into(), id.clone()), encoded);
    }
    for (id, rec) in &state.automation.deliveries {
        let encoded = encode_notification_row(NotificationInput {
            kind: "automation",
            id,
            registration_id: &rec.registration_id,
            subject_kind: "run",
            subject_id: &rec.run_id,
            runbook_id: None,
            reserved_at_ms: rec.reserved_at_ms,
            completed_at_ms: rec.completed_at_ms,
            status: &rec.status,
            http_status: rec.http_status,
            error_code: rec.error_code.as_deref(),
        })?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        notifications.insert(("automation".into(), id.clone()), encoded);
    }
    let mut feeds = std::collections::BTreeMap::new();
    for (feed_id, sub) in &state.feeds.subscriptions {
        let encoded = encode_feed(feed_id, sub)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        feeds.insert(feed_id.clone(), encoded);
    }
    let mut requests = std::collections::BTreeMap::new();
    for (request_id, rec) in &state.requests {
        let encoded = encode_request(request_id, rec)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        requests.insert(request_id.clone(), encoded);
    }
    let mut fanouts = std::collections::BTreeMap::new();
    for (fanout_id, fanout) in &state.fanouts {
        let encoded = encode_fanout(fanout_id, fanout)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        fanouts.insert(fanout_id.clone(), encoded);
    }
    let mut audit_events = std::collections::BTreeMap::new();
    for rec in &state.audit {
        let encoded = encode_audit(rec)?;
        total_bytes = total_bytes.saturating_add(encoded.byte_len);
        audit_events.insert(encoded.ordinal, encoded);
    }
    total_bytes = total_bytes.saturating_add(estimate_media_bytes(state));
    Ok(EncodedState {
        meta,
        runs,
        notifications,
        feeds,
        requests,
        fanouts,
        audit_events,
        total_bytes,
    })
}
