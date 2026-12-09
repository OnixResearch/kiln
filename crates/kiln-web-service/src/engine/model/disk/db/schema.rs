pub(super) const BUSY_TIMEOUT_MS: u64 = 500;
pub(crate) const LOG_BATCH_COMMIT_CHUNKS: usize = 64;
/// Group-queued state deltas per commit. Each worker log upload queues two audit
/// records, so a full chunk batch and its audit records commit together.
pub(crate) const GROUP_COMMIT_STATE_OPS: usize = LOG_BATCH_COMMIT_CHUNKS * 2;
pub(crate) const LOG_BATCH_FLUSH_INTERVAL: std::time::Duration =
    std::time::Duration::from_millis(250);
/// Versions reserved per durable high-water advance. A group-committed mutation
/// announces its version before its delta reaches disk, so the high-water mark
/// is persisted under `synchronous = FULL` ahead of every announced version. One
/// lease covers this many mutations, keeping the fsync off the ingest fast path.
pub(crate) const VERSION_LEASE: u64 = 65_536;

pub(super) const VERSION_LEASE_DDL: &str = "
CREATE TABLE IF NOT EXISTS version_lease (
    id INTEGER PRIMARY KEY CHECK(id=1),
    high_water INTEGER NOT NULL
);
";

pub(super) const INSERT_LOG_CHUNK_SQL: &str = "INSERT OR IGNORE INTO run_logs \
    (run_id, seq, chunk_id, attempt_id, execution_json, source_revision, node_id, stream, cursor, bytes, blake3, truncated) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)";

pub(super) const INSERT_ARTIFACT_SQL: &str = "INSERT OR IGNORE INTO artifacts \
    (run_id, seq, artifact_id, name, node_id, attempt_id, bytes, blake3, download_path) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)";

pub(super) const INSERT_SERVICE_META_SQL: &str = "INSERT INTO service_meta \
    (id, profile, version, access_policy_identity, automation_policy_identity, \
     automation_next_registration, automation_settings_json, automation_sources_json, \
     automation_requests_json, automation_heads_json, snapshots_json) \
    VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)";

pub(super) const UPDATE_SERVICE_META_SQL: &str = "UPDATE service_meta SET \
    version=?1, access_policy_identity=?2, automation_policy_identity=?3, \
    automation_next_registration=?4, automation_settings_json=?5, \
    automation_sources_json=?6, automation_requests_json=?7, \
    automation_heads_json=?8, snapshots_json=?9 WHERE id=1";

pub(super) const INSERT_RUN_SQL: &str = "INSERT INTO runs \
    (run_id, ordinal, project_id, pipeline_identity, source_json, requested_reference, \
     requested_pull_request, requested_trigger, plan_json, events_json, \
     event_recorded_at_ms_json, phase, observation_json, error_code, superseded_by, \
     superseded_revision, created_at_ms, started_at_ms, completed_at_ms, parent_run_id, \
     auto_retry, selected_nodes_json, node_timing_json, reports_json, step_telemetry_json, \
     dirty_snapshot_json, affected_json, scope_json, untrusted_json, \
     implementation_verification_json, preview_build_json, runbook_json, fanout_run_id) \
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, \
            ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29, ?30, ?31, ?32, ?33)";

pub(super) const UPDATE_RUN_SQL: &str = "UPDATE runs SET \
    ordinal=?1, project_id=?2, pipeline_identity=?3, source_json=?4, requested_reference=?5, \
    requested_pull_request=?6, requested_trigger=?7, plan_json=?8, events_json=?9, \
    event_recorded_at_ms_json=?10, phase=?11, observation_json=?12, error_code=?13, \
    superseded_by=?14, superseded_revision=?15, created_at_ms=?16, started_at_ms=?17, \
    completed_at_ms=?18, parent_run_id=?19, auto_retry=?20, selected_nodes_json=?21, \
    node_timing_json=?22, reports_json=?23, step_telemetry_json=?24, dirty_snapshot_json=?25, \
    affected_json=?26, scope_json=?27, untrusted_json=?28, \
    implementation_verification_json=?29, preview_build_json=?30, runbook_json=?31, \
    fanout_run_id=?32 WHERE run_id=?33";

// r[impl kiln.storage.web_relational_tables]
pub(super) const SCHEMA_V2_DDL: &str = "
CREATE TABLE IF NOT EXISTS service_meta (
    id INTEGER PRIMARY KEY CHECK(id=1),
    profile TEXT NOT NULL,
    version INTEGER NOT NULL,
    access_policy_identity TEXT,
    automation_policy_identity TEXT,
    automation_next_registration INTEGER NOT NULL,
    automation_settings_json TEXT NOT NULL,
    automation_sources_json TEXT NOT NULL,
    automation_requests_json TEXT NOT NULL,
    automation_heads_json TEXT NOT NULL,
    snapshots_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS enrolled_projects (
    project_id TEXT PRIMARY KEY
);
CREATE TABLE IF NOT EXISTS runs (
    run_id TEXT PRIMARY KEY,
    ordinal INTEGER NOT NULL,
    project_id TEXT NOT NULL,
    pipeline_identity TEXT NOT NULL,
    source_json TEXT NOT NULL,
    requested_reference TEXT,
    requested_pull_request INTEGER,
    requested_trigger TEXT,
    plan_json TEXT NOT NULL,
    events_json TEXT NOT NULL,
    event_recorded_at_ms_json TEXT NOT NULL,
    phase TEXT NOT NULL,
    observation_json TEXT,
    error_code TEXT,
    superseded_by TEXT,
    superseded_revision TEXT,
    created_at_ms INTEGER,
    started_at_ms INTEGER,
    completed_at_ms INTEGER,
    parent_run_id TEXT,
    auto_retry INTEGER,
    selected_nodes_json TEXT NOT NULL,
    node_timing_json TEXT NOT NULL,
    reports_json TEXT NOT NULL,
    step_telemetry_json TEXT NOT NULL,
    dirty_snapshot_json TEXT,
    affected_json TEXT,
    scope_json TEXT,
    untrusted_json TEXT,
    implementation_verification_json TEXT,
    preview_build_json TEXT,
    runbook_json TEXT,
    fanout_run_id TEXT
);
CREATE TABLE IF NOT EXISTS run_logs (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    chunk_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    execution_json TEXT NOT NULL,
    source_revision TEXT NOT NULL,
    node_id TEXT NOT NULL,
    stream TEXT NOT NULL,
    cursor INTEGER NOT NULL,
    bytes INTEGER NOT NULL,
    blake3 TEXT NOT NULL,
    truncated INTEGER NOT NULL,
    PRIMARY KEY (run_id, chunk_id)
);
CREATE INDEX IF NOT EXISTS idx_run_logs_run_seq ON run_logs (run_id, seq);
CREATE INDEX IF NOT EXISTS idx_run_logs_run_stream_cursor ON run_logs (run_id, node_id, stream, cursor);
CREATE TABLE IF NOT EXISTS artifacts (
    run_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    artifact_id TEXT NOT NULL,
    name TEXT NOT NULL,
    node_id TEXT NOT NULL,
    attempt_id TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    blake3 TEXT NOT NULL,
    download_path TEXT NOT NULL,
    PRIMARY KEY (run_id, artifact_id)
);
CREATE INDEX IF NOT EXISTS idx_artifacts_run_seq ON artifacts (run_id, seq);
CREATE TABLE IF NOT EXISTS notifications (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    registration_id TEXT NOT NULL,
    subject_kind TEXT NOT NULL,
    subject_id TEXT NOT NULL,
    runbook_id TEXT,
    reserved_at_ms INTEGER NOT NULL,
    completed_at_ms INTEGER,
    status TEXT NOT NULL,
    http_status INTEGER,
    error_code TEXT,
    PRIMARY KEY (kind, id)
);
CREATE TABLE IF NOT EXISTS feeds (
    feed_id TEXT PRIMARY KEY,
    url TEXT NOT NULL,
    label TEXT NOT NULL,
    title TEXT,
    fetched_at_ms INTEGER,
    last_success_ms INTEGER,
    error TEXT,
    etag TEXT,
    last_modified TEXT,
    failures INTEGER NOT NULL,
    enabled INTEGER NOT NULL,
    entries_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS requests (
    request_id TEXT PRIMARY KEY,
    fingerprint TEXT NOT NULL,
    resource TEXT NOT NULL,
    kind TEXT NOT NULL,
    status INTEGER NOT NULL,
    response_json TEXT
);
CREATE TABLE IF NOT EXISTS fanouts (
    fanout_id TEXT PRIMARY KEY,
    payload_json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS audit_events (
    ordinal INTEGER PRIMARY KEY,
    recorded_at_ms INTEGER NOT NULL,
    actor_id TEXT NOT NULL,
    actor_label TEXT NOT NULL,
    role TEXT NOT NULL,
    method TEXT NOT NULL,
    target TEXT NOT NULL,
    decision TEXT NOT NULL,
    status INTEGER NOT NULL,
    run_id TEXT,
    agent_json TEXT
);
";

pub(super) const DROP_LEGACY_TABLES_SQL: &str = "
DROP TABLE IF EXISTS service_state;
DROP TABLE IF EXISTS run_log_chunks;
DROP TABLE IF EXISTS run_artifacts;
";
