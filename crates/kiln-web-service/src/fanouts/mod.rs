//! Reviewed runbook fan-out DTOs, deterministic target expansion, and fleet write scopes.

mod plan;
mod targets;

pub(crate) struct ExpandTargetRequest<'a> {
    pub(crate) runbook: &'a crate::runbooks::RunbookDefinition,
    pub(crate) service: &'a crate::profile::ServiceProfile,
    pub(crate) enrolled: &'a std::collections::BTreeSet<String>,
    pub(crate) targets: &'a [String],
    pub(crate) target_globs: &'a [String],
    pub(crate) scope_path: Option<&'a str>,
}

pub(crate) fn expand_fanout_children(
    req: ExpandTargetRequest<'_>,
    resolve_ref_source: impl Fn(
        &crate::profile::ProjectProfile,
        &str,
    ) -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    resolve_sha_source: impl Fn(
        &crate::profile::ProjectProfile,
        &crate::runbooks::RunbookTarget,
        &str,
    ) -> Result<kiln_core::source::SourceResolution, (u16, &'static str)>,
    allow_ref: impl Fn(&crate::runbooks::RunbookTarget, &str) -> Option<String>,
) -> plan::ExpandedFanout {
    plan::expand_fanout_children(req, resolve_ref_source, resolve_sha_source, allow_ref)
}

pub(crate) fn derive_write_scope(
    runbook: &crate::runbooks::RunbookDefinition,
    target_rule: &crate::runbooks::RunbookTarget,
    project: &crate::profile::ProjectProfile,
    scope_path: Option<&str>,
) -> Result<kiln_core::fleet::FleetScope, (u16, &'static str)> {
    targets::derive_write_scope(runbook, target_rule, project, scope_path)
}

pub const FANOUT_DISPATCH_RESULT_SCHEMA: &str = "kiln.runbook-fanout-result.v1";
pub const FANOUT_CONTROL_RESULT_SCHEMA: &str = "kiln.runbook-fanout-control-result.v1";
pub const FANOUT_LIST_SCHEMA: &str = "kiln.runbook-fanouts-view.v1";

fn default_none<T>() -> Option<T> {
    None
}

fn default_map<K, V>() -> std::collections::BTreeMap<K, V> {
    std::collections::BTreeMap::new()
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanoutDispatchRequest {
    pub request_id: String,
    #[serde(default = "Vec::new")]
    pub targets: Vec<String>,
    #[serde(default = "Vec::new")]
    pub target_globs: Vec<String>,
    #[serde(default = "default_map")]
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
    #[serde(default = "default_none")]
    pub max_concurrency: Option<u16>,
    #[serde(default = "default_none")]
    pub budget_cap: Option<u64>,
    #[serde(default = "default_none")]
    pub claim_policy: Option<kiln_core::implementation::FanoutClaimPolicy>,
    #[serde(default = "default_none")]
    pub scope_path: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanoutControlRequest {
    pub request_id: String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutControlsView {
    pub pause: bool,
    #[serde(rename = "continue")]
    pub can_continue: bool,
    pub cancel: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutChildView {
    pub index: u16,
    pub project_id: String,
    pub repository: String,
    pub target: String,
    pub resolved_reference: String,
    pub source_revision: String,
    pub write_scope: Option<String>,
    pub status: kiln_core::implementation::FanoutChildStatus,
    pub run_id: Option<String>,
    pub outcome_detail: Option<String>,
    pub reason: Option<String>,
    pub admitted_at_ms: Option<u64>,
    pub completed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutView {
    pub id: String,
    pub ordinal: u64,
    pub runbook_id: String,
    pub mode: kiln_core::implementation::FanoutMode,
    pub principal: String,
    pub request_id: String,
    pub target_selectors: Vec<String>,
    pub claim_policy: kiln_core::implementation::FanoutClaimPolicy,
    pub admission: kiln_core::implementation::FanoutAdmissionState,
    pub phase: kiln_core::implementation::FanoutPhase,
    pub stop_reason: Option<String>,
    pub max_concurrency: u16,
    pub active_children: usize,
    pub budget_cap: u64,
    pub budget_drawn: u64,
    pub budget_remaining: u64,
    pub unit_cost: u64,
    pub admitted_runs: u32,
    pub lattice_bundle_id: Option<String>,
    pub lattice_bundle_identity: String,
    pub lattice_workflow_name: String,
    pub lattice_workflow_revision: String,
    pub params_identity: String,
    pub params: std::collections::BTreeMap<String, serde_json::Value>,
    pub controls: FanoutControlsView,
    pub counts: kiln_core::implementation::FanoutCounts,
    pub children: Vec<FanoutChildView>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub completed_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutDispatchResponse {
    pub schema: &'static str,
    pub request_id: String,
    pub replayed: bool,
    pub fanout_id: String,
    pub fanout: FanoutView,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutControlResponse {
    pub schema: &'static str,
    pub request_id: String,
    pub replayed: bool,
    pub action: &'static str,
    pub fanout_id: String,
    pub fanout: FanoutView,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize)]
pub struct FanoutPage {
    pub schema: &'static str,
    pub fanouts: Vec<FanoutView>,
    pub next_cursor: Option<String>,
    pub total: usize,
    pub bounded: bool,
}

#[must_use]
pub fn fanout_mode(mode: crate::runbooks::RunbookMode) -> kiln_core::implementation::FanoutMode {
    match mode {
        crate::runbooks::RunbookMode::ReadOnly => kiln_core::implementation::FanoutMode::ReadOnly,
        crate::runbooks::RunbookMode::Mutating => kiln_core::implementation::FanoutMode::Mutating,
    }
}

#[must_use]
pub fn fanout_view(run: &kiln_core::implementation::FanOutRun) -> FanoutView {
    let counts = run.counts();
    let has_open_work = counts.pending > 0 || counts.active > 0;
    let controls = FanoutControlsView {
        pause: has_open_work
            && run.admission == kiln_core::implementation::FanoutAdmissionState::Open,
        can_continue: has_open_work
            && run.admission == kiln_core::implementation::FanoutAdmissionState::Paused,
        cancel: has_open_work
            && run.admission != kiln_core::implementation::FanoutAdmissionState::Cancelled,
    };
    let children = run
        .children
        .iter()
        .map(|child| FanoutChildView {
            index: child.index,
            project_id: child.project_id.clone(),
            repository: child.repository.clone(),
            target: child.target.clone(),
            resolved_reference: child.resolved_reference.clone(),
            source_revision: child.source_revision.clone(),
            write_scope: child
                .write_scope
                .as_ref()
                .map(kiln_core::fleet::FleetScope::text),
            status: child.status,
            run_id: child.run_id.clone(),
            outcome_detail: child.outcome_detail.clone(),
            reason: child.reason.clone(),
            admitted_at_ms: child.admitted_at_ms,
            completed_at_ms: child.completed_at_ms,
        })
        .collect();
    FanoutView {
        id: run.id.clone(),
        ordinal: run.ordinal,
        runbook_id: run.runbook_id.clone(),
        mode: run.mode,
        principal: run.principal_id.clone(),
        request_id: run.request_id.clone(),
        target_selectors: run.target_selectors.clone(),
        claim_policy: run.claim_policy,
        admission: run.admission,
        phase: run.phase,
        stop_reason: run.stop_reason.clone(),
        max_concurrency: run.max_concurrency,
        active_children: counts.active,
        budget_cap: run.budget.ceiling_units,
        budget_drawn: run.budget.drawn_units,
        budget_remaining: run.budget.remaining_units(),
        unit_cost: run.budget.unit_cost,
        admitted_runs: run.budget.admitted_runs,
        lattice_bundle_id: run.lattice_bundle_id.clone(),
        lattice_bundle_identity: run.lattice_bundle_identity.clone(),
        lattice_workflow_name: run.lattice_workflow_name.clone(),
        lattice_workflow_revision: run.lattice_workflow_revision.clone(),
        params_identity: run.params_identity.clone(),
        params: run.params.clone(),
        controls,
        counts,
        children,
        created_at_ms: run.created_at_ms,
        updated_at_ms: run.updated_at_ms,
        completed_at_ms: run.completed_at_ms,
    }
}

pub(crate) fn valid_fanout_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}
