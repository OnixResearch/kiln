fn default_none<T>() -> Option<T> {
    None
}

fn default_map<K, V>() -> std::collections::BTreeMap<K, V> {
    std::collections::BTreeMap::new()
}

const fn default_zero() -> usize {
    0
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomationState {
    #[serde(default = "default_none")]
    pub policy_identity: Option<String>,
    #[serde(default = "default_map")]
    pub settings: std::collections::BTreeMap<String, RegistrationState>,
    #[serde(default = "default_map")]
    pub sources: std::collections::BTreeMap<String, SourceRecord>,
    #[serde(default = "default_map")]
    pub deliveries: std::collections::BTreeMap<String, DeliveryRecord>,
    #[serde(default = "default_map")]
    pub requests: std::collections::BTreeMap<String, String>,
    /// Next registration in the immutable admitted policy's round-robin order.
    #[serde(default = "default_zero")]
    pub next_registration: usize,
    /// Last recorded head per (repository key, reference): the exact base
    /// of the next push. Absent means a new reference (`no_base`).
    #[serde(
        default = "default_map",
        skip_serializing_if = "std::collections::BTreeMap::is_empty"
    )]
    pub heads: std::collections::BTreeMap<String, String>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegistrationState {
    pub enabled: bool,
    pub push: bool,
    pub pull_request: bool,
    pub interval_ms: Option<u64>,
    pub next_due_ms: Option<u64>,
    pub on_success: bool,
    pub on_failure: bool,
    pub notification_after_ordinal: u64,
    pub last_status: Option<String>,
    /// Last cron occurrence that reserved a run: the runtime minimum-interval
    /// reference. Absent for interval schedules and other registrations.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub last_fired_ms: Option<u64>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceRecord {
    pub id: String,
    pub kind: String,
    pub registration_id: String,
    pub received_at_ms: u64,
    pub status: String,
    pub run_id: Option<String>,
    pub error_code: Option<String>,
    pub project_id: String,
    pub reference: String,
    /// Pull-request number when the source is a pull-request event.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u64>,
    pub source_revision: Option<String>,
    pub candidate_identity: Option<String>,
    /// Affected decision of the repository event this source belongs to.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub affected: Option<kiln_ci_core::monorepo::AffectedSet>,
    /// Changed-file summary behind `affected`.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub changed: Option<kiln_ci_core::monorepo::ChangedSummary>,
    /// Blocked untrusted pull-request gate the reserved run is created with.
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub untrusted: Option<kiln_ci_core::untrusted::UntrustedGate>,
    /// Filter decision of a filtered trigger: the matched reasons of a run, or
    /// the filter that excluded the event (`status = "filtered"`).
    #[serde(default = "default_none", skip_serializing_if = "Option::is_none")]
    pub filter: Option<kiln_ci_core::trigger_filter::FilterDecision>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeliveryRecord {
    pub id: String,
    pub registration_id: String,
    pub run_id: String,
    pub reserved_at_ms: u64,
    pub completed_at_ms: Option<u64>,
    pub status: String,
    pub http_status: Option<u16>,
    pub error_code: Option<String>,
}
