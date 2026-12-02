pub(crate) fn none<T>() -> Option<T> {
    None
}

pub(crate) fn empty_vec<T>() -> Vec<T> {
    Vec::new()
}

pub(crate) fn empty_map<K, V>() -> std::collections::BTreeMap<K, V> {
    std::collections::BTreeMap::new()
}

pub(crate) fn default_false() -> bool {
    false
}

pub fn empty_state() -> kiln_core::domain::State {
    kiln_core::domain::State {
        revision: 0,
        runs: std::collections::BTreeMap::new(),
        attempts: std::collections::BTreeMap::new(),
        holds: std::collections::BTreeSet::new(),
        seen_commands: std::collections::BTreeSet::new(),
    }
}

pub(crate) fn default_limits() -> kiln_core::types::Limits {
    kiln_core::types::Limits {
        max_collection_items: kiln_core::types::DEFAULT_MAX_COLLECTION_ITEMS,
        max_transition_items: kiln_core::types::DEFAULT_MAX_TRANSITION_ITEMS,
        max_diagnostic_bytes: kiln_core::types::DEFAULT_MAX_DIAGNOSTIC_BYTES,
    }
}

fn default_automation() -> crate::automation::AutomationState {
    crate::automation::AutomationState::default()
}

fn default_feeds() -> crate::feeds::FeedsState {
    crate::feeds::FeedsState::default()
}

pub fn empty_durable_state() -> DurableState {
    DurableState {
        version: 0,
        enrolled: std::collections::BTreeSet::new(),
        runs: std::collections::BTreeMap::new(),
        requests: std::collections::BTreeMap::new(),
        audit: Vec::new(),
        automation: default_automation(),
        access_policy_identity: None,
        snapshots: std::collections::BTreeMap::new(),
        feeds: default_feeds(),
        fanouts: std::collections::BTreeMap::new(),
        runbook_notifications: std::collections::BTreeMap::new(),
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DurableState {
    pub version: u64,
    pub enrolled: std::collections::BTreeSet<String>,
    pub runs: std::collections::BTreeMap<String, super::beta::RunRecord>,
    pub requests: std::collections::BTreeMap<String, RequestRecord>,
    #[serde(default = "empty_vec")]
    pub audit: Vec<AuditRecord>,
    #[serde(default = "default_automation")]
    pub automation: crate::automation::AutomationState,
    #[serde(default = "none")]
    pub access_policy_identity: Option<String>,
    #[serde(
        default = "empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub snapshots: std::collections::BTreeMap<String, crate::snapshot::SnapshotRecord>,
    #[serde(
        default = "default_feeds",
        skip_serializing_if = "crate::feeds::FeedsState::is_empty"
    )]
    pub feeds: crate::feeds::FeedsState,
    #[serde(
        default = "empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub fanouts: std::collections::BTreeMap<String, kiln_core::implementation::FanOutRun>,
    #[serde(
        default = "empty_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub runbook_notifications: std::collections::BTreeMap<String, SummaryDeliveryRecord>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SummaryDeliveryRecord {
    pub id: String,
    pub registration_id: String,
    pub subject_kind: String,
    pub subject_id: String,
    pub runbook_id: String,
    pub reserved_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub status: String,
    pub http_status: Option<u16>,
    pub error_code: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    Enroll,
    Start,
    Control,
    RunbookDispatch,
    FanoutDispatch,
    FanoutControl,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RequestRecord {
    pub fingerprint: kiln_core::types::ContentId,
    pub resource: String,
    pub kind: RequestKind,
    pub response: Option<serde_json::Value>,
    pub status: u16,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditRecord {
    pub ordinal: u64,
    pub recorded_at_ms: u64,
    pub actor_id: String,
    pub actor_label: String,
    pub role: String,
    pub method: String,
    pub target: String,
    pub decision: String,
    pub status: u16,
    pub run_id: Option<String>,
    /// Declared agent identity of the principal, when present.
    #[serde(default = "none", skip_serializing_if = "Option::is_none")]
    pub agent: Option<crate::access::AgentDeclaration>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeTiming {
    pub started_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReportRecord {
    pub id: String,
    pub name: String,
    pub node_id: String,
    pub attempt_id: kiln_core::types::AttemptId,
    pub source_revision: String,
    pub execution: kiln_core::types::ExternalRef,
    pub kind: crate::reports::ReportKind,
    pub artifact: Option<ArtifactView>,
    pub report: Option<crate::reports::Report>,
    pub unavailable: Option<String>,
    pub recorded_at_ms: u64,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactView {
    pub id: String,
    pub name: String,
    pub node_id: String,
    pub attempt_id: kiln_core::types::AttemptId,
    pub bytes: usize,
    pub blake3: String,
    pub download_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogChunk {
    pub id: String,
    pub attempt_id: kiln_core::types::AttemptId,
    pub execution: kiln_core::types::ExternalRef,
    pub source_revision: String,
    pub node_id: String,
    pub stream: String,
    pub cursor: u64,
    pub bytes: usize,
    pub blake3: String,
    pub truncated: bool,
}

impl LogChunk {
    pub fn identity(&self, run_id: &str) -> Result<kiln_core::types::ContentId, String> {
        crate::engine::identity(&(
            "kiln.web-worker-log.v1",
            run_id,
            &self.attempt_id,
            &self.execution,
            &self.source_revision,
            &self.node_id,
            &self.stream,
            self.cursor,
            self.bytes,
            &self.blake3,
            self.truncated,
        ))
    }
}

#[derive(Debug, serde::Serialize)]
pub struct LogBounds {
    pub maximum_chunk_bytes: usize,
    pub maximum_total_bytes: usize,
    pub maximum_chunks: usize,
}
