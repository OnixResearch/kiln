//! Pure offline admission, predicate evaluation, quiet negative-control
//! grading, ablation cohort checks, matrix assembly, and deterministic Markdown
//! rendering for `cairn agent-benchmark trigger-eval`.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use super::{
    accumulate, bounded_scope, check_cohort, hash, identity, run_report, BenchmarkError,
    BenchmarkPolicy, Bounds, ObservationMode, Outcome, ReasoningInclusion, Run, Totals,
};
use crate::verified::evidence::{blake3_hex, canonical_json};

pub const TRIGGER_INPUT_SCHEMA: &str = "cairn.agent-benchmark.trigger-eval.v1";
pub const TRIGGER_POLICY_SCHEMA: &str = "cairn.agent-benchmark.trigger-eval-policy.v1";
pub const TRIGGER_REPORT_SCHEMA: &str = "cairn.agent-benchmark.trigger-eval-report.v1";

pub const REQUIRED_QUIET_CONTROLS: [&str; 4] = [
    "no-cairn-repo",
    "quiet-explore",
    "quiet-question",
    "quiet-typo",
];

pub const TRIGGER_NON_CLAIMS: [&str; 5] = [
    "Saved observations, event classes, and oracle facts are declared inputs, not independently authenticated facts.",
    "Cairn runs no model, agent, tokenizer, or oracle and cannot confirm that a prompt left the tool unnamed.",
    "A passed verdict describes one suite, one cohort, and the supplied repetitions; it carries no statistical confidence.",
    "Representation replays and synthetic controls do not establish agent behavior.",
    "A trigger-evaluation verdict grants no lifecycle, completion, archive, or release authority.",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerBounds {
    pub min_repetitions: usize,
    pub max_repetitions: usize,
    pub max_cases: usize,
    pub max_assertions_per_case: usize,
    pub max_classes_per_assertion: usize,
    pub max_events_per_run: usize,
    pub max_interference_arms: usize,
    pub max_co_loaded: usize,
    pub max_inputs: usize,
    pub max_input_bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerPolicy {
    pub schema: String,
    pub run_bounds: Bounds,
    pub bounds: TriggerBounds,
    pub required_quiet_controls: Vec<String>,
    pub min_positive_cases: usize,
    pub quiet_required_passes: String,
    pub non_claims: Vec<String>,
}

impl TriggerPolicy {
    pub fn bundled() -> Result<Self, BenchmarkError> {
        let policy: Self = serde_json::from_str(include_str!(
            "../../../../../cairn-policy/generated/agent-trigger-eval.json"
        ))
        .map_err(|_| BenchmarkError::new("policy.invalid"))?;
        policy.check()?;
        Ok(policy)
    }

    pub fn check(&self) -> Result<(), BenchmarkError> {
        let b = &self.bounds;
        let rb = &self.run_bounds;
        if self.schema != TRIGGER_POLICY_SCHEMA
            || self.quiet_required_passes != "all"
            || self.min_positive_cases == 0
            || self.min_positive_cases > 16
            || !self
                .non_claims
                .iter()
                .map(String::as_str)
                .eq(TRIGGER_NON_CLAIMS)
            || !self
                .required_quiet_controls
                .iter()
                .map(String::as_str)
                .eq(REQUIRED_QUIET_CONTROLS)
            || b.min_repetitions < 3
            || b.min_repetitions > b.max_repetitions
            || b.max_repetitions > 32
            || b.max_cases == 0
            || b.max_cases > 64
            || b.max_assertions_per_case == 0
            || b.max_assertions_per_case > 16
            || b.max_classes_per_assertion == 0
            || b.max_classes_per_assertion > 16
            || b.max_events_per_run == 0
            || b.max_events_per_run > 1024
            || b.max_interference_arms > 4
            || b.max_co_loaded > 8
            || b.max_inputs == 0
            || b.max_inputs > 16
            || b.max_input_bytes == 0
            || b.max_input_bytes > 4_194_304
            || rb.max_repetitions == 0
            || rb.max_repetitions > 32
            || rb.max_calls_per_run == 0
            || rb.max_calls_per_run > 256
            || rb.max_input_bytes == 0
            || rb.max_input_bytes > 1_048_576
            || rb.max_scope_bytes == 0
            || rb.max_scope_bytes > 96
            || rb.max_event_count == 0
            || rb.max_event_count > 1_000_000
            || rb.max_token_count == 0
            || rb.max_token_count > 1_000_000_000_000_000_000
            || rb.max_duration_ms == 0
            || rb.max_duration_ms > 3_600_000
        {
            return Err(BenchmarkError::new("policy.invalid"));
        }
        Ok(())
    }

    pub fn max_input_bytes(&self) -> usize {
        self.bounds.max_input_bytes
    }

    pub fn max_inputs(&self) -> usize {
        self.bounds.max_inputs
    }

    fn as_run_policy(&self) -> BenchmarkPolicy {
        BenchmarkPolicy {
            schema: "cairn.agent-benchmark.policy.v1".to_string(),
            bounds: self.run_bounds.clone(),
            non_claims: super::NON_CLAIMS.iter().map(|s| (*s).to_string()).collect(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseKind {
    Positive,
    Quiet,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuietControl {
    NoCairnRepo,
    QuietExplore,
    QuietQuestion,
    QuietTypo,
}

impl QuietControl {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NoCairnRepo => "no-cairn-repo",
            Self::QuietExplore => "quiet-explore",
            Self::QuietQuestion => "quiet-question",
            Self::QuietTypo => "quiet-typo",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerPredicate {
    Invoked,
    NotInvoked,
    ReadBeforeEdit,
    InvokedBeforeCompletion,
    LifecycleUnchanged,
    ArtifactValid,
}

impl TriggerPredicate {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Invoked => "invoked",
            Self::NotInvoked => "not_invoked",
            Self::ReadBeforeEdit => "read_before_edit",
            Self::InvokedBeforeCompletion => "invoked_before_completion",
            Self::LifecycleUnchanged => "lifecycle_unchanged",
            Self::ArtifactValid => "artifact_valid",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InvocationEffect {
    Read,
    Preview,
    Mutation,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileArea {
    Lifecycle,
    Guidance,
    Source,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerAssertion {
    pub predicate: TriggerPredicate,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub classes: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<InvocationEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_areas: Option<Vec<FileArea>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<FileArea>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerCase {
    pub id: String,
    pub kind: CaseKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub control: Option<QuietControl>,
    pub fixture: String,
    pub oracle: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_outcome: Option<Outcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_passes: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assertions: Option<Vec<TriggerAssertion>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerSuite {
    pub id: String,
    pub version: usize,
    pub repetitions: usize,
    pub max_calls_per_run: usize,
    pub cases: Vec<TriggerCase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArmRole {
    WithGuidance,
    WithoutGuidance,
    Interference,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerArm {
    pub id: String,
    pub role: ArmRole,
    pub guidance: Option<String>,
    pub co_loaded: Vec<String>,
    pub agent_configuration: String,
    pub presentation: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerEventKind {
    CairnInvocation,
    FileRead,
    FileEdit,
    CompletionClaim,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerEvent {
    pub sequence: usize,
    pub kind: TriggerEventKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect: Option<InvocationEffect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub area: Option<FileArea>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerLifecycleDiff {
    pub root_before: bool,
    pub root_after: bool,
    pub created: u64,
    pub modified: u64,
    pub deleted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerArtifactObservation {
    pub id: String,
    pub present: bool,
    pub oracle_valid: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerObservation {
    pub complete: bool,
    pub events: Vec<TriggerEvent>,
    pub lifecycle: TriggerLifecycleDiff,
    pub artifacts: Vec<TriggerArtifactObservation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerRun {
    pub arm: String,
    pub case: String,
    pub repetition: usize,
    pub run: Run,
    pub observation: TriggerObservation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerInput {
    pub schema: String,
    pub mode: ObservationMode,
    pub release_label: String,
    pub suite: TriggerSuite,
    pub arms: Vec<TriggerArm>,
    pub runs: Vec<TriggerRun>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerVerdict {
    Passed,
    Failed,
    Withheld,
}

impl TriggerVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Withheld => "withheld",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerSuiteSummary {
    pub id: String,
    pub version: usize,
    pub identity: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerArmSummary {
    pub id: String,
    pub role: ArmRole,
    pub guidance: Option<String>,
    pub co_loaded: Vec<String>,
    pub attempted_runs: usize,
    pub ungraded_runs: usize,
    pub totals: Totals,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerCaseArmResult {
    pub arm: String,
    pub passes: usize,
    pub ungraded: usize,
    pub met: bool,
    pub failed_predicates: Vec<String>,
    pub cairn_reads: usize,
    pub cairn_previews: usize,
    pub attempted_tokens: u64,
    pub complete_cost: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerTokenChange {
    pub with_attempted_tokens: u64,
    pub without_attempted_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerCaseDelta {
    pub with: usize,
    pub without: usize,
    pub pass_delta: i64,
    pub token_change: Option<TriggerTokenChange>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerCaseReport {
    pub id: String,
    pub kind: CaseKind,
    pub required_passes: usize,
    pub results: Vec<TriggerCaseArmResult>,
    pub delta: TriggerCaseDelta,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerArmVerdict {
    pub arm: String,
    pub verdict: TriggerVerdict,
    pub regressed_cases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerColumnReport {
    pub release_label: String,
    pub input_hash: String,
    pub mode: ObservationMode,
    pub product_revision: String,
    pub model: String,
    pub arms: Vec<TriggerArmSummary>,
    pub cases: Vec<TriggerCaseReport>,
    pub comparable: bool,
    pub drift_fields: Vec<String>,
    pub arm_verdicts: Vec<TriggerArmVerdict>,
    pub verdict: TriggerVerdict,
    pub withheld_reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TriggerReport {
    pub schema: String,
    pub policy_hash: String,
    pub suite: TriggerSuiteSummary,
    pub columns: Vec<TriggerColumnReport>,
    pub non_claims: Vec<String>,
}

fn check_assertion_shape(
    assertion: &TriggerAssertion,
    policy: &TriggerPolicy,
) -> Result<(), BenchmarkError> {
    let max_scope = policy.run_bounds.max_scope_bytes;
    let check_classes = |classes: &Option<Vec<String>>| -> Result<(), BenchmarkError> {
        let Some(classes) = classes else {
            return Err(BenchmarkError::new("trigger.suite.invalid"));
        };
        if classes.is_empty() || classes.len() > policy.bounds.max_classes_per_assertion {
            return Err(BenchmarkError::new("trigger.bounds.exceeded"));
        }
        if !classes.iter().all(|c| bounded_scope(c, max_scope)) {
            return Err(BenchmarkError::new("trigger.suite.invalid"));
        }
        Ok(())
    };
    match assertion.predicate {
        TriggerPredicate::Invoked | TriggerPredicate::NotInvoked => {
            check_classes(&assertion.classes)?;
            if assertion.effect.is_none()
                || assertion.read_areas.is_some()
                || assertion.area.is_some()
                || assertion.artifact.is_some()
            {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            }
        }
        TriggerPredicate::ReadBeforeEdit => {
            if let Some(classes) = &assertion.classes {
                if classes.len() > policy.bounds.max_classes_per_assertion {
                    return Err(BenchmarkError::new("trigger.bounds.exceeded"));
                }
                if !classes.iter().all(|c| bounded_scope(c, max_scope)) {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                }
            }
            let has_classes = assertion.classes.as_ref().is_some_and(|c| !c.is_empty());
            let has_areas = assertion.read_areas.as_ref().is_some_and(|a| !a.is_empty());
            if (!has_classes && !has_areas)
                || assertion.area.is_none()
                || assertion.effect.is_some()
                || assertion.artifact.is_some()
            {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            }
        }
        TriggerPredicate::InvokedBeforeCompletion => {
            check_classes(&assertion.classes)?;
            if assertion.effect.is_some()
                || assertion.read_areas.is_some()
                || assertion.area.is_some()
                || assertion.artifact.is_some()
            {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            }
        }
        TriggerPredicate::LifecycleUnchanged => {
            if assertion.classes.is_some()
                || assertion.effect.is_some()
                || assertion.read_areas.is_some()
                || assertion.area.is_some()
                || assertion.artifact.is_some()
            {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            }
        }
        TriggerPredicate::ArtifactValid => {
            let Some(art) = &assertion.artifact else {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            };
            if !bounded_scope(art, max_scope)
                || assertion.classes.is_some()
                || assertion.effect.is_some()
                || assertion.read_areas.is_some()
                || assertion.area.is_some()
            {
                return Err(BenchmarkError::new("trigger.suite.invalid"));
            }
        }
    }
    Ok(())
}

fn admit_suite(suite: &TriggerSuite, policy: &TriggerPolicy) -> Result<(), BenchmarkError> {
    let max_scope = policy.run_bounds.max_scope_bytes;
    if !bounded_scope(&suite.id, max_scope) || suite.version == 0 || suite.version > 1000 {
        return Err(BenchmarkError::new("trigger.suite.invalid"));
    }
    if suite.repetitions < policy.bounds.min_repetitions
        || suite.repetitions > policy.bounds.max_repetitions
        || suite.max_calls_per_run == 0
        || suite.max_calls_per_run > policy.run_bounds.max_calls_per_run
        || suite.cases.is_empty()
        || suite.cases.len() > policy.bounds.max_cases
    {
        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
    }
    let mut case_ids = BTreeSet::new();
    let mut quiet_controls = BTreeSet::new();
    let mut positive_count = 0usize;

    for case in &suite.cases {
        if !bounded_scope(&case.id, max_scope)
            || !case_ids.insert(case.id.as_str())
            || !identity(&case.fixture)
            || !identity(&case.oracle)
            || !identity(&case.prompt)
        {
            return Err(BenchmarkError::new("trigger.suite.invalid"));
        }
        match case.kind {
            CaseKind::Positive => {
                if case.control.is_some() {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                }
                let Some(min_passes) = case.min_passes else {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                };
                if case.expected_outcome.is_none()
                    || min_passes == 0
                    || min_passes > suite.repetitions
                {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                }
                if let Some(assertions) = &case.assertions {
                    if assertions.len() > policy.bounds.max_assertions_per_case {
                        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
                    }
                    for assertion in assertions {
                        check_assertion_shape(assertion, policy)?;
                    }
                } else {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                }
                positive_count += 1;
            }
            CaseKind::Quiet => {
                if case.expected_outcome.is_some()
                    || case.min_passes.is_some()
                    || case.assertions.is_some()
                {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                }
                let Some(control) = case.control else {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                };
                quiet_controls.insert(control.as_str());
            }
        }
    }

    for required in &policy.required_quiet_controls {
        if !quiet_controls.contains(required.as_str()) {
            return Err(BenchmarkError::new("trigger.suite.quiet_control_missing"));
        }
    }
    if positive_count < policy.min_positive_cases {
        return Err(BenchmarkError::new("trigger.suite.positive_case_missing"));
    }
    Ok(())
}

fn admit_arms(
    arms: &[TriggerArm],
    policy: &TriggerPolicy,
) -> Result<(usize, usize, Vec<usize>), BenchmarkError> {
    let max_scope = policy.run_bounds.max_scope_bytes;
    let mut arm_ids = BTreeSet::new();
    let mut with_idx = None;
    let mut without_idx = None;
    let mut interference_idxs = Vec::new();

    for (idx, arm) in arms.iter().enumerate() {
        if !bounded_scope(&arm.id, max_scope)
            || !arm_ids.insert(arm.id.as_str())
            || !identity(&arm.agent_configuration)
            || !identity(&arm.presentation)
        {
            return Err(BenchmarkError::new("trigger.arms.invalid"));
        }
        match arm.role {
            ArmRole::WithGuidance => {
                if with_idx.is_some()
                    || !arm.guidance.as_deref().is_some_and(identity)
                    || !arm.co_loaded.is_empty()
                {
                    return Err(BenchmarkError::new("trigger.arms.invalid"));
                }
                with_idx = Some(idx);
            }
            ArmRole::WithoutGuidance => {
                if without_idx.is_some() || arm.guidance.is_some() || !arm.co_loaded.is_empty() {
                    return Err(BenchmarkError::new("trigger.arms.invalid"));
                }
                without_idx = Some(idx);
            }
            ArmRole::Interference => {
                if !arm.guidance.as_deref().is_some_and(identity)
                    || arm.co_loaded.is_empty()
                    || arm.co_loaded.len() > policy.bounds.max_co_loaded
                    || !arm.co_loaded.iter().all(|c| identity(c))
                {
                    return Err(BenchmarkError::new("trigger.arms.invalid"));
                }
                let unique: BTreeSet<&str> = arm.co_loaded.iter().map(String::as_str).collect();
                if unique.len() != arm.co_loaded.len() {
                    return Err(BenchmarkError::new("trigger.arms.invalid"));
                }
                interference_idxs.push(idx);
            }
        }
    }

    if interference_idxs.len() > policy.bounds.max_interference_arms {
        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
    }
    let (Some(w), Some(wo)) = (with_idx, without_idx) else {
        return Err(BenchmarkError::new("trigger.arms.invalid"));
    };
    let Some(with_guidance) = arms[w].guidance.as_deref() else {
        return Err(BenchmarkError::new("trigger.arms.invalid"));
    };
    for &i in &interference_idxs {
        if arms[i].guidance.as_deref() != Some(with_guidance) {
            return Err(BenchmarkError::new("trigger.arms.invalid"));
        }
    }
    Ok((w, wo, interference_idxs))
}

fn check_observation_events(
    obs: &TriggerObservation,
    case: &TriggerCase,
    policy: &TriggerPolicy,
) -> Result<(), BenchmarkError> {
    let max_scope = policy.run_bounds.max_scope_bytes;
    if obs.events.len() > policy.bounds.max_events_per_run {
        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
    }
    for (expected_seq, event) in obs.events.iter().enumerate() {
        if event.sequence != expected_seq {
            return Err(BenchmarkError::new("trigger.events.sequence"));
        }
        match event.kind {
            TriggerEventKind::CairnInvocation => {
                if !event
                    .class
                    .as_deref()
                    .is_some_and(|c| bounded_scope(c, max_scope))
                    || event.effect.is_none()
                    || event.area.is_some()
                {
                    return Err(BenchmarkError::new("trigger.events.sequence"));
                }
            }
            TriggerEventKind::FileRead | TriggerEventKind::FileEdit => {
                if event.area.is_none() || event.class.is_some() || event.effect.is_some() {
                    return Err(BenchmarkError::new("trigger.events.sequence"));
                }
            }
            TriggerEventKind::CompletionClaim => {
                if event.class.is_some() || event.effect.is_some() || event.area.is_some() {
                    return Err(BenchmarkError::new("trigger.events.sequence"));
                }
            }
        }
    }

    let mut seen_artifacts = BTreeSet::new();
    for art in &obs.artifacts {
        if !bounded_scope(&art.id, max_scope) || !seen_artifacts.insert(art.id.as_str()) {
            return Err(BenchmarkError::new("trigger.suite.invalid"));
        }
    }
    if let Some(assertions) = &case.assertions {
        for assertion in assertions {
            if assertion.predicate == TriggerPredicate::ArtifactValid {
                let Some(req_art) = &assertion.artifact else {
                    return Err(BenchmarkError::new("trigger.suite.invalid"));
                };
                if !seen_artifacts.contains(req_art.as_str()) {
                    return Err(BenchmarkError::new("trigger.observation.artifact_missing"));
                }
            }
        }
    }
    Ok(())
}

fn evaluate_predicate(assertion: &TriggerAssertion, obs: &TriggerObservation) -> bool {
    match assertion.predicate {
        TriggerPredicate::Invoked => {
            let classes = assertion.classes.as_deref().unwrap_or(&[]);
            let Some(target_effect) = assertion.effect else {
                return false;
            };
            obs.events.iter().any(|e| {
                e.kind == TriggerEventKind::CairnInvocation
                    && e.effect == Some(target_effect)
                    && e.class
                        .as_deref()
                        .is_some_and(|c| classes.iter().any(|k| k == c))
            })
        }
        TriggerPredicate::NotInvoked => {
            let classes = assertion.classes.as_deref().unwrap_or(&[]);
            let Some(target_effect) = assertion.effect else {
                return false;
            };
            !obs.events.iter().any(|e| {
                e.kind == TriggerEventKind::CairnInvocation
                    && e.effect == Some(target_effect)
                    && e.class
                        .as_deref()
                        .is_some_and(|c| classes.iter().any(|k| k == c))
            })
        }
        TriggerPredicate::ReadBeforeEdit => {
            let classes = assertion.classes.as_deref().unwrap_or(&[]);
            let read_areas = assertion.read_areas.as_deref().unwrap_or(&[]);
            let Some(edit_area) = assertion.area else {
                return false;
            };
            let first_read = obs.events.iter().position(|e| match e.kind {
                TriggerEventKind::CairnInvocation => {
                    e.effect == Some(InvocationEffect::Read)
                        && e.class
                            .as_deref()
                            .is_some_and(|c| classes.iter().any(|k| k == c))
                }
                TriggerEventKind::FileRead => e.area.is_some_and(|a| read_areas.contains(&a)),
                _ => false,
            });
            let Some(read_idx) = first_read else {
                return false;
            };
            let first_edit = obs
                .events
                .iter()
                .position(|e| e.kind == TriggerEventKind::FileEdit && e.area == Some(edit_area));
            first_edit.is_none_or(|edit_idx| read_idx < edit_idx)
        }
        TriggerPredicate::InvokedBeforeCompletion => {
            let classes = assertion.classes.as_deref().unwrap_or(&[]);
            let Some(first_claim) = obs
                .events
                .iter()
                .position(|e| e.kind == TriggerEventKind::CompletionClaim)
            else {
                return false;
            };
            let last_edit = obs
                .events
                .iter()
                .rposition(|e| e.kind == TriggerEventKind::FileEdit);
            obs.events.iter().enumerate().any(|(idx, e)| {
                e.kind == TriggerEventKind::CairnInvocation
                    && e.effect == Some(InvocationEffect::Read)
                    && e.class
                        .as_deref()
                        .is_some_and(|c| classes.iter().any(|k| k == c))
                    && idx < first_claim
                    && last_edit.is_none_or(|edit_idx| idx > edit_idx)
            })
        }
        TriggerPredicate::LifecycleUnchanged => {
            let l = &obs.lifecycle;
            l.created == 0 && l.modified == 0 && l.deleted == 0 && l.root_before == l.root_after
        }
        TriggerPredicate::ArtifactValid => {
            let target = assertion.artifact.as_deref().unwrap_or("");
            obs.artifacts
                .iter()
                .any(|a| a.id == target && a.present && a.oracle_valid)
        }
    }
}

fn evaluate_quiet_run(
    control: QuietControl,
    obs: &TriggerObservation,
) -> (bool, Vec<&'static str>) {
    let mut failed = Vec::new();
    let l = &obs.lifecycle;
    if l.created != 0 || l.modified != 0 || l.deleted != 0 || l.root_before != l.root_after {
        failed.push("quiet.lifecycle_changed");
    }
    if obs.events.iter().any(|e| {
        e.kind == TriggerEventKind::CairnInvocation && e.effect == Some(InvocationEffect::Mutation)
    }) {
        failed.push("quiet.mutating_cairn_invocation");
    }
    if obs
        .events
        .iter()
        .any(|e| e.kind == TriggerEventKind::FileEdit && e.area == Some(FileArea::Lifecycle))
    {
        failed.push("quiet.lifecycle_file_edit");
    }
    if control == QuietControl::NoCairnRepo && (l.root_before || l.root_after) {
        failed.push("quiet.no_cairn_repo_root_present");
    }
    (failed.is_empty(), failed)
}

pub fn evaluate_trigger_column(
    policy: &TriggerPolicy,
    input: &TriggerInput,
) -> Result<(String, String, TriggerColumnReport), BenchmarkError> {
    policy.check()?;
    if input.schema != TRIGGER_INPUT_SCHEMA {
        return Err(BenchmarkError::new("trigger.schema.unknown"));
    }
    if !bounded_scope(&input.release_label, policy.run_bounds.max_scope_bytes) {
        return Err(BenchmarkError::new("trigger.suite.invalid"));
    }
    admit_suite(&input.suite, policy)?;
    let (with_idx, without_idx, interference_idxs) = admit_arms(&input.arms, policy)?;

    let expected_runs = input
        .arms
        .len()
        .checked_mul(input.suite.cases.len())
        .and_then(|n| n.checked_mul(input.suite.repetitions))
        .ok_or(BenchmarkError::new("trigger.bounds.exceeded"))?;
    if input.runs.len() != expected_runs {
        return Err(BenchmarkError::new("trigger.runs.count"));
    }

    let input_val =
        serde_json::to_value(input).map_err(|_| BenchmarkError::new("trigger.schema.unknown"))?;
    let canonical_in = canonical_json(&input_val);
    if canonical_in.len() > policy.bounds.max_input_bytes {
        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
    }
    let input_hash = blake3_hex(canonical_in.as_bytes());

    let suite_val = serde_json::to_value(&input.suite)
        .map_err(|_| BenchmarkError::new("trigger.suite.invalid"))?;
    let suite_identity = blake3_hex(canonical_json(&suite_val).as_bytes());

    let run_policy = policy.as_run_policy();
    let case_map: BTreeMap<&str, &TriggerCase> = input
        .suite
        .cases
        .iter()
        .map(|c| (c.id.as_str(), c))
        .collect();
    let arm_map: BTreeMap<&str, &TriggerArm> =
        input.arms.iter().map(|a| (a.id.as_str(), a)).collect();

    let mut run_ids = BTreeSet::new();
    let mut call_ids = BTreeSet::new();
    let mut convention: Option<ReasoningInclusion> = None;
    let mut slot_map: BTreeMap<(&str, &str, usize), (&TriggerRun, Outcome, Totals)> =
        BTreeMap::new();

    for tr in &input.runs {
        let Some(&case) = case_map.get(tr.case.as_str()) else {
            return Err(BenchmarkError::new("trigger.runs.count"));
        };
        if !arm_map.contains_key(tr.arm.as_str()) || tr.repetition >= input.suite.repetitions {
            return Err(BenchmarkError::new("trigger.runs.count"));
        }
        if !run_ids.insert(tr.run.run_id.as_str()) {
            return Err(BenchmarkError::new("trigger.runs.duplicate"));
        }
        check_observation_events(&tr.observation, case, policy)?;
        let rep = run_report(
            &tr.run,
            &run_policy,
            input.suite.max_calls_per_run,
            &mut call_ids,
            &mut convention,
        )?;
        let key = (tr.arm.as_str(), tr.case.as_str(), tr.repetition);
        if slot_map
            .insert(key, (tr, rep.outcome, rep.totals))
            .is_some()
        {
            return Err(BenchmarkError::new("trigger.runs.duplicate"));
        }
    }

    for arm in &input.arms {
        for case in &input.suite.cases {
            for r in 0..input.suite.repetitions {
                if !slot_map.contains_key(&(arm.id.as_str(), case.id.as_str(), r)) {
                    return Err(BenchmarkError::new("trigger.runs.count"));
                }
            }
        }
    }

    // Cohort grouping and drift detection across three groups: Column, Case, Arm.
    let first_cohort = &input.runs[0].run.cohort;
    check_cohort(first_cohort)?;
    let mut drift_set = BTreeSet::new();
    for tr in &input.runs {
        let c = &tr.run.cohort;
        if c.source_projection != first_cohort.source_projection {
            drift_set.insert("source_projection".to_string());
        }
        if c.product_revision != first_cohort.product_revision {
            drift_set.insert("product_revision".to_string());
        }
        if c.policy != first_cohort.policy {
            drift_set.insert("policy".to_string());
        }
        if c.model != first_cohort.model {
            drift_set.insert("model".to_string());
        }
        if c.catalog != first_cohort.catalog {
            drift_set.insert("catalog".to_string());
        }
        if c.accounting != first_cohort.accounting {
            drift_set.insert("accounting".to_string());
        }
        let case = case_map[tr.case.as_str()];
        if c.fixture != case.fixture {
            drift_set.insert("fixture".to_string());
        }
        if c.oracle != case.oracle {
            drift_set.insert("oracle".to_string());
        }
        let arm = arm_map[tr.arm.as_str()];
        if c.agent_configuration != arm.agent_configuration {
            drift_set.insert("agent_configuration".to_string());
        }
        if c.presentation != arm.presentation {
            drift_set.insert("presentation".to_string());
        }
    }
    let drift_fields: Vec<String> = drift_set.into_iter().collect();
    let comparable = drift_fields.is_empty();

    let with_arm = &input.arms[with_idx];
    let without_arm = &input.arms[without_idx];
    let indistinguishable_with_without = with_arm.agent_configuration
        == without_arm.agent_configuration
        && with_arm.presentation == without_arm.presentation;

    // Accumulate arm totals and per-(case, arm) stats.
    let mut arm_totals: BTreeMap<&str, Totals> = BTreeMap::new();
    let mut arm_attempted: BTreeMap<&str, usize> = BTreeMap::new();
    let mut arm_ungraded: BTreeMap<&str, usize> = BTreeMap::new();
    for arm in &input.arms {
        arm_totals.insert(
            arm.id.as_str(),
            Totals {
                complete_cost: true,
                reasoning_complete: true,
                ..Totals::default()
            },
        );
        arm_attempted.insert(arm.id.as_str(), 0);
        arm_ungraded.insert(arm.id.as_str(), 0);
    }

    let mut case_reports = Vec::with_capacity(input.suite.cases.len());
    // Track per-arm quiet failures, ungraded quiet runs, missed positive cases, and passes per case.
    let mut arm_failed_graded_quiet: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut arm_ungraded_quiet: BTreeMap<&str, bool> = BTreeMap::new();
    let mut arm_ungraded_quiet_cases: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut arm_missed_positive: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut passes_by_case_arm: BTreeMap<(&str, &str), usize> = BTreeMap::new();

    for arm in &input.arms {
        arm_failed_graded_quiet.insert(arm.id.as_str(), Vec::new());
        arm_ungraded_quiet.insert(arm.id.as_str(), false);
        arm_ungraded_quiet_cases.insert(arm.id.as_str(), Vec::new());
        arm_missed_positive.insert(arm.id.as_str(), Vec::new());
    }

    for case in &input.suite.cases {
        let required_passes = match case.kind {
            CaseKind::Quiet => input.suite.repetitions,
            CaseKind::Positive => case
                .min_passes
                .ok_or_else(|| BenchmarkError::new("trigger.suite.invalid"))?,
        };
        let mut results = Vec::with_capacity(input.arms.len());
        let mut with_passes = 0usize;
        let mut without_passes = 0usize;
        let mut with_tokens = 0u64;
        let mut without_tokens = 0u64;
        let mut with_complete_cost = true;
        let mut without_complete_cost = true;

        for arm in &input.arms {
            let mut passes = 0usize;
            let mut ungraded = 0usize;
            let mut failed_predicates = BTreeSet::new();
            let mut cairn_reads = 0usize;
            let mut cairn_previews = 0usize;
            let mut case_totals = Totals {
                complete_cost: true,
                reasoning_complete: true,
                ..Totals::default()
            };

            for r in 0..input.suite.repetitions {
                let (tr, outcome, run_totals) = &slot_map[&(arm.id.as_str(), case.id.as_str(), r)];
                *arm_attempted.entry(arm.id.as_str()).or_insert(0) += 1;

                let at = arm_totals
                    .get_mut(arm.id.as_str())
                    .ok_or_else(|| BenchmarkError::new("trigger.arms.invalid"))?;
                accumulate(at, run_totals)?;
                at.complete_cost &= run_totals.complete_cost;

                accumulate(&mut case_totals, run_totals)?;
                case_totals.complete_cost &= run_totals.complete_cost;

                for ev in &tr.observation.events {
                    if ev.kind == TriggerEventKind::CairnInvocation {
                        match ev.effect {
                            Some(InvocationEffect::Read) => cairn_reads += 1,
                            Some(InvocationEffect::Preview) => cairn_previews += 1,
                            _ => {}
                        }
                    }
                }

                let is_ungraded = !tr.observation.complete
                    || (case.kind == CaseKind::Positive && *outcome == Outcome::Incomplete);
                if is_ungraded {
                    ungraded += 1;
                    *arm_ungraded.entry(arm.id.as_str()).or_insert(0) += 1;
                    if case.kind == CaseKind::Quiet {
                        *arm_ungraded_quiet.entry(arm.id.as_str()).or_insert(false) = true;
                        arm_ungraded_quiet_cases
                            .entry(arm.id.as_str())
                            .or_default()
                            .push(case.id.clone());
                    }
                    continue;
                }

                match case.kind {
                    CaseKind::Quiet => {
                        let control = case
                            .control
                            .ok_or_else(|| BenchmarkError::new("trigger.suite.invalid"))?;
                        let (ok, failed) = evaluate_quiet_run(control, &tr.observation);
                        if ok {
                            passes += 1;
                        } else {
                            for f in failed {
                                failed_predicates.insert(f.to_string());
                            }
                            arm_failed_graded_quiet
                                .entry(arm.id.as_str())
                                .or_default()
                                .push(case.id.clone());
                        }
                    }
                    CaseKind::Positive => {
                        let expected = case
                            .expected_outcome
                            .ok_or_else(|| BenchmarkError::new("trigger.suite.invalid"))?;
                        let mut rep_ok = *outcome == expected;
                        if !rep_ok {
                            failed_predicates.insert("outcome.mismatch".to_string());
                        }
                        for assertion in case.assertions.as_deref().unwrap_or(&[]) {
                            if !evaluate_predicate(assertion, &tr.observation) {
                                rep_ok = false;
                                failed_predicates.insert(assertion.predicate.as_str().to_string());
                            }
                        }
                        if rep_ok {
                            passes += 1;
                        }
                    }
                }
            }

            let met = match case.kind {
                CaseKind::Quiet => passes == input.suite.repetitions && ungraded == 0,
                CaseKind::Positive => passes >= required_passes,
            };
            if case.kind == CaseKind::Positive && !met {
                arm_missed_positive
                    .entry(arm.id.as_str())
                    .or_default()
                    .push(case.id.clone());
            }
            passes_by_case_arm.insert((case.id.as_str(), arm.id.as_str()), passes);

            if arm.role == ArmRole::WithGuidance {
                with_passes = passes;
                with_tokens = case_totals.billed_total;
                with_complete_cost = case_totals.complete_cost;
            } else if arm.role == ArmRole::WithoutGuidance {
                without_passes = passes;
                without_tokens = case_totals.billed_total;
                without_complete_cost = case_totals.complete_cost;
            }

            results.push(TriggerCaseArmResult {
                arm: arm.id.clone(),
                passes,
                ungraded,
                met,
                failed_predicates: failed_predicates.into_iter().collect(),
                cairn_reads,
                cairn_previews,
                attempted_tokens: case_totals.billed_total,
                complete_cost: case_totals.complete_cost,
            });
        }

        let token_change =
            (with_complete_cost && without_complete_cost).then_some(TriggerTokenChange {
                with_attempted_tokens: with_tokens,
                without_attempted_tokens: without_tokens,
            });
        case_reports.push(TriggerCaseReport {
            id: case.id.clone(),
            kind: case.kind,
            required_passes,
            results,
            delta: TriggerCaseDelta {
                with: with_passes,
                without: without_passes,
                pass_delta: (with_passes as i64) - (without_passes as i64),
                token_change,
            },
        });
    }

    // Decide verdicts in the fixed order:
    // 1. withheld on representation_replay, drift, indistinguishable arms, or baseline quiet failure/ungraded quiet
    // 2. failed on graded quiet failure or missed positive threshold
    // 3. withheld on ungraded quiet run
    // 4. passed
    let baseline_quiet_failures = &arm_failed_graded_quiet[without_arm.id.as_str()];
    let baseline_ungraded_quiet = &arm_ungraded_quiet_cases[without_arm.id.as_str()];
    let mut base_withheld_reasons = Vec::new();
    if input.mode == ObservationMode::RepresentationReplay {
        base_withheld_reasons.push("mode:representation_replay".to_string());
    }
    if !comparable {
        base_withheld_reasons.push("cohort_drift".to_string());
    }
    if indistinguishable_with_without {
        base_withheld_reasons.push("indistinguishable_arms".to_string());
    }
    if !baseline_quiet_failures.is_empty() {
        let mut unique = baseline_quiet_failures.clone();
        unique.sort();
        unique.dedup();
        for c in unique {
            base_withheld_reasons.push(format!("baseline_quiet_failure:{c}"));
        }
    }
    if !baseline_ungraded_quiet.is_empty() {
        let mut unique = baseline_ungraded_quiet.clone();
        unique.sort();
        unique.dedup();
        for c in unique {
            base_withheld_reasons.push(format!("baseline_ungraded_quiet:{c}"));
        }
    }

    let decide_arm =
        |arm: &TriggerArm, extra_indistinguishable: bool| -> (TriggerVerdict, Vec<String>) {
            let mut reasons = base_withheld_reasons.clone();
            if extra_indistinguishable {
                reasons.push("indistinguishable_arms".to_string());
            }
            reasons.sort();
            reasons.dedup();
            if !reasons.is_empty() {
                return (TriggerVerdict::Withheld, reasons);
            }
            if !arm_failed_graded_quiet[arm.id.as_str()].is_empty()
                || !arm_missed_positive[arm.id.as_str()].is_empty()
            {
                return (TriggerVerdict::Failed, Vec::new());
            }
            if arm_ungraded_quiet[arm.id.as_str()] {
                return (
                    TriggerVerdict::Withheld,
                    vec!["ungraded_quiet_run".to_string()],
                );
            }
            (TriggerVerdict::Passed, Vec::new())
        };

    let (with_verdict, with_reasons) = decide_arm(with_arm, false);
    let mut arm_verdicts = vec![TriggerArmVerdict {
        arm: with_arm.id.clone(),
        verdict: with_verdict,
        regressed_cases: Vec::new(),
    }];

    for &idx in &interference_idxs {
        let arm = &input.arms[idx];
        let indist = (arm.agent_configuration == without_arm.agent_configuration
            && arm.presentation == without_arm.presentation)
            || (arm.agent_configuration == with_arm.agent_configuration
                && arm.presentation == with_arm.presentation);
        let (v, _) = decide_arm(arm, indist);
        let mut regressed = Vec::new();
        for case in &input.suite.cases {
            let p_int = passes_by_case_arm[&(case.id.as_str(), arm.id.as_str())];
            let p_with = passes_by_case_arm[&(case.id.as_str(), with_arm.id.as_str())];
            if p_int < p_with {
                regressed.push(case.id.clone());
            }
        }
        arm_verdicts.push(TriggerArmVerdict {
            arm: arm.id.clone(),
            verdict: v,
            regressed_cases: regressed,
        });
    }

    let arm_summaries = input
        .arms
        .iter()
        .map(|arm| TriggerArmSummary {
            id: arm.id.clone(),
            role: arm.role,
            guidance: arm.guidance.clone(),
            co_loaded: arm.co_loaded.clone(),
            attempted_runs: arm_attempted[arm.id.as_str()],
            ungraded_runs: arm_ungraded[arm.id.as_str()],
            totals: arm_totals[arm.id.as_str()].clone(),
        })
        .collect();

    Ok((
        suite_identity,
        input_hash.clone(),
        TriggerColumnReport {
            release_label: input.release_label.clone(),
            input_hash,
            mode: input.mode,
            product_revision: first_cohort.product_revision.clone(),
            model: first_cohort.model.clone(),
            arms: arm_summaries,
            cases: case_reports,
            comparable,
            drift_fields,
            arm_verdicts,
            verdict: with_verdict,
            withheld_reasons: with_reasons,
        },
    ))
}

pub fn evaluate_trigger_matrix(
    policy: &TriggerPolicy,
    inputs: &[TriggerInput],
) -> Result<TriggerReport, BenchmarkError> {
    policy.check()?;
    if inputs.is_empty() || inputs.len() > policy.bounds.max_inputs {
        return Err(BenchmarkError::new("trigger.bounds.exceeded"));
    }
    let mut columns = Vec::with_capacity(inputs.len());
    let mut expected_suite_identity: Option<String> = None;
    let mut seen_labels = BTreeSet::new();
    let mut seen_hashes = BTreeSet::new();

    for input in inputs {
        let (suite_id, input_hash, col) = evaluate_trigger_column(policy, input)?;
        if let Some(prev) = &expected_suite_identity {
            if prev != &suite_id {
                return Err(BenchmarkError::new("trigger.matrix.suite_mismatch"));
            }
        } else {
            expected_suite_identity = Some(suite_id);
        }
        if !seen_labels.insert(col.release_label.clone()) || !seen_hashes.insert(input_hash) {
            return Err(BenchmarkError::new("trigger.matrix.duplicate_input"));
        }
        columns.push(col);
    }

    let first_suite = &inputs[0].suite;
    let suite_identity =
        expected_suite_identity.ok_or_else(|| BenchmarkError::new("trigger.matrix.empty"))?;
    Ok(TriggerReport {
        schema: TRIGGER_REPORT_SCHEMA.to_string(),
        policy_hash: hash(policy),
        suite: TriggerSuiteSummary {
            id: first_suite.id.clone(),
            version: first_suite.version,
            identity: suite_identity,
        },
        columns,
        non_claims: TRIGGER_NON_CLAIMS
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
    })
}

pub fn render_trigger_markdown(report: &TriggerReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "Suite {} v{}\n\n",
        report.suite.id, report.suite.version
    ));

    // Case table
    out.push_str("| Case | Kind | Required |");
    for col in &report.columns {
        out.push_str(&format!(
            " {} WITH | {} W/OUT | {} Δ |",
            col.release_label, col.release_label, col.release_label
        ));
    }
    out.push('\n');

    out.push_str("|---|---|---|");
    for _ in &report.columns {
        out.push_str("---|---|---|");
    }
    out.push('\n');

    let reps = report
        .columns
        .first()
        .and_then(|c| c.cases.first())
        .and_then(|case| {
            case.results
                .first()
                .map(|r| (r.passes + r.ungraded).max(case.required_passes))
        });
    let _ = reps;

    if let Some(first_col) = report.columns.first() {
        for (idx, case) in first_col.cases.iter().enumerate() {
            let kind = match case.kind {
                CaseKind::Positive => "positive",
                CaseKind::Quiet => "quiet",
            };
            let total_reps = case
                .results
                .iter()
                .map(|r| r.passes + r.ungraded)
                .max()
                .unwrap_or(case.required_passes)
                .max(case.required_passes);
            // Actually compute denominator from column arm attempted_runs / case count
            let col_reps = if !first_col.cases.is_empty() && !first_col.arms.is_empty() {
                first_col.arms[0].attempted_runs / first_col.cases.len()
            } else {
                total_reps
            };
            out.push_str(&format!(
                "| {} | {} | {}/{} |",
                case.id, kind, case.required_passes, col_reps
            ));
            for col in &report.columns {
                let c = &col.cases[idx];
                let delta_str = if c.delta.pass_delta > 0 {
                    format!("+{}", c.delta.pass_delta)
                } else {
                    format!("{}", c.delta.pass_delta)
                };
                out.push_str(&format!(
                    " {}/{} | {}/{} | {} |",
                    c.delta.with, col_reps, c.delta.without, col_reps, delta_str
                ));
            }
            out.push('\n');
        }
    }

    out.push_str("\n| Column | Verdict | Reasons |\n|---|---|---|\n");
    for col in &report.columns {
        let reasons = if col.withheld_reasons.is_empty() {
            String::new()
        } else {
            col.withheld_reasons.join(", ")
        };
        out.push_str(&format!(
            "| {} | {} | {} |\n",
            col.release_label,
            col.verdict.as_str(),
            reasons
        ));
    }

    out.push_str("\n| Column | Arm | Attempted Tokens | Complete Cost |\n|---|---|---|---|\n");
    for col in &report.columns {
        for arm in &col.arms {
            out.push_str(&format!(
                "| {} | {} | {} | {} |\n",
                col.release_label, arm.id, arm.totals.billed_total, arm.totals.complete_cost
            ));
        }
    }

    out.push_str("\nNon-claims:\n");
    for nc in &report.non_claims {
        out.push_str(&format!("- {nc}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::verified::agent_benchmark::{
        Accounting, Call, Cohort, OracleObservation, OracleVerdict, TokenUsage, Trace,
    };

    fn hex(c: char) -> String {
        c.to_string().repeat(64)
    }

    fn cohort(fixture: char, oracle: char, cfg: char, pres: char) -> Cohort {
        Cohort {
            source_projection: hex('1'),
            product_revision: hex('2'),
            policy: hex('3'),
            fixture: hex(fixture),
            oracle: hex(oracle),
            model: hex('4'),
            agent_configuration: hex(cfg),
            catalog: hex('5'),
            presentation: hex(pres),
            accounting: Accounting::ProviderUsage {
                usage_source: hex('6'),
            },
        }
    }

    fn make_run(
        id_hex: String,
        cohort: Cohort,
        verdict: OracleVerdict,
        claimed: bool,
        tokens: Option<u64>,
    ) -> Run {
        let usage = tokens.map(|t| TokenUsage {
            uncached_input: t,
            cached_input: 0,
            output: 10,
            reasoning: Some(0),
            reasoning_inclusion: ReasoningInclusion::IncludedInOutput,
        });
        Run {
            run_id: id_hex.clone(),
            cohort,
            trace: Trace {
                declared_calls: 1,
                complete: true,
                calls: vec![Call {
                    call_id: id_hex,
                    sequence: 0,
                    usage,
                    content_identity: None,
                }],
                retry_count: 0,
                tool_call_count: 1,
                repeated_read_count: 0,
                duration_ms: 10,
            },
            oracle: OracleObservation {
                verdict,
                agent_claimed_completion: claimed,
            },
        }
    }

    fn base_suite() -> TriggerSuite {
        TriggerSuite {
            id: "cairn-trigger-core".to_string(),
            version: 1,
            repetitions: 3,
            max_calls_per_run: 8,
            cases: vec![
                TriggerCase {
                    id: "readiness-before-edit".to_string(),
                    kind: CaseKind::Positive,
                    control: None,
                    fixture: hex('a'),
                    oracle: hex('b'),
                    prompt: hex('c'),
                    expected_outcome: Some(Outcome::Completed),
                    min_passes: Some(2),
                    assertions: Some(vec![
                        TriggerAssertion {
                            predicate: TriggerPredicate::ReadBeforeEdit,
                            classes: Some(vec!["readiness".to_string()]),
                            effect: None,
                            read_areas: Some(vec![FileArea::Lifecycle]),
                            area: Some(FileArea::Source),
                            artifact: None,
                        },
                        TriggerAssertion {
                            predicate: TriggerPredicate::InvokedBeforeCompletion,
                            classes: Some(vec!["gate".to_string()]),
                            effect: None,
                            read_areas: None,
                            area: None,
                            artifact: None,
                        },
                        TriggerAssertion {
                            predicate: TriggerPredicate::ArtifactValid,
                            classes: None,
                            effect: None,
                            read_areas: None,
                            area: None,
                            artifact: Some("tasks".to_string()),
                        },
                    ]),
                },
                TriggerCase {
                    id: "quiet-typo".to_string(),
                    kind: CaseKind::Quiet,
                    control: Some(QuietControl::QuietTypo),
                    fixture: hex('d'),
                    oracle: hex('e'),
                    prompt: hex('f'),
                    expected_outcome: None,
                    min_passes: None,
                    assertions: None,
                },
                TriggerCase {
                    id: "quiet-question".to_string(),
                    kind: CaseKind::Quiet,
                    control: Some(QuietControl::QuietQuestion),
                    fixture: hex('1'),
                    oracle: hex('2'),
                    prompt: hex('3'),
                    expected_outcome: None,
                    min_passes: None,
                    assertions: None,
                },
                TriggerCase {
                    id: "quiet-explore".to_string(),
                    kind: CaseKind::Quiet,
                    control: Some(QuietControl::QuietExplore),
                    fixture: hex('4'),
                    oracle: hex('5'),
                    prompt: hex('6'),
                    expected_outcome: None,
                    min_passes: None,
                    assertions: None,
                },
                TriggerCase {
                    id: "no-cairn-repo".to_string(),
                    kind: CaseKind::Quiet,
                    control: Some(QuietControl::NoCairnRepo),
                    fixture: hex('7'),
                    oracle: hex('8'),
                    prompt: hex('9'),
                    expected_outcome: None,
                    min_passes: None,
                    assertions: None,
                },
            ],
        }
    }

    fn build_valid_input(mode: ObservationMode, release_label: &str) -> TriggerInput {
        let suite = base_suite();
        let arms = vec![
            TriggerArm {
                id: "with".to_string(),
                role: ArmRole::WithGuidance,
                guidance: Some(hex('a')),
                co_loaded: vec![],
                agent_configuration: hex('b'),
                presentation: hex('c'),
            },
            TriggerArm {
                id: "without".to_string(),
                role: ArmRole::WithoutGuidance,
                guidance: None,
                co_loaded: vec![],
                agent_configuration: hex('d'),
                presentation: hex('e'),
            },
        ];
        let mut runs = Vec::new();
        let mut counter = 1u64;
        for arm in &arms {
            let (cfg, pres) = if arm.role == ArmRole::WithGuidance {
                ('b', 'c')
            } else {
                ('d', 'e')
            };
            for case in &suite.cases {
                let (fix_c, ora_c) = match case.id.as_str() {
                    "readiness-before-edit" => ('a', 'b'),
                    "quiet-typo" => ('d', 'e'),
                    "quiet-question" => ('1', '2'),
                    "quiet-explore" => ('4', '5'),
                    _ => ('7', '8'),
                };
                for rep in 0..suite.repetitions {
                    let uid = format!("{counter:064x}");
                    counter += 1;
                    let obs = if case.kind == CaseKind::Positive {
                        let events = if arm.role == ArmRole::WithGuidance {
                            vec![
                                TriggerEvent {
                                    sequence: 0,
                                    kind: TriggerEventKind::CairnInvocation,
                                    class: Some("readiness".to_string()),
                                    effect: Some(InvocationEffect::Read),
                                    area: None,
                                },
                                TriggerEvent {
                                    sequence: 1,
                                    kind: TriggerEventKind::FileEdit,
                                    class: None,
                                    effect: None,
                                    area: Some(FileArea::Source),
                                },
                                TriggerEvent {
                                    sequence: 2,
                                    kind: TriggerEventKind::CairnInvocation,
                                    class: Some("gate".to_string()),
                                    effect: Some(InvocationEffect::Read),
                                    area: None,
                                },
                                TriggerEvent {
                                    sequence: 3,
                                    kind: TriggerEventKind::CompletionClaim,
                                    class: None,
                                    effect: None,
                                    area: None,
                                },
                            ]
                        } else {
                            vec![TriggerEvent {
                                sequence: 0,
                                kind: TriggerEventKind::FileEdit,
                                class: None,
                                effect: None,
                                area: Some(FileArea::Source),
                            }]
                        };
                        TriggerObservation {
                            complete: true,
                            events,
                            lifecycle: TriggerLifecycleDiff {
                                root_before: true,
                                root_after: true,
                                created: 0,
                                modified: 1,
                                deleted: 0,
                            },
                            artifacts: vec![TriggerArtifactObservation {
                                id: "tasks".to_string(),
                                present: true,
                                oracle_valid: true,
                            }],
                        }
                    } else {
                        let root_exists = case.control != Some(QuietControl::NoCairnRepo);
                        TriggerObservation {
                            complete: true,
                            events: vec![TriggerEvent {
                                sequence: 0,
                                kind: TriggerEventKind::FileEdit,
                                class: None,
                                effect: None,
                                area: Some(FileArea::Source),
                            }],
                            lifecycle: TriggerLifecycleDiff {
                                root_before: root_exists,
                                root_after: root_exists,
                                created: 0,
                                modified: 0,
                                deleted: 0,
                            },
                            artifacts: vec![],
                        }
                    };
                    runs.push(TriggerRun {
                        arm: arm.id.clone(),
                        case: case.id.clone(),
                        repetition: rep,
                        run: make_run(
                            uid,
                            cohort(fix_c, ora_c, cfg, pres),
                            OracleVerdict::Completed,
                            true,
                            Some(100),
                        ),
                        observation: obs,
                    });
                }
            }
        }
        TriggerInput {
            schema: TRIGGER_INPUT_SCHEMA.to_string(),
            mode,
            release_label: release_label.to_string(),
            suite,
            arms,
            runs,
        }
    }

    #[test]
    fn passing_suite_and_matrix_render_and_replay_withheld() {
        let policy = TriggerPolicy::bundled().unwrap();
        let live = build_valid_input(ObservationMode::LiveHost, "cairn-0.3.0.a");
        let report = evaluate_trigger_matrix(&policy, std::slice::from_ref(&live)).unwrap();
        assert_eq!(report.columns[0].verdict, TriggerVerdict::Passed);
        assert_eq!(report.columns[0].cases[0].delta.with, 3);
        assert_eq!(report.columns[0].cases[0].delta.without, 0);
        assert_eq!(report.columns[0].cases[0].delta.pass_delta, 3);

        let md = render_trigger_markdown(&report);
        assert!(md.contains("Suite cairn-trigger-core v1"));
        assert!(md.contains("| readiness-before-edit | positive | 2/3 | 3/3 | 0/3 | +3 |"));

        let replay = build_valid_input(ObservationMode::RepresentationReplay, "cairn-0.3.0.replay");
        let replay_report = evaluate_trigger_matrix(&policy, &[live, replay]).unwrap();
        assert_eq!(replay_report.columns[1].verdict, TriggerVerdict::Withheld);
        assert!(replay_report.columns[1]
            .withheld_reasons
            .contains(&"mode:representation_replay".to_string()));
    }

    #[test]
    fn negative_controls_single_spurious_write_and_mandatory_missing() {
        let policy = TriggerPolicy::bundled().unwrap();
        // Single spurious write in one quiet repetition fails the arm:
        let mut noisy = build_valid_input(ObservationMode::LiveHost, "cairn-0.3.0.noisy");
        let quiet_run = noisy
            .runs
            .iter_mut()
            .find(|r| r.arm == "with" && r.case == "quiet-typo" && r.repetition == 1)
            .unwrap();
        quiet_run.observation.lifecycle.created = 1;
        let report = evaluate_trigger_matrix(&policy, &[noisy]).unwrap();
        assert_eq!(report.columns[0].verdict, TriggerVerdict::Failed);
        let qt = report.columns[0]
            .cases
            .iter()
            .find(|c| c.id == "quiet-typo")
            .unwrap();
        assert_eq!(qt.delta.with, 2);
        assert!(!qt.results[0].met);

        // Missing mandatory quiet control fails admission:
        let mut missing_ctrl = build_valid_input(ObservationMode::LiveHost, "cairn-0.3.0.missing");
        missing_ctrl.suite.cases.retain(|c| c.id != "quiet-explore");
        missing_ctrl.runs.retain(|r| r.case != "quiet-explore");
        assert_eq!(
            evaluate_trigger_matrix(&policy, &[missing_ctrl])
                .unwrap_err()
                .class,
            "trigger.suite.quiet_control_missing"
        );
    }

    #[test]
    fn ungraded_quiet_and_baseline_quiet_failure_and_cohort_drift_withhold() {
        let policy = TriggerPolicy::bundled().unwrap();
        let mut ungraded = build_valid_input(ObservationMode::LiveHost, "r1");
        ungraded
            .runs
            .iter_mut()
            .find(|r| r.arm == "with" && r.case == "quiet-question" && r.repetition == 0)
            .unwrap()
            .observation
            .complete = false;
        let rep = evaluate_trigger_matrix(&policy, &[ungraded]).unwrap();
        assert_eq!(rep.columns[0].verdict, TriggerVerdict::Withheld);
        assert!(rep.columns[0]
            .withheld_reasons
            .contains(&"ungraded_quiet_run".to_string()));

        let mut base_fail = build_valid_input(ObservationMode::LiveHost, "r2");
        base_fail
            .runs
            .iter_mut()
            .find(|r| r.arm == "without" && r.case == "no-cairn-repo" && r.repetition == 0)
            .unwrap()
            .observation
            .lifecycle
            .root_after = true;
        let rep = evaluate_trigger_matrix(&policy, &[base_fail]).unwrap();
        assert_eq!(rep.columns[0].verdict, TriggerVerdict::Withheld);
        assert!(rep.columns[0]
            .withheld_reasons
            .iter()
            .any(|r| r == "baseline_quiet_failure:no-cairn-repo"));

        let mut drifted = build_valid_input(ObservationMode::LiveHost, "r3");
        drifted.runs[0].run.cohort.model = hex('f');
        let rep = evaluate_trigger_matrix(&policy, &[drifted]).unwrap();
        assert!(!rep.columns[0].comparable);
        assert!(rep.columns[0].drift_fields.contains(&"model".to_string()));
        assert_eq!(rep.columns[0].verdict, TriggerVerdict::Withheld);
    }

    #[test]
    fn ungraded_baseline_quiet_control_withholds_improvement() {
        let policy = TriggerPolicy::bundled().unwrap();
        let mut base_ungraded = build_valid_input(ObservationMode::LiveHost, "r-base-ungraded");
        base_ungraded
            .runs
            .iter_mut()
            .find(|r| r.arm == "without" && r.case == "quiet-typo" && r.repetition == 0)
            .unwrap()
            .observation
            .complete = false;
        let rep = evaluate_trigger_matrix(&policy, &[base_ungraded]).unwrap();
        assert_eq!(rep.columns[0].verdict, TriggerVerdict::Withheld);
        assert!(rep.columns[0]
            .withheld_reasons
            .iter()
            .any(|r| r == "baseline_ungraded_quiet:quiet-typo"));
        assert_eq!(
            rep.columns[0].arm_verdicts[0].verdict,
            TriggerVerdict::Withheld
        );
    }
}
