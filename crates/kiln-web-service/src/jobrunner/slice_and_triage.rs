//! Pure FCIS affected-slice planning and autonomous failure triage for the
//! web job runner.
//!
//! - [`plan_job_affected_slice`] delegates to [`kiln_build_graph::compute_affected_slice`]
//!   to narrow execution targets when repository-relative changed paths stay
//!   within package boundaries, or escalate to a full rebuild on root
//!   invalidators, failing closed on cycles or escaping paths.
//! - [`triage_failed_job`] delegates to [`kiln_ci_core::failure_triage::classify_gate_failure`]
//!   and exhaustively maps every [`kiln_ci_core::failure_triage::FailureClass`]
//!   and [`kiln_ci_core::failure_triage::RepairAction`] to a typed
//!   [`JobTriageAction`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_build_graph::{FullRebuildReason, SliceError, compute_affected_slice};
use kiln_ci_core::ci_scheduler::{
    AdmittedStepPlan, CapabilityTier, StepEffectKind, StepExecutionTracker, StepNode, StepPlan,
    admit_step_plan,
};
use kiln_ci_core::failure_triage::{
    FailureClass, GateFailureReceipt, MAX_AUTO_RETRIES, MAX_STDERR_EXCERPT_BYTES, RepairAction,
    RepairWorkSpec, RetryHistory, TriageError, classify_gate_failure,
};
use kiln_ci_core::mneme_recall::{
    EnrichedRepairDispatch, MAX_RECALL_RESULTS, MnemeRecallError, MnemeRepairMemoryEntry,
    build_recall_query, enrich_repair_dispatch, rank_repair_memories,
};
use kiln_ci_core::monorepo::{BuildGraph, ChangedFiles, GraphResult, blake3_framed_identity};
use kiln_types::{Alias, CandidateId, ContentId};

/// Domain separation tag for job-runner synthetic stack identities when no
/// explicit speculative stack identity was supplied by the binding.
const JOB_STACK_IDENTITY_DOMAIN: &str = "kiln.web.jobrunner.stack.v1";

/// Deterministic execution slice plan produced for a job run.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobSlicePlan {
    /// Only the exact transitive closure of affected targets must execute.
    Scoped {
        targets: BTreeSet<String>,
        slice_identity: ContentId,
    },
    /// A workspace-root invalidator forced every target in the graph to run.
    FullRebuild {
        reason: FullRebuildReason,
        slice_identity: ContentId,
    },
}

impl JobSlicePlan {
    /// Deterministic BLAKE3 identity of this slice calculation.
    #[must_use]
    pub fn slice_identity(&self) -> &ContentId {
        match self {
            Self::Scoped { slice_identity, .. } | Self::FullRebuild { slice_identity, .. } => {
                slice_identity
            }
        }
    }

    /// Whether a step/target identifier is admitted to execute under this plan.
    #[must_use]
    pub fn allows_target(&self, target_id: &str) -> bool {
        match self {
            Self::Scoped { targets, .. } => targets.contains(target_id),
            Self::FullRebuild { .. } => true,
        }
    }

    /// Fixed metadata key/value pairs describing this slice plan for step
    /// planning and observability.
    #[must_use]
    pub fn metadata_entries(&self) -> [(&'static str, String); 2] {
        let mode = match self {
            Self::Scoped { .. } => "scoped",
            Self::FullRebuild { .. } => "full_rebuild",
        };
        [
            ("KILN_SLICE_MODE", mode.to_owned()),
            (
                "KILN_SLICE_IDENTITY",
                self.slice_identity().as_str().to_owned(),
            ),
        ]
    }
}

/// Plan the exact affected execution slice for a job run from a validated
/// [`BuildGraph`] and repository-relative changed paths.
///
/// Fails closed if the graph has cycles, exceeds bounds, or if any changed
/// path is invalid or escapes the repository root.
pub fn plan_job_affected_slice<I, S>(
    graph: &BuildGraph,
    changed_paths: I,
) -> Result<JobSlicePlan, SliceError>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let slice = compute_affected_slice(graph, changed_paths)?;
    match slice.full_rebuild_reason {
        Some(reason) => Ok(JobSlicePlan::FullRebuild {
            reason,
            slice_identity: slice.slice_identity,
        }),
        None => Ok(JobSlicePlan::Scoped {
            targets: slice.targets,
            slice_identity: slice.slice_identity,
        }),
    }
}

/// Decide whether a step should execute given the active run binding's node
/// identifiers and an optional affected-slice plan.
#[must_use]
pub(crate) fn step_selected_for_execution<'a>(
    step_node_id: &str,
    binding_node_ids: impl IntoIterator<Item = &'a str>,
    slice_plan: Option<&JobSlicePlan>,
) -> bool {
    if !binding_node_ids.into_iter().any(|id| id == step_node_id) {
        return false;
    }
    match slice_plan {
        Some(plan) => plan.allows_target(step_node_id),
        None => true,
    }
}

/// Decide whether a configured worker [`Step`] should execute given the active
/// run binding's node identifiers and an optional affected-slice plan, matching
/// against `step.target_id` (or `step.node_id` when unset).
#[must_use]
pub(crate) fn step_selected_for_execution_with_target<'a>(
    step: &crate::jobrunner::exec::cfg::Step,
    binding_node_ids: impl IntoIterator<Item = &'a str>,
    slice_plan: Option<&JobSlicePlan>,
) -> bool {
    if !binding_node_ids.into_iter().any(|id| id == step.node_id) {
        return false;
    }
    let target = step.target_id.as_deref().unwrap_or(&step.node_id);
    step_selected_for_execution(target, [target], slice_plan)
}

/// Resolve an exact [`JobSlicePlan`] from explicit changed paths, CLI/env
/// changed paths (`KILN_CHANGED_PATHS`), or a base Git revision
/// (`KILN_BASE_REVISION`).
///
/// Preserves exact full-run fallback (`Ok(None)`) when neither changed paths nor
/// a base revision are supplied, when changed-file diffing falls back, or when
/// no `BuildGraph` is configured or discoverable. Fails closed on escaping
/// paths, invalid revisions, or cyclic build graphs.
pub(crate) fn resolve_job_slice_plan(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    context: &crate::jobrunner::exec::cfg::SourceContext,
    cli_changed_paths: &[String],
    cli_base_revision: Option<&str>,
) -> Result<Option<JobSlicePlan>, String> {
    let changed = resolve_changed_paths(profile, context, cli_changed_paths, cli_base_revision)?;
    let Some(changed_paths) = changed else {
        return Ok(None);
    };
    if let Some(graph) = &profile.build_graph {
        return plan_job_affected_slice(graph, &changed_paths)
            .map(Some)
            .map_err(|err| format!("affected slice planning failed: {err}"));
    }
    // Always validate repository-relative changed paths (failing closed on
    // parent escapes, absolute paths, or over-bound inputs) even when no
    // manifest graph is discovered.
    let root_check = plan_job_affected_slice(&BuildGraph::default(), &changed_paths)
        .map_err(|err| format!("affected slice planning failed: {err}"))?;
    if matches!(root_check, JobSlicePlan::FullRebuild { .. }) {
        return Ok(Some(root_check));
    }
    let Some(discovered) = discover_repo_build_graph(&profile.repository_path, &context.revision)
    else {
        return Ok(None);
    };
    plan_job_affected_slice(&discovered, &changed_paths)
        .map(Some)
        .map_err(|err| format!("affected slice planning failed: {err}"))
}

fn resolve_changed_paths(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    context: &crate::jobrunner::exec::cfg::SourceContext,
    cli_changed_paths: &[String],
    cli_base_revision: Option<&str>,
) -> Result<Option<Vec<String>>, String> {
    if !cli_changed_paths.is_empty() {
        return Ok(Some(cli_changed_paths.to_vec()));
    }
    if !profile.changed_paths.is_empty() {
        return Ok(Some(profile.changed_paths.clone()));
    }
    if let Some(raw) = crate::host::env_var("KILN_CHANGED_PATHS") {
        let parsed: Vec<String> = raw
            .split([',', '\n'])
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(str::to_owned)
            .collect();
        if !parsed.is_empty() {
            return Ok(Some(parsed));
        }
    }
    let base_revision = cli_base_revision
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            profile
                .base_revision
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .or_else(|| {
            crate::host::env_var("KILN_BASE_REVISION")
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        });
    let Some(base_rev) = base_revision else {
        return Ok(None);
    };
    if !crate::jobrunner::exec::cfg::hex(&base_rev, 20) || base_rev.bytes().all(|b| b == b'0') {
        return Err("worker base revision invalid".into());
    }
    match kiln_review_service::monorepo::changed_files_at(
        &profile.repository_path,
        Some(&base_rev),
        &context.revision,
    ) {
        ChangedFiles::Exact(paths) => Ok(Some(paths.into_iter().collect())),
        ChangedFiles::Fallback(_) => Ok(None),
    }
}

fn discover_repo_build_graph(
    repository_path: &std::path::Path,
    revision: &str,
) -> Option<BuildGraph> {
    let repository = git2::Repository::open(repository_path).ok()?;
    let tree = kiln_review_service::monorepo::manifest_tree(&repository, revision).ok()?;
    for facts in [
        kiln_build_graph::cargo_graph(&tree),
        kiln_build_graph::nix_graph(&tree),
    ] {
        if let GraphResult::Available(graph) = facts.result
            && !graph.packages.is_empty()
        {
            return Some(graph);
        }
    }
    None
}

/// Effective retry limit for a step, bounded by [`MAX_AUTO_RETRIES`].
#[must_use]
pub(crate) fn effective_step_retry_limit(step: &crate::jobrunner::exec::cfg::Step) -> u8 {
    if step.retry_limit > 0 {
        step.retry_limit.min(MAX_AUTO_RETRIES)
    } else {
        MAX_AUTO_RETRIES
    }
}

/// Admitted step schedule projected onto the selected slice and run binding.
#[derive(Debug)]
pub(crate) struct AdmittedStepSchedule {
    pub(crate) tracker: StepExecutionTracker,
    pub(crate) step_indices: BTreeMap<String, usize>,
    pub(crate) execution_order: Vec<String>,
    pub(crate) effective_deps: BTreeMap<String, Vec<String>>,
    pub(crate) skipped_steps: Vec<String>,
}

/// Admit the full step DAG via `kiln_ci_core::ci_scheduler::admit_step_plan`
/// (enforcing acyclicity, valid dependencies, and capability isolation), then
/// project the selected steps into an executable [`AdmittedStepSchedule`].
///
/// Returns `Ok(None)` when all steps were cleanly skipped by `slice_plan`.
pub(crate) fn build_admitted_step_tracker(
    profile: &crate::jobrunner::exec::cfg::WorkerProfile,
    binding: &crate::jobrunner::rpc::http::RunBinding,
    slice_plan: Option<&JobSlicePlan>,
) -> Result<Option<AdmittedStepSchedule>, String> {
    let candidate_raw = if binding.id.trim().is_empty() {
        "job-run"
    } else {
        binding.id.as_str()
    };
    let candidate_id = CandidateId::new(candidate_raw)
        .or_else(|_| CandidateId::new("job-run"))
        .map_err(|err| format!("step plan candidate invalid: {}", err.message))?;
    let capability_tier = if binding.is_untrusted() {
        CapabilityTier::UntrustedTryOrFork
    } else {
        CapabilityTier::TrustedCanonical
    };

    let mut all_nodes = Vec::with_capacity(profile.steps.len());
    let mut step_indices = BTreeMap::new();
    for (idx, step) in profile.steps.iter().enumerate() {
        let id = Alias::new(step.node_id.clone())
            .map_err(|err| format!("step node id invalid: {}", err.message))?;
        let kind = Alias::new("jobrunner-step")
            .map_err(|err| format!("step kind invalid: {}", err.message))?;
        let mut deps = Vec::with_capacity(step.depends_on.len());
        for dep in &step.depends_on {
            let dep_alias = Alias::new(dep.clone())
                .map_err(|err| format!("step dependency id invalid: {}", err.message))?;
            deps.push(dep_alias);
        }
        all_nodes.push(StepNode {
            id,
            kind,
            effect: step.effect.unwrap_or(StepEffectKind::Build),
            depends_on: deps,
            inputs: Vec::new(),
            outputs: Vec::new(),
            retry_limit: effective_step_retry_limit(step),
        });
        step_indices.insert(step.node_id.clone(), idx);
    }

    let full_plan = StepPlan {
        candidate_id: candidate_id.clone(),
        capability_tier,
        steps: all_nodes,
    };
    let full_admitted: AdmittedStepPlan = admit_step_plan(&full_plan, None)
        .map_err(|err| format!("step plan admission failed ({}): {}", err.code, err.message))?;

    let binding_ids: Vec<&str> = binding.nodes.iter().map(|node| node.id.as_str()).collect();
    let selected_ids: BTreeSet<String> = profile
        .steps
        .iter()
        .filter(|step| {
            step_selected_for_execution_with_target(step, binding_ids.iter().copied(), slice_plan)
        })
        .map(|step| step.node_id.clone())
        .collect();
    let skipped_steps: Vec<String> = profile
        .steps
        .iter()
        .filter(|step| !selected_ids.contains(&step.node_id))
        .map(|step| step.node_id.clone())
        .collect();

    if selected_ids.is_empty() {
        return Ok(None);
    }

    // Propagate selected transitive ancestors so skipping an unaffected intermediate
    // dependency never strands a downstream selected step or loses ordering.
    let mut selected_ancestors: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for alias in full_admitted.topological_order() {
        let id = alias.as_str();
        let mut effective = BTreeSet::new();
        if let Some(node) = full_admitted.step(alias) {
            for dep in &node.depends_on {
                let dep_str = dep.as_str();
                if selected_ids.contains(dep_str) {
                    effective.insert(dep_str.to_owned());
                } else if let Some(inherited) = selected_ancestors.get(dep_str) {
                    effective.extend(inherited.iter().cloned());
                }
            }
        }
        selected_ancestors.insert(id.to_owned(), effective);
    }

    let mut selected_nodes = Vec::with_capacity(selected_ids.len());
    let mut effective_deps = BTreeMap::new();
    for step in &profile.steps {
        if !selected_ids.contains(&step.node_id) {
            continue;
        }
        let id = Alias::new(step.node_id.clone())
            .map_err(|err| format!("selected step id invalid: {}", err.message))?;
        let kind = Alias::new("jobrunner-step")
            .map_err(|err| format!("selected step kind invalid: {}", err.message))?;
        let dep_names: Vec<String> = selected_ancestors
            .get(&step.node_id)
            .into_iter()
            .flat_map(|set| set.iter())
            .cloned()
            .collect();
        let deps = dep_names
            .iter()
            .map(|dep| {
                Alias::new(dep.clone())
                    .map_err(|err| format!("selected step dep invalid: {}", err.message))
            })
            .collect::<Result<Vec<_>, _>>()?;
        effective_deps.insert(step.node_id.clone(), dep_names);
        selected_nodes.push(StepNode {
            id,
            kind,
            effect: step.effect.unwrap_or(StepEffectKind::Build),
            depends_on: deps,
            inputs: Vec::new(),
            outputs: Vec::new(),
            retry_limit: effective_step_retry_limit(step),
        });
    }

    let selected_plan = StepPlan {
        candidate_id,
        capability_tier,
        steps: selected_nodes,
    };
    let admitted_selected = admit_step_plan(&selected_plan, None).map_err(|err| {
        format!(
            "selected step plan admission failed ({}): {}",
            err.code, err.message
        )
    })?;
    let execution_order = admitted_selected
        .topological_order()
        .iter()
        .map(|alias| alias.as_str().to_owned())
        .collect();
    Ok(Some(AdmittedStepSchedule {
        tracker: StepExecutionTracker::from_plan(admitted_selected),
        step_indices,
        execution_order,
        effective_deps,
        skipped_steps,
    }))
}

/// Exhaustive autonomous action selected when a job step fails.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum JobTriageAction {
    /// Transient failure within retry budget: automatically retry the job.
    AutoRetry {
        attempt_number: u8,
        spec: RepairWorkSpec,
    },
    /// Base moved or merge conflict detected: rebase and re-speculate.
    AutoRebase { spec: RepairWorkSpec },
    /// Deterministic regression, tooling issue, or exhausted OOM: dispatch a
    /// scoped repair agent with the exact reproducer.
    DispatchRepairWork(RepairWorkSpec),
    /// Retry budget exhausted on an infrastructure flake: escalate to operator.
    Escalate {
        reason: String,
        spec: RepairWorkSpec,
    },
}

impl JobTriageAction {
    const fn label_and_spec(&self) -> (&'static str, &RepairWorkSpec) {
        match self {
            Self::AutoRetry { spec, .. } => ("auto_retry", spec),
            Self::AutoRebase { spec } => ("auto_rebase", spec),
            Self::DispatchRepairWork(spec) => ("dispatch_repair_work", spec),
            Self::Escalate { spec, .. } => ("escalate", spec),
        }
    }

    /// Fixed worker-owned classification tag suitable for safe diagnostics.
    #[must_use]
    pub const fn kind_label(&self) -> &'static str {
        self.label_and_spec().0
    }

    /// Underlying deterministic [`RepairWorkSpec`] produced by failure triage.
    #[must_use]
    pub const fn spec(&self) -> &RepairWorkSpec {
        self.label_and_spec().1
    }
}

/// Classify a failed CI job step and map every [`FailureClass`] exhaustively
/// to a typed [`JobTriageAction`].
pub fn triage_failed_job(
    receipt: &GateFailureReceipt,
    stderr: &str,
    retry_history: &RetryHistory,
) -> Result<JobTriageAction, TriageError> {
    let spec = classify_gate_failure(receipt, stderr, retry_history)?;
    let action = match spec.failure_class {
        FailureClass::StaleBase => JobTriageAction::AutoRebase { spec },
        FailureClass::InfraFlake | FailureClass::TimeoutOrOom => match &spec.action {
            RepairAction::AutoRetry { attempt_number } => JobTriageAction::AutoRetry {
                attempt_number: *attempt_number,
                spec,
            },
            RepairAction::RebaseAndRespeculate => JobTriageAction::AutoRebase { spec },
            RepairAction::DispatchAgent { .. } => JobTriageAction::DispatchRepairWork(spec),
            RepairAction::EscalateToOperator { reason } => JobTriageAction::Escalate {
                reason: reason.clone(),
                spec,
            },
        },
        FailureClass::DeterministicRegression | FailureClass::ToolingMisconfig => {
            JobTriageAction::DispatchRepairWork(spec)
        }
    };
    Ok(action)
}

/// Fail-closed error returned by [`triage_failed_job_with_mneme`] when either
/// gate failure triage or Mneme institutional-memory recall rejects the input.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnrichedTriageError {
    Triage(TriageError),
    MnemeRecall(MnemeRecallError),
}

impl fmt::Display for EnrichedTriageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Triage(err) => write!(f, "failure triage rejected: {err}"),
            Self::MnemeRecall(err) => write!(f, "mneme recall rejected: {err}"),
        }
    }
}

impl std::error::Error for EnrichedTriageError {}

/// Exhaustive autonomous action selected when a job step fails, with
/// `DispatchRepairWork` automatically enriched by bounded Mneme recall
/// precedents and a deterministic BLAKE3 `dispatch_digest`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EnrichedJobTriageAction {
    /// Transient failure within retry budget: automatically retry the job.
    AutoRetry {
        attempt_number: u8,
        spec: RepairWorkSpec,
    },
    /// Base moved or merge conflict detected: rebase and re-speculate.
    AutoRebase { spec: RepairWorkSpec },
    /// Deterministic regression, tooling issue, or exhausted OOM: dispatch a
    /// scoped repair agent enriched with ranked Mneme precedents and digest.
    DispatchEnrichedRepair(EnrichedRepairDispatch),
    /// Retry budget exhausted on an infrastructure flake: escalate to operator.
    Escalate {
        reason: String,
        spec: RepairWorkSpec,
    },
}

impl EnrichedJobTriageAction {
    /// Fixed worker-owned classification tag suitable for safe diagnostics.
    #[must_use]
    pub const fn kind_label(&self) -> &'static str {
        match self {
            Self::AutoRetry { .. } => "auto_retry",
            Self::AutoRebase { .. } => "auto_rebase",
            Self::DispatchEnrichedRepair(_) => "dispatch_enriched_repair",
            Self::Escalate { .. } => "escalate",
        }
    }

    /// Underlying deterministic [`RepairWorkSpec`] produced by failure triage.
    #[must_use]
    pub const fn spec(&self) -> &RepairWorkSpec {
        match self {
            Self::AutoRetry { spec, .. }
            | Self::AutoRebase { spec }
            | Self::Escalate { spec, .. } => spec,
            Self::DispatchEnrichedRepair(dispatch) => &dispatch.work_spec,
        }
    }
}

/// Classify a failed CI job step and, when repair work is dispatched,
/// automatically build the Mneme recall query, rank historical repair
/// memories, and bind the resulting [`EnrichedRepairDispatch`] with its
/// deterministic BLAKE3 `dispatch_digest`.
///
/// Fails closed if triage rejects the receipt/stderr or if any supplied
/// [`MnemeRepairMemoryEntry`] fails digest/bounds validation.
pub fn triage_failed_job_with_mneme(
    receipt: &GateFailureReceipt,
    stderr: &str,
    retry_history: &RetryHistory,
    memories: &[MnemeRepairMemoryEntry],
) -> Result<EnrichedJobTriageAction, EnrichedTriageError> {
    let action =
        triage_failed_job(receipt, stderr, retry_history).map_err(EnrichedTriageError::Triage)?;
    match action {
        JobTriageAction::AutoRetry {
            attempt_number,
            spec,
        } => Ok(EnrichedJobTriageAction::AutoRetry {
            attempt_number,
            spec,
        }),
        JobTriageAction::AutoRebase { spec } => Ok(EnrichedJobTriageAction::AutoRebase { spec }),
        JobTriageAction::Escalate { reason, spec } => {
            Ok(EnrichedJobTriageAction::Escalate { reason, spec })
        }
        JobTriageAction::DispatchRepairWork(spec) => {
            let query =
                build_recall_query(&spec, stderr).map_err(EnrichedTriageError::MnemeRecall)?;
            let _ranked = rank_repair_memories(&query, memories, MAX_RECALL_RESULTS)
                .map_err(EnrichedTriageError::MnemeRecall)?;
            let enriched = enrich_repair_dispatch(&spec, stderr, memories, MAX_RECALL_RESULTS)
                .map_err(EnrichedTriageError::MnemeRecall)?;
            Ok(EnrichedJobTriageAction::DispatchEnrichedRepair(enriched))
        }
    }
}

/// Bounded UTF-8 stderr collector capped at [`MAX_STDERR_EXCERPT_BYTES`] for
/// live job step failure triage without unbounded memory growth.
#[derive(Clone, Debug, Default)]
pub(crate) struct BoundedStderrExcerpt {
    bytes: Vec<u8>,
}

impl BoundedStderrExcerpt {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub(crate) fn push_bytes(&mut self, chunk: &[u8]) {
        let remaining = MAX_STDERR_EXCERPT_BYTES.saturating_sub(self.bytes.len());
        if remaining == 0 {
            return;
        }
        let take = chunk.len().min(remaining);
        if let Some(slice) = chunk.get(..take) {
            self.bytes.extend_from_slice(slice);
        }
    }

    #[must_use]
    pub(crate) fn to_lossy_bounded_string(&self) -> String {
        let lossy = String::from_utf8_lossy(&self.bytes);
        if lossy.len() <= MAX_STDERR_EXCERPT_BYTES {
            return lossy.into_owned();
        }
        let mut end = MAX_STDERR_EXCERPT_BYTES;
        while end > 0 && !lossy.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        lossy.get(..end).unwrap_or_default().to_owned()
    }
}

/// Derive the deterministic BLAKE3 stack identity for a job step.
#[must_use]
pub(crate) fn job_step_stack_identity(
    binding: &crate::jobrunner::rpc::http::RunBinding,
    step_node_id: &str,
    slice_plan: Option<&JobSlicePlan>,
) -> ContentId {
    match slice_plan {
        Some(plan) => plan.slice_identity().clone(),
        None => blake3_framed_identity(
            JOB_STACK_IDENTITY_DOMAIN,
            &[
                ("run_id", binding.id.as_bytes()),
                ("source_revision", binding.source_revision.as_bytes()),
                ("canonical_tree", binding.canonical_tree.as_bytes()),
                ("node_id", step_node_id.as_bytes()),
            ],
        ),
    }
}

/// Construct a [`GateFailureReceipt`] from live job-runner step execution facts
/// and classify it through [`triage_failed_job_with_mneme`].
pub(crate) fn triage_step_failure_with_mneme(
    binding: &crate::jobrunner::rpc::http::RunBinding,
    step: &crate::worker::Step,
    exit_code: i32,
    stderr_excerpt: &BoundedStderrExcerpt,
    stack_identity: &ContentId,
    retry_history: &RetryHistory,
    memories: &[MnemeRepairMemoryEntry],
) -> Result<EnrichedJobTriageAction, EnrichedTriageError> {
    let candidate_raw = if binding.id.trim().is_empty() {
        "job-run"
    } else {
        binding.id.as_str()
    };
    let candidate_id = CandidateId::new(candidate_raw)
        .or_else(|_| CandidateId::new("job-run"))
        .map_err(|_| EnrichedTriageError::Triage(TriageError::EmptyGateId))?;
    let target_unit = step
        .target_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            binding
                .project_root
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or(step.node_id.as_str())
        .to_owned();
    let program = step.program.to_string_lossy();
    let command = if step.argv.is_empty() {
        program.into_owned()
    } else {
        format!("{program} {}", step.argv.join(" "))
    };
    let receipt = GateFailureReceipt {
        candidate_id,
        stack_identity: stack_identity.clone(),
        gate_id: step.node_id.clone(),
        target_unit,
        exit_code: Some(exit_code),
        timed_out: exit_code == 124,
        oom_killed: exit_code == 137,
        base_moved: false,
        command,
    };
    let stderr_text = stderr_excerpt.to_lossy_bounded_string();
    triage_failed_job_with_mneme(&receipt, &stderr_text, retry_history, memories)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_build_graph::PathRejectionReason;
    use kiln_ci_core::monorepo::{BuildGraph, Package};

    fn sample_graph() -> BuildGraph {
        BuildGraph {
            packages: vec![
                Package {
                    id: "crate-core".into(),
                    dir: "crates/core".into(),
                },
                Package {
                    id: "crate-web".into(),
                    dir: "crates/web".into(),
                },
                Package {
                    id: "crate-cli".into(),
                    dir: "crates/cli".into(),
                },
            ],
            edges: vec![("crates/web".into(), "crates/core".into())],
            roots_touching_all: vec!["Cargo.toml".into(), "Cargo.lock".into()],
        }
    }

    fn sample_receipt(command: &str) -> Result<GateFailureReceipt, String> {
        let candidate_id =
            CandidateId::new("cand-101").map_err(|err| format!("valid candidate id: {err:?}"))?;
        let stack_identity = blake3_framed_identity("test.stack.v1", &[("k", b"v")]);
        Ok(GateFailureReceipt {
            candidate_id,
            stack_identity,
            gate_id: "cargo-test".into(),
            target_unit: "crates/kiln-web-service".into(),
            exit_code: Some(1),
            timed_out: false,
            oom_killed: false,
            base_moved: false,
            command: command.into(),
        })
    }

    #[test]
    fn affected_slice_narrows_to_transitive_dependents() -> Result<(), String> {
        let graph = sample_graph();
        let plan = plan_job_affected_slice(&graph, ["crates/core/src/lib.rs"])
            .map_err(|err| format!("valid scoped slice: {err}"))?;
        match &plan {
            JobSlicePlan::Scoped {
                targets,
                slice_identity,
            } => {
                assert!(targets.contains("crate-core"));
                assert!(targets.contains("crate-web"));
                assert!(!targets.contains("crate-cli"));
                assert_eq!(slice_identity.as_str().len(), 64);
            }
            JobSlicePlan::FullRebuild { reason, .. } => {
                return Err(format!("expected Scoped plan, got FullRebuild({reason})"));
            }
        }
        let nodes = ["crate-core", "crate-web", "crate-cli"];
        assert!(step_selected_for_execution(
            "crate-core",
            nodes,
            Some(&plan)
        ));
        assert!(step_selected_for_execution("crate-web", nodes, Some(&plan)));
        assert!(!step_selected_for_execution(
            "crate-cli",
            nodes,
            Some(&plan)
        ));
        assert!(step_selected_for_execution("crate-cli", nodes, None));
        Ok(())
    }

    #[test]
    fn root_file_change_triggers_full_rebuild() -> Result<(), String> {
        let graph = sample_graph();
        let plan = plan_job_affected_slice(&graph, ["Cargo.lock"])
            .map_err(|err| format!("full rebuild plan: {err}"))?;
        match &plan {
            JobSlicePlan::FullRebuild {
                reason: FullRebuildReason::WorkspaceRootInvalidator { path },
                slice_identity,
            } => {
                assert_eq!(path, "Cargo.lock");
                assert_eq!(slice_identity.as_str().len(), 64);
            }
            JobSlicePlan::Scoped { targets, .. } => {
                return Err(format!("expected FullRebuild, got Scoped({targets:?})"));
            }
        }
        assert!(plan.allows_target("crate-cli"));
        assert_eq!(
            plan.metadata_entries()[0],
            ("KILN_SLICE_MODE", "full_rebuild".into())
        );
        Ok(())
    }

    #[test]
    fn affected_slice_fails_closed_on_parent_escape_and_cycles() {
        let graph = sample_graph();
        let err = plan_job_affected_slice(&graph, ["../outside/secret.rs"]);
        assert_eq!(
            err,
            Err(SliceError::InvalidPath {
                path: "../outside/secret.rs".into(),
                reason: PathRejectionReason::ParentEscape,
            })
        );

        let cyclic = BuildGraph {
            packages: vec![
                Package {
                    id: "a".into(),
                    dir: "crates/a".into(),
                },
                Package {
                    id: "b".into(),
                    dir: "crates/b".into(),
                },
            ],
            edges: vec![
                ("crates/a".into(), "crates/b".into()),
                ("crates/b".into(), "crates/a".into()),
            ],
            roots_touching_all: vec![],
        };
        let cycle_err = plan_job_affected_slice(&cyclic, ["crates/a/src/lib.rs"]);
        assert!(matches!(cycle_err, Err(SliceError::CycleDetected { .. })));
    }

    #[test]
    fn triage_maps_infra_flake_retry_and_budget_escalation() -> Result<(), String> {
        let receipt = sample_receipt("cargo test -p kiln-web-service")?;
        let retryable = RetryHistory {
            prior_attempts: 0,
            max_auto_retries: 2,
            previously_passed_on_same_snapshot: false,
        };
        let action = triage_failed_job(&receipt, "error: 503 Service Unavailable", &retryable)
            .map_err(|err| format!("infra flake within budget: {err}"))?;
        match action {
            JobTriageAction::AutoRetry {
                attempt_number,
                spec,
            } => {
                assert_eq!(attempt_number, 1);
                assert_eq!(spec.failure_class, FailureClass::InfraFlake);
            }
            other => return Err(format!("expected AutoRetry, got {other:?}")),
        }

        let exhausted = RetryHistory {
            prior_attempts: 2,
            max_auto_retries: 2,
            previously_passed_on_same_snapshot: false,
        };
        let escalated = triage_failed_job(&receipt, "error: connection reset by peer", &exhausted)
            .map_err(|err| format!("infra flake over budget: {err}"))?;
        match escalated {
            JobTriageAction::Escalate { reason, spec } => {
                assert_eq!(spec.failure_class, FailureClass::InfraFlake);
                assert!(reason.contains("exhausted"));
            }
            other => return Err(format!("expected Escalate, got {other:?}")),
        }
        Ok(())
    }

    #[test]
    fn triage_maps_stale_base_rebase_and_deterministic_regression_repair() -> Result<(), String> {
        let mut stale_receipt = sample_receipt("cargo test -p kiln-web-service")?;
        stale_receipt.base_moved = true;
        let rebase = triage_failed_job(&stale_receipt, "", &RetryHistory::default())
            .map_err(|err| format!("stale base should rebase: {err}"))?;
        match rebase {
            JobTriageAction::AutoRebase { spec } => {
                assert_eq!(spec.failure_class, FailureClass::StaleBase);
            }
            other => return Err(format!("expected AutoRebase, got {other:?}")),
        }

        let reg_receipt = sample_receipt("cargo test -p kiln-web-service jobrunner")?;
        let repair = triage_failed_job(
            &reg_receipt,
            "assertion `left == right` failed: left: 1, right: 2",
            &RetryHistory::default(),
        )
        .map_err(|err| format!("deterministic regression should dispatch repair: {err}"))?;
        match repair {
            JobTriageAction::DispatchRepairWork(spec) => {
                assert_eq!(spec.failure_class, FailureClass::DeterministicRegression);
                assert_eq!(spec.claim_unit, "crates/kiln-web-service");
                assert_eq!(
                    spec.reproducer_command,
                    "cargo test -p kiln-web-service jobrunner"
                );
            }
            other => return Err(format!("expected DispatchRepairWork, got {other:?}")),
        }
        Ok(())
    }

    #[test]
    fn triage_maps_tooling_misconfig_and_timeout_oom_and_rejects_oversized_stderr()
    -> Result<(), String> {
        let receipt = sample_receipt("cargo clippy --all-targets")?;
        let tooling = triage_failed_job(
            &receipt,
            "bash: cargo-nextest: command not found",
            &RetryHistory::default(),
        )
        .map_err(|err| format!("tooling misconfig should dispatch repair: {err}"))?;
        match tooling {
            JobTriageAction::DispatchRepairWork(spec) => {
                assert_eq!(spec.failure_class, FailureClass::ToolingMisconfig);
            }
            other => return Err(format!("expected DispatchRepairWork, got {other:?}")),
        }

        let mut timeout_receipt = sample_receipt("cargo test")?;
        timeout_receipt.timed_out = true;
        let timeout_retry = triage_failed_job(
            &timeout_receipt,
            "deadline exceeded",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 1,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|err| format!("timeout within budget should retry: {err}"))?;
        assert!(matches!(
            timeout_retry,
            JobTriageAction::AutoRetry {
                attempt_number: 1,
                ..
            }
        ));

        let mut oom_receipt = sample_receipt("cargo test")?;
        oom_receipt.oom_killed = true;
        let oom_repair = triage_failed_job(
            &oom_receipt,
            "oom-killer invoked",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
        )
        .map_err(|err| format!("oom should dispatch repair: {err}"))?;
        assert!(matches!(oom_repair, JobTriageAction::DispatchRepairWork(_)));

        let oversized = "x".repeat(MAX_STDERR_EXCERPT_BYTES + 1);
        let err = triage_failed_job(&receipt, &oversized, &RetryHistory::default());
        assert_eq!(
            err,
            Err(TriageError::StderrExcerptTooLarge {
                len: MAX_STDERR_EXCERPT_BYTES + 1,
                max: MAX_STDERR_EXCERPT_BYTES,
            })
        );
        Ok(())
    }

    #[test]
    fn bounded_stderr_excerpt_caps_bytes() {
        let mut excerpt = BoundedStderrExcerpt::new();
        let big = vec![b'a'; MAX_STDERR_EXCERPT_BYTES + 1024];
        excerpt.push_bytes(&big);
        assert_eq!(
            excerpt.to_lossy_bounded_string().len(),
            MAX_STDERR_EXCERPT_BYTES
        );
    }

    #[test]
    fn triage_with_mneme_attaches_exact_signature_precedent_and_dispatch_digest()
    -> Result<(), String> {
        let receipt = sample_receipt("cargo test -p kiln-web-service jobrunner")?;
        let stderr = "assertion `left == right` failed: left: 1, right: 2";

        // Derive the exact failure signature for this regression so we can seed a matching memory.
        let base_action = triage_failed_job(&receipt, stderr, &RetryHistory::default())
            .map_err(|err| format!("base triage: {err}"))?;
        let base_spec = base_action.spec();
        let query = build_recall_query(base_spec, stderr)
            .map_err(|err| format!("build recall query: {err}"))?;

        let exact_memory = MnemeRepairMemoryEntry {
            memory_id: "11".repeat(32),
            failure_class: FailureClass::DeterministicRegression,
            failure_signature_blake3: query.failure_signature_blake3.clone(),
            claim_unit: "crates/kiln-web-service".to_owned(),
            winning_commit_sha: "abcdef0123456789abcdef0123456789abcdef01".to_owned(),
            fix_summary: "Fixed off-by-one assertion in jobrunner slice planner".to_owned(),
            confidence_bps: 9_200,
            verified_by_chaos: true,
        };
        let same_unit_memory = MnemeRepairMemoryEntry {
            memory_id: "22".repeat(32),
            failure_class: FailureClass::DeterministicRegression,
            failure_signature_blake3: "aa".repeat(32),
            claim_unit: "crates/kiln-web-service".to_owned(),
            winning_commit_sha: "0123456789abcdef0123456789abcdef01234567".to_owned(),
            fix_summary: "General jobrunner regression fix".to_owned(),
            confidence_bps: 7_000,
            verified_by_chaos: false,
        };

        let enriched = triage_failed_job_with_mneme(
            &receipt,
            stderr,
            &RetryHistory::default(),
            &[same_unit_memory, exact_memory],
        )
        .map_err(|err| format!("enriched triage: {err}"))?;

        assert_eq!(enriched.kind_label(), "dispatch_enriched_repair");
        match enriched {
            EnrichedJobTriageAction::DispatchEnrichedRepair(dispatch) => {
                assert_eq!(
                    dispatch.recall_query.failure_signature_blake3,
                    query.failure_signature_blake3
                );
                assert_eq!(dispatch.dispatch_digest.as_str().len(), 64);
                assert_eq!(dispatch.recalled_precedents.len(), 2);
                let top = dispatch
                    .recalled_precedents
                    .first()
                    .ok_or_else(|| "expected top recalled precedent".to_owned())?;
                assert_eq!(top.entry.memory_id, "11".repeat(32));
                assert_eq!(
                    top.match_kind,
                    kiln_ci_core::mneme_recall::RecallMatchKind::ExactSignature
                );
            }
            other => {
                return Err(format!("expected DispatchEnrichedRepair, got {other:?}"));
            }
        }
        Ok(())
    }

    #[test]
    fn triage_with_mneme_handles_empty_memories_and_rejects_invalid_memories_fail_closed()
    -> Result<(), String> {
        let receipt = sample_receipt("cargo test -p kiln-web-service jobrunner")?;
        let stderr = "assertion `left == right` failed: left: 1, right: 2";

        // Empty memories still emit a valid enriched dispatch with zero precedents and a BLAKE3 digest.
        let empty = triage_failed_job_with_mneme(&receipt, stderr, &RetryHistory::default(), &[])
            .map_err(|err| format!("empty memories should succeed: {err}"))?;
        match empty {
            EnrichedJobTriageAction::DispatchEnrichedRepair(dispatch) => {
                assert!(dispatch.recalled_precedents.is_empty());
                assert_eq!(dispatch.dispatch_digest.as_str().len(), 64);
            }
            other => {
                return Err(format!("expected DispatchEnrichedRepair, got {other:?}"));
            }
        }

        // Invalid memory digest fails closed with EnrichedTriageError::MnemeRecall.
        let malformed_memory = MnemeRepairMemoryEntry {
            memory_id: "not-a-valid-blake3-hex".to_owned(),
            failure_class: FailureClass::DeterministicRegression,
            failure_signature_blake3: "aa".repeat(32),
            claim_unit: "crates/kiln-web-service".to_owned(),
            winning_commit_sha: "abcdef0123456789".to_owned(),
            fix_summary: "Bad memory".to_owned(),
            confidence_bps: 5_000,
            verified_by_chaos: false,
        };
        let err = triage_failed_job_with_mneme(
            &receipt,
            stderr,
            &RetryHistory::default(),
            &[malformed_memory],
        );
        assert_eq!(
            err,
            Err(EnrichedTriageError::MnemeRecall(
                MnemeRecallError::InvalidMemoryId {
                    index: 0,
                    memory_id: "not-a-valid-blake3-hex".to_owned(),
                }
            ))
        );

        // Non-dispatch actions (AutoRetry) pass through without requiring Mneme recall.
        let retry_action = triage_failed_job_with_mneme(
            &receipt,
            "error: 503 Service Unavailable",
            &RetryHistory {
                prior_attempts: 0,
                max_auto_retries: 2,
                previously_passed_on_same_snapshot: false,
            },
            &[],
        )
        .map_err(|e| format!("auto retry pass-through: {e}"))?;
        assert!(matches!(
            retry_action,
            EnrichedJobTriageAction::AutoRetry {
                attempt_number: 1,
                ..
            }
        ));
        Ok(())
    }
}
