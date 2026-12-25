//! Admitted typed step DAG plans, explicit cancellation, and
//! attempt-lineage-preserving retries for Buildbot-parity build factories.

use alloc::collections::{BTreeMap, BTreeSet, VecDeque};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use super::{
    CapabilityTier, ForceParamSchema, ForceParamSpec, ForceParamType, MAX_PARAM_STRING_BYTES,
    validate_param_name,
};
use crate::types::{
    Alias, AttemptId, CandidateId, ContentId, CoreResult, Diagnostic, encode_framed_parts,
};

/// Maximum number of steps in an admitted step DAG plan.
pub const MAX_STEP_NODES: usize = 128;
/// Maximum number of dependency edges in an admitted step DAG plan.
pub const MAX_STEP_EDGES: usize = 512;
/// Maximum number of typed inputs or outputs per step node.
pub const MAX_STEP_PROPERTIES: usize = 32;

const STEP_PLAN_DOMAIN_V1: &[u8] = b"kiln.ci.sched.step_plan.v1";

/// Effect class of one step node in a [`StepPlan`].
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepEffectKind {
    ReadOnly,
    Build,
    Test,
    CachePublish,
    ProductionDeploy,
    SecretAccess,
}

impl StepEffectKind {
    /// Canonical snake_case label for this step effect class.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ReadOnly => "read_only",
            Self::Build => "build",
            Self::Test => "test",
            Self::CachePublish => "cache_publish",
            Self::ProductionDeploy => "production_deploy",
            Self::SecretAccess => "secret_access",
        }
    }
}

/// Classify a step node into its Molten job-DAG stage kind.
#[must_use]
pub const fn molten_stage_kind(
    depends_on_len: usize,
    effect: StepEffectKind,
    has_dependents: bool,
) -> &'static str {
    if depends_on_len == 0 {
        "source"
    } else if !has_dependents {
        "materialize"
    } else if depends_on_len > 1 {
        "reduce"
    } else if matches!(effect, StepEffectKind::Test) {
        "filter"
    } else {
        "map"
    }
}

/// Map a Molten job-DAG stage kind label to its built-in operator name.
#[must_use]
pub const fn molten_builtin_op_for_kind(kind: &str) -> &'static str {
    match kind.as_bytes() {
        b"source" => "source",
        b"materialize" => "materialize",
        b"filter" => "keep-all",
        b"reduce" => "concat-lists",
        _ => "identity",
    }
}

/// Compute the deterministic smallest-index-first Kahn topological ordering over `0..node_count`.
#[must_use]
pub fn topological_order_kahn(edges: &[(u64, u64)], node_count: u64) -> Option<Vec<u64>> {
    let count = usize::try_from(node_count).ok()?;
    let mut indegree = vec![0_usize; count];
    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); count];

    for &(from, to) in edges {
        let from_idx = usize::try_from(from).ok()?;
        let to_idx = usize::try_from(to).ok()?;
        if from_idx >= count || to_idx >= count {
            return None;
        }
        let deg = indegree.get_mut(to_idx)?;
        *deg = deg.checked_add(1)?;
        outgoing.get_mut(from_idx)?.push(to_idx);
    }

    let mut ready = BTreeSet::new();
    for (idx, &deg) in indegree.iter().enumerate() {
        if deg == 0 {
            ready.insert(idx);
        }
    }

    let mut order = Vec::with_capacity(count);
    while let Some(next_idx) = ready.pop_first() {
        let next_u64 = u64::try_from(next_idx).ok()?;
        order.push(next_u64);
        if let Some(neighbors) = outgoing.get(next_idx) {
            for &target in neighbors {
                let deg = indegree.get_mut(target)?;
                *deg = deg.checked_sub(1)?;
                if *deg == 0 {
                    ready.insert(target);
                }
            }
        }
    }

    if order.len() == count {
        Some(order)
    } else {
        None
    }
}

/// Verify that `order` is a valid topological ordering of `edges` over `0..node_count`.
#[must_use]
pub fn is_topological_order_kahn(edges: &[(u64, u64)], node_count: u64, order: &[u64]) -> bool {
    let Ok(count) = usize::try_from(node_count) else {
        return false;
    };
    if order.len() != count {
        return false;
    }
    let mut positions = vec![None; count];
    for (pos, &node) in order.iter().enumerate() {
        let Ok(idx) = usize::try_from(node) else {
            return false;
        };
        let Some(slot) = positions.get_mut(idx) else {
            return false;
        };
        if slot.is_some() {
            return false;
        }
        *slot = Some(pos);
    }
    edges.iter().all(|&(from, to)| {
        let Ok(from_idx) = usize::try_from(from) else {
            return false;
        };
        let Ok(to_idx) = usize::try_from(to) else {
            return false;
        };
        match (
            positions.get(from_idx).and_then(|entry| *entry),
            positions.get(to_idx).and_then(|entry| *entry),
        ) {
            (Some(from_pos), Some(to_pos)) => from_pos < to_pos,
            _ => false,
        }
    })
}

/// Verify that `tier` is authorized to execute `effect` before step admission.
pub fn admit_step_capability(tier: CapabilityTier, effect: StepEffectKind) -> CoreResult<()> {
    match (tier, effect) {
        (
            CapabilityTier::TrustedCanonical,
            StepEffectKind::ReadOnly
            | StepEffectKind::Build
            | StepEffectKind::Test
            | StepEffectKind::CachePublish
            | StepEffectKind::ProductionDeploy
            | StepEffectKind::SecretAccess,
        )
        | (
            CapabilityTier::UntrustedTryOrFork,
            StepEffectKind::ReadOnly | StepEffectKind::Build | StepEffectKind::Test,
        ) => Ok(()),
        (CapabilityTier::UntrustedTryOrFork, StepEffectKind::CachePublish) => Err(Diagnostic::new(
            "try_fork_publish_denied",
            "step.effect",
            "try and untrusted fork runs cannot obtain cache publish credentials",
        )),
        (CapabilityTier::UntrustedTryOrFork, StepEffectKind::ProductionDeploy) => {
            Err(Diagnostic::new(
                "try_fork_production_effect_denied",
                "step.effect",
                "try and untrusted fork runs cannot authorize production deploy effects",
            ))
        }
        (CapabilityTier::UntrustedTryOrFork, StepEffectKind::SecretAccess) => Err(Diagnostic::new(
            "try_fork_secret_access_denied",
            "step.effect",
            "try and untrusted fork runs cannot access repository secrets",
        )),
    }
}

/// Static type of a declared step input or output property.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepPropertyType {
    Bool,
    Int,
    Text,
    ContentDigest,
    StorePath,
}

impl StepPropertyType {
    #[must_use]
    pub const fn matches_force_type(self, force_type: &ForceParamType) -> bool {
        match (self, force_type) {
            (Self::Bool, ForceParamType::Bool)
            | (Self::Int, ForceParamType::Int { .. })
            | (Self::Text, ForceParamType::Text { .. } | ForceParamType::Choice { .. }) => true,
            (
                Self::Bool | Self::Int | Self::Text | Self::ContentDigest | Self::StorePath,
                ForceParamType::Bool
                | ForceParamType::Int { .. }
                | ForceParamType::Text { .. }
                | ForceParamType::Choice { .. },
            ) => false,
        }
    }
}

/// Typed property value carried across admitted step DAG edges.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum StepPropertyValue {
    Bool(bool),
    Int(i64),
    Text(String),
    ContentDigest(ContentId),
    StorePath(String),
}

impl StepPropertyValue {
    #[must_use]
    pub const fn property_type(&self) -> StepPropertyType {
        match self {
            Self::Bool(_) => StepPropertyType::Bool,
            Self::Int(_) => StepPropertyType::Int,
            Self::Text(_) => StepPropertyType::Text,
            Self::ContentDigest(_) => StepPropertyType::ContentDigest,
            Self::StorePath(_) => StepPropertyType::StorePath,
        }
    }

    pub fn validate(&self) -> CoreResult<()> {
        match self {
            Self::Bool(_) | Self::Int(_) => Ok(()),
            Self::Text(text) => {
                if text.len() > MAX_PARAM_STRING_BYTES || text.chars().any(char::is_control) {
                    return Err(Diagnostic::new(
                        "invalid_step_property_text",
                        "step.property",
                        "step text property exceeds 512 bytes or contains control characters",
                    ));
                }
                Ok(())
            }
            Self::ContentDigest(digest) => digest.validate(),
            Self::StorePath(path) => {
                if !onix_fleet_wire_core::store_path::is_canonical_store_path_or_subpath(path)
                    || path.len() > MAX_PARAM_STRING_BYTES
                    || path.chars().any(|ch| ch.is_whitespace() || ch.is_control())
                {
                    return Err(Diagnostic::new(
                        "invalid_step_store_path",
                        "step.property",
                        "store_path property must start with `/mantle/store/` or `/nix/store/` and contain no whitespace",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Schema declaration for a step property (explicitly non-secret).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepPropertySchema {
    pub name: String,
    pub property_type: StepPropertyType,
}

/// Typed output declaration on a [`StepNode`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepOutputBinding {
    pub schema: StepPropertySchema,
}

/// Source feeding a typed [`StepInputBinding`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepInputSource {
    Constant {
        value: StepPropertyValue,
    },
    UpstreamOutput {
        producer_step: Alias,
        output_name: String,
    },
    ForceParam {
        param_name: String,
    },
}

/// Typed input binding on a [`StepNode`], validated at plan admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepInputBinding {
    pub schema: StepPropertySchema,
    pub source: StepInputSource,
}

/// One node in a multi-step build factory DAG plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepNode {
    pub id: Alias,
    pub kind: Alias,
    pub effect: StepEffectKind,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<Alias>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inputs: Vec<StepInputBinding>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outputs: Vec<StepOutputBinding>,
    pub retry_limit: u8,
}

/// Unadmitted step DAG plan lowered from typed Nickel configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepPlan {
    pub candidate_id: CandidateId,
    pub capability_tier: CapabilityTier,
    pub steps: Vec<StepNode>,
}

/// Sealed witness proving that a [`StepPlan`] is acyclic, capability-isolated,
/// and has all typed step input/output bindings checked at admission.
///
/// Intentionally does not implement `Deserialize`: callers must always run
/// [`admit_step_plan`] to obtain an `AdmittedStepPlan`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct AdmittedStepPlan {
    plan_digest: ContentId,
    candidate_id: CandidateId,
    capability_tier: CapabilityTier,
    topological_order: Vec<Alias>,
    steps: BTreeMap<Alias, StepNode>,
}

impl AdmittedStepPlan {
    #[must_use]
    pub fn plan_digest(&self) -> &ContentId {
        &self.plan_digest
    }

    #[must_use]
    pub fn candidate_id(&self) -> &CandidateId {
        &self.candidate_id
    }

    #[must_use]
    pub fn capability_tier(&self) -> CapabilityTier {
        self.capability_tier
    }

    #[must_use]
    pub fn topological_order(&self) -> &[Alias] {
        &self.topological_order
    }

    #[must_use]
    pub fn step(&self, id: &Alias) -> Option<&StepNode> {
        self.steps.get(id)
    }
}

/// Validate and admit a [`StepPlan`], returning a sealed [`AdmittedStepPlan`].
///
/// Enforces:
/// - bounded node and edge counts,
/// - capability isolation (`UntrustedTryOrFork` rejects publish/deploy/secret steps),
/// - cycle freedom and valid dependency references,
/// - typed input/output property matching across declared upstream dependencies
///   (zero untyped global property bags).
pub fn admit_step_plan(
    plan: &StepPlan,
    force_schema: Option<&ForceParamSchema>,
) -> CoreResult<AdmittedStepPlan> {
    if plan.steps.is_empty() || plan.steps.len() > MAX_STEP_NODES {
        return Err(Diagnostic::new(
            "step_plan_node_bound",
            "step_plan.steps",
            "step plan must declare between 1 and 128 steps",
        ));
    }
    if let Some(schema) = force_schema {
        schema.admit()?;
    }

    let mut steps_by_id: BTreeMap<Alias, StepNode> = BTreeMap::new();
    let mut outputs_by_step: BTreeMap<Alias, BTreeMap<String, StepPropertyType>> = BTreeMap::new();

    for node in &plan.steps {
        if steps_by_id.contains_key(&node.id) {
            return Err(Diagnostic::new(
                "duplicate_step_id",
                "step_plan.steps.id",
                "step plan contains duplicate step identifiers",
            ));
        }
        admit_step_capability(plan.capability_tier, node.effect)?;

        if node.outputs.len() > MAX_STEP_PROPERTIES {
            return Err(Diagnostic::new(
                "step_outputs_bound",
                "step_plan.steps.outputs",
                "step output count exceeds its named bound",
            ));
        }
        if node.inputs.len() > MAX_STEP_PROPERTIES {
            return Err(Diagnostic::new(
                "step_inputs_bound",
                "step_plan.steps.inputs",
                "step input count exceeds its named bound",
            ));
        }

        let mut step_outputs = BTreeMap::new();
        for output in &node.outputs {
            validate_param_name(&output.schema.name, "step.outputs.name")?;
            if step_outputs
                .insert(output.schema.name.clone(), output.schema.property_type)
                .is_some()
            {
                return Err(Diagnostic::new(
                    "duplicate_step_output",
                    "step.outputs.name",
                    "step declares duplicate output property names",
                ));
            }
        }
        outputs_by_step.insert(node.id.clone(), step_outputs);
        steps_by_id.insert(node.id.clone(), node.clone());
    }

    // Build adjacency and indegree maps, enforcing edge bounds and existence.
    let mut indegree: BTreeMap<Alias, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<Alias, Vec<Alias>> = BTreeMap::new();
    for id in steps_by_id.keys() {
        indegree.insert(id.clone(), 0);
        dependents.insert(id.clone(), Vec::new());
    }

    let mut total_edges: usize = 0;
    for node in steps_by_id.values() {
        let mut seen_deps = BTreeSet::new();
        for dep in &node.depends_on {
            if dep == &node.id {
                return Err(Diagnostic::new(
                    "step_self_dependency",
                    "step.depends_on",
                    "step cannot depend on itself",
                ));
            }
            if !steps_by_id.contains_key(dep) {
                return Err(Diagnostic::new(
                    "missing_step_dependency",
                    "step.depends_on",
                    "step depends on an undeclared step identifier",
                ));
            }
            if !seen_deps.insert(dep.clone()) {
                return Err(Diagnostic::new(
                    "duplicate_step_dependency",
                    "step.depends_on",
                    "step repeats the same dependency",
                ));
            }
            total_edges = total_edges.saturating_add(1);
            if total_edges > MAX_STEP_EDGES {
                return Err(Diagnostic::new(
                    "step_plan_edge_bound",
                    "step_plan.edges",
                    "step plan edge count exceeds its named bound",
                ));
            }
            if let Some(list) = dependents.get_mut(dep) {
                list.push(node.id.clone());
            }
            if let Some(count) = indegree.get_mut(&node.id) {
                *count = count.saturating_add(1);
            }
        }
    }

    // Deterministic Kahn topological sort using BTreeSet as ready queue.
    let mut ready: BTreeSet<Alias> = indegree
        .iter()
        .filter_map(|(id, deg)| (*deg == 0).then_some(id.clone()))
        .collect();
    let mut topological_order = Vec::with_capacity(steps_by_id.len());
    while let Some(next_id) = ready.pop_first() {
        topological_order.push(next_id.clone());
        if let Some(children) = dependents.get(&next_id) {
            for child in children {
                if let Some(deg) = indegree.get_mut(child) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(child.clone());
                    }
                }
            }
        }
    }
    if topological_order.len() != steps_by_id.len() {
        return Err(Diagnostic::new(
            "step_plan_cycle",
            "step_plan.steps",
            "step dependency graph contains a cycle",
        ));
    }

    // Compute transitive ancestors in topological order for upstream output binding checks.
    let mut ancestors: BTreeMap<Alias, BTreeSet<Alias>> = BTreeMap::new();
    for id in &topological_order {
        let mut set = BTreeSet::new();
        if let Some(node) = steps_by_id.get(id) {
            for dep in &node.depends_on {
                set.insert(dep.clone());
                if let Some(dep_ancestors) = ancestors.get(dep) {
                    set.extend(dep_ancestors.iter().cloned());
                }
            }
        }
        ancestors.insert(id.clone(), set);
    }

    // Validate all typed step input bindings.
    let force_map: BTreeMap<&str, &ForceParamSpec> = force_schema
        .map(|schema| {
            schema
                .params
                .iter()
                .map(|spec| (spec.name.as_str(), spec))
                .collect()
        })
        .unwrap_or_default();

    for node in steps_by_id.values() {
        let mut seen_inputs = BTreeSet::new();
        for input in &node.inputs {
            validate_param_name(&input.schema.name, "step.inputs.name")?;
            if !seen_inputs.insert(input.schema.name.as_str()) {
                return Err(Diagnostic::new(
                    "duplicate_step_input",
                    "step.inputs.name",
                    "step declares duplicate input property names",
                ));
            }
            match &input.source {
                StepInputSource::Constant { value } => {
                    value.validate()?;
                    if value.property_type() != input.schema.property_type {
                        return Err(Diagnostic::new(
                            "step_input_type_mismatch",
                            "step.inputs.source",
                            "constant input value does not match declared step property type",
                        ));
                    }
                }
                StepInputSource::UpstreamOutput {
                    producer_step,
                    output_name,
                } => {
                    let is_ancestor = ancestors
                        .get(&node.id)
                        .is_some_and(|set| set.contains(producer_step));
                    if !is_ancestor {
                        return Err(Diagnostic::new(
                            "step_input_missing_dependency",
                            "step.inputs.source",
                            "step input references an upstream step that is not a dependency",
                        ));
                    }
                    let Some(producer_outputs) = outputs_by_step.get(producer_step) else {
                        return Err(Diagnostic::new(
                            "step_input_unknown_producer",
                            "step.inputs.source",
                            "step input names an unknown producer step",
                        ));
                    };
                    let Some(output_type) = producer_outputs.get(output_name) else {
                        return Err(Diagnostic::new(
                            "step_input_unknown_output",
                            "step.inputs.source",
                            "producer step does not declare the referenced output property",
                        ));
                    };
                    if *output_type != input.schema.property_type {
                        return Err(Diagnostic::new(
                            "step_input_type_mismatch",
                            "step.inputs.source",
                            "upstream output property type does not match consumer input type",
                        ));
                    }
                }
                StepInputSource::ForceParam { param_name } => {
                    let Some(force_spec) = force_map.get(param_name.as_str()) else {
                        return Err(Diagnostic::new(
                            "step_input_unknown_force_param",
                            "step.inputs.source",
                            "step input references an undeclared force parameter",
                        ));
                    };
                    if !input
                        .schema
                        .property_type
                        .matches_force_type(&force_spec.param_type)
                    {
                        return Err(Diagnostic::new(
                            "step_input_type_mismatch",
                            "step.inputs.source",
                            "force parameter type does not match consumer step input type",
                        ));
                    }
                }
            }
        }
    }

    let plan_digest = compute_plan_digest(
        &plan.candidate_id,
        plan.capability_tier,
        &topological_order,
        &steps_by_id,
    )?;

    Ok(AdmittedStepPlan {
        plan_digest,
        candidate_id: plan.candidate_id.clone(),
        capability_tier: plan.capability_tier,
        topological_order,
        steps: steps_by_id,
    })
}

fn compute_plan_digest(
    candidate_id: &CandidateId,
    tier: CapabilityTier,
    order: &[Alias],
    steps: &BTreeMap<Alias, StepNode>,
) -> CoreResult<ContentId> {
    let tier_tag: &[u8] = match tier {
        CapabilityTier::TrustedCanonical => b"trusted_canonical",
        CapabilityTier::UntrustedTryOrFork => b"untrusted_try_or_fork",
    };
    let mut payload = encode_framed_parts(
        STEP_PLAN_DOMAIN_V1,
        &[candidate_id.as_str().as_bytes(), tier_tag],
    )?;
    for id in order {
        if let Some(node) = steps.get(id) {
            let serialized = serde_json::to_vec(node).map_err(|_| {
                Diagnostic::new(
                    "step_plan_serialization_failed",
                    "step_plan",
                    "failed to encode admitted step node for digesting",
                )
            })?;
            crate::types::push_framed_bytes(&mut payload, &serialized, "step_node")?;
        }
    }
    let hash = blake3::hash(&payload);
    ContentId::from_blake3_hex(hash.to_hex().as_str())
}

/// Reason a step execution transitioned to cancelling/cancelled.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CancelReason {
    UserRequested,
    SupersededByNewerCandidate,
    UpstreamStepFailed,
    Timeout,
}

/// Explicit per-step execution state machine with cancellation transitions.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum StepExecutionState {
    Pending,
    Running {
        attempt_id: AttemptId,
        attempt_number: u32,
    },
    Cancelling {
        attempt_id: AttemptId,
        attempt_number: u32,
        reason: CancelReason,
    },
    Cancelled {
        attempt_id: Option<AttemptId>,
        attempt_number: u32,
        reason: CancelReason,
    },
    Succeeded {
        attempt_id: AttemptId,
        attempt_number: u32,
    },
    Failed {
        attempt_id: AttemptId,
        attempt_number: u32,
    },
}

/// Immutable attempt lineage record preserving retry ancestry on one candidate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptLineageRecord {
    pub candidate_id: CandidateId,
    pub step_id: Alias,
    pub attempt_id: AttemptId,
    pub parent_attempt_id: Option<AttemptId>,
    pub attempt_number: u32,
}

/// Pure execution tracker enforcing DAG readiness, explicit cancellation, and
/// attempt-lineage-preserving retries on an [`AdmittedStepPlan`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepExecutionTracker {
    plan: AdmittedStepPlan,
    states: BTreeMap<Alias, StepExecutionState>,
    lineage: BTreeMap<Alias, Vec<AttemptLineageRecord>>,
    used_attempt_ids: BTreeSet<AttemptId>,
}

impl StepExecutionTracker {
    /// Initialize execution state for all steps in an admitted plan.
    #[must_use]
    pub fn from_plan(plan: AdmittedStepPlan) -> Self {
        let mut states = BTreeMap::new();
        let mut lineage = BTreeMap::new();
        for id in plan.topological_order() {
            states.insert(id.clone(), StepExecutionState::Pending);
            lineage.insert(id.clone(), Vec::new());
        }
        Self {
            plan,
            states,
            lineage,
            used_attempt_ids: BTreeSet::new(),
        }
    }

    #[must_use]
    pub fn state(&self, step_id: &Alias) -> Option<&StepExecutionState> {
        self.states.get(step_id)
    }

    #[must_use]
    pub fn lineage(&self, step_id: &Alias) -> Option<&[AttemptLineageRecord]> {
        self.lineage.get(step_id).map(Vec::as_slice)
    }

    /// Start a pending step once all its upstream dependencies have succeeded.
    pub fn start_step(&mut self, step_id: &Alias, attempt_id: AttemptId) -> CoreResult<()> {
        let Some(node) = self.plan.step(step_id) else {
            return Err(Diagnostic::new(
                "unknown_step",
                "step_id",
                "step is not part of the admitted plan",
            ));
        };
        if !matches!(self.states.get(step_id), Some(StepExecutionState::Pending)) {
            return Err(Diagnostic::new(
                "invalid_step_transition",
                "step.state",
                "only pending steps may be started initially",
            ));
        }
        for dep in &node.depends_on {
            if !matches!(
                self.states.get(dep),
                Some(StepExecutionState::Succeeded { .. })
            ) {
                return Err(Diagnostic::new(
                    "step_dependency_not_succeeded",
                    "step.depends_on",
                    "cannot start step before all upstream dependencies succeed",
                ));
            }
        }
        if !self.used_attempt_ids.insert(attempt_id.clone()) {
            return Err(Diagnostic::new(
                "duplicate_attempt_id",
                "step.attempt_id",
                "attempt identifier was already used in this plan execution",
            ));
        }
        self.states.insert(
            step_id.clone(),
            StepExecutionState::Running {
                attempt_id: attempt_id.clone(),
                attempt_number: 1,
            },
        );
        if let Some(entries) = self.lineage.get_mut(step_id) {
            entries.push(AttemptLineageRecord {
                candidate_id: self.plan.candidate_id().clone(),
                step_id: step_id.clone(),
                attempt_id,
                parent_attempt_id: None,
                attempt_number: 1,
            });
        }
        Ok(())
    }

    /// Record terminal success or failure for a running step.
    pub fn complete_step(
        &mut self,
        step_id: &Alias,
        attempt_id: &AttemptId,
        succeeded: bool,
    ) -> CoreResult<()> {
        let Some(StepExecutionState::Running {
            attempt_id: active_attempt,
            attempt_number,
        }) = self.states.get(step_id)
        else {
            return Err(Diagnostic::new(
                "invalid_step_transition",
                "step.state",
                "only running steps may complete",
            ));
        };
        if active_attempt != attempt_id {
            return Err(Diagnostic::new(
                "attempt_id_mismatch",
                "step.attempt_id",
                "completion named a different attempt than the active step attempt",
            ));
        }
        let next = if succeeded {
            StepExecutionState::Succeeded {
                attempt_id: active_attempt.clone(),
                attempt_number: *attempt_number,
            }
        } else {
            StepExecutionState::Failed {
                attempt_id: active_attempt.clone(),
                attempt_number: *attempt_number,
            }
        };
        self.states.insert(step_id.clone(), next);
        Ok(())
    }

    /// Request explicit cancellation of a step.
    ///
    /// - `Pending` transitions immediately to `Cancelled` (never dispatched).
    /// - `Running` transitions to `Cancelling` (awaiting provider acknowledgment).
    /// - Terminal or already cancelling states are rejected.
    pub fn request_cancel(
        &mut self,
        step_id: &Alias,
        reason: CancelReason,
    ) -> CoreResult<StepExecutionState> {
        let Some(current) = self.states.get(step_id).cloned() else {
            return Err(Diagnostic::new(
                "unknown_step",
                "step_id",
                "step is not part of the admitted plan",
            ));
        };
        let next = match current {
            StepExecutionState::Pending => StepExecutionState::Cancelled {
                attempt_id: None,
                attempt_number: 0,
                reason,
            },
            StepExecutionState::Running {
                attempt_id,
                attempt_number,
            } => StepExecutionState::Cancelling {
                attempt_id,
                attempt_number,
                reason,
            },
            StepExecutionState::Cancelling { .. }
            | StepExecutionState::Cancelled { .. }
            | StepExecutionState::Succeeded { .. }
            | StepExecutionState::Failed { .. } => {
                return Err(Diagnostic::new(
                    "invalid_cancel_transition",
                    "step.state",
                    "cannot request cancellation for a cancelling or terminal step",
                ));
            }
        };
        self.states.insert(step_id.clone(), next.clone());
        Ok(next)
    }

    /// Acknowledge active cancellation from a provider, completing `Cancelling -> Cancelled`.
    pub fn acknowledge_cancel(
        &mut self,
        step_id: &Alias,
        attempt_id: &AttemptId,
    ) -> CoreResult<()> {
        let Some(StepExecutionState::Cancelling {
            attempt_id: active_attempt,
            attempt_number,
            reason,
        }) = self.states.get(step_id).cloned()
        else {
            return Err(Diagnostic::new(
                "invalid_cancel_ack",
                "step.state",
                "cancellation acknowledgment requires a cancelling step",
            ));
        };
        if active_attempt != *attempt_id {
            return Err(Diagnostic::new(
                "attempt_id_mismatch",
                "step.attempt_id",
                "cancellation acknowledgment named a different attempt",
            ));
        }
        self.states.insert(
            step_id.clone(),
            StepExecutionState::Cancelled {
                attempt_id: Some(active_attempt),
                attempt_number,
                reason,
            },
        );
        Ok(())
    }

    /// Retry a failed or cancelled step within `retry_limit`, preserving
    /// `parent_attempt_id` lineage on the exact same `CandidateId`.
    pub fn retry_step(&mut self, step_id: &Alias, next_attempt_id: AttemptId) -> CoreResult<()> {
        let Some(node) = self.plan.step(step_id) else {
            return Err(Diagnostic::new(
                "unknown_step",
                "step_id",
                "step is not part of the admitted plan",
            ));
        };
        let (prior_attempt, prior_number) = match self.states.get(step_id).cloned() {
            Some(StepExecutionState::Failed {
                attempt_id,
                attempt_number,
            }) => (Some(attempt_id), attempt_number),
            Some(StepExecutionState::Cancelled {
                attempt_id,
                attempt_number,
                ..
            }) => (attempt_id, attempt_number),
            Some(
                StepExecutionState::Pending
                | StepExecutionState::Running { .. }
                | StepExecutionState::Cancelling { .. }
                | StepExecutionState::Succeeded { .. },
            )
            | None => {
                return Err(Diagnostic::new(
                    "invalid_retry_transition",
                    "step.state",
                    "only failed or cancelled steps may be retried",
                ));
            }
        };

        let max_attempts = u32::from(node.retry_limit).saturating_add(1);
        let next_number = prior_number.saturating_add(1);
        if next_number > max_attempts {
            return Err(Diagnostic::new(
                "retry_limit_exceeded",
                "step.retry_limit",
                "step retry attempt exceeds its declared retry_limit",
            ));
        }
        if !self.used_attempt_ids.insert(next_attempt_id.clone()) {
            return Err(Diagnostic::new(
                "duplicate_attempt_id",
                "step.attempt_id",
                "retry attempt identifier was already used in this plan execution",
            ));
        }
        self.states.insert(
            step_id.clone(),
            StepExecutionState::Running {
                attempt_id: next_attempt_id.clone(),
                attempt_number: next_number,
            },
        );
        if let Some(entries) = self.lineage.get_mut(step_id) {
            entries.push(AttemptLineageRecord {
                candidate_id: self.plan.candidate_id().clone(),
                step_id: step_id.clone(),
                attempt_id: next_attempt_id,
                parent_attempt_id: prior_attempt,
                attempt_number: next_number,
            });
        }
        Ok(())
    }

    /// Cancel all downstream `Pending` steps that transitively depend on `failed_step`.
    pub fn cancel_downstream_pending(&mut self, failed_step: &Alias) -> Vec<Alias> {
        let mut cancelled = Vec::new();
        let mut queue = VecDeque::new();
        queue.push_back(failed_step.clone());
        let mut visited = BTreeSet::new();
        visited.insert(failed_step.clone());

        while let Some(current) = queue.pop_front() {
            for candidate_id in self.plan.topological_order() {
                if visited.contains(candidate_id) {
                    continue;
                }
                let depends = self
                    .plan
                    .step(candidate_id)
                    .is_some_and(|node| node.depends_on.contains(&current));
                if depends {
                    visited.insert(candidate_id.clone());
                    queue.push_back(candidate_id.clone());
                    if matches!(
                        self.states.get(candidate_id),
                        Some(StepExecutionState::Pending)
                    ) {
                        self.states.insert(
                            candidate_id.clone(),
                            StepExecutionState::Cancelled {
                                attempt_id: None,
                                attempt_number: 0,
                                reason: CancelReason::UpstreamStepFailed,
                            },
                        );
                        cancelled.push(candidate_id.clone());
                    }
                }
            }
        }
        cancelled
    }
}

#[cfg(test)]
mod store_waist_tests {
    use alloc::string::String;

    use super::StepPropertyValue;

    #[test]
    fn step_store_path_property_admits_mantle_and_nix_stores() {
        assert!(
            StepPropertyValue::StorePath(String::from(
                "/mantle/store/faf1ib9q6bns3lq0lihws2pjm9l6sqcj-pkg"
            ))
            .validate()
            .is_ok()
        );
        assert!(
            StepPropertyValue::StorePath(String::from(
                "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-pkg"
            ))
            .validate()
            .is_ok()
        );
        for rejected in [
            "/mantle/store",
            "/mantle/store/",
            "/nix/store",
            "/nix/store/",
            "/tmp/pkg",
        ] {
            assert!(
                StepPropertyValue::StorePath(String::from(rejected))
                    .validate()
                    .is_err(),
                "expected rejection for {rejected}"
            );
        }
    }
}
