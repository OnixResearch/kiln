//! Intake profile, cohort identities, source facts, context, and readiness facts.

pub const SELECTED_WORK_CONTRACT_SCHEMA: &str = "kiln.selected-work-contract.v1";
pub const OBLIGATION_GUIDANCE_SCHEMA: &str = "kiln.obligation-guidance.v1";
pub const SELECTED_WORK_DISPLAY_SCHEMA: &str = "kiln.selected-work-display.v1";
/// Retained superseded contracts and transitions per campaign member.
pub const MAX_SELECTED_WORK_HISTORY: usize = 64;
/// Canonical check observations considered for one completion decision.
pub const MAX_CHECK_OBSERVATIONS: usize = 1_024;
/// Owner that resolves a stale or changed cohort: the campaign replans.
pub const REPLAN_OWNER: &str = "campaign-policy";
/// Owner of canonical checks and authoritative completion.
pub const VERIFICATION_OWNER: &str = "verification-owner";
/// Owner of producer lifecycle and obligation selection.
pub const LIFECYCLE_OWNER: &str = "cairn-lifecycle-owner";

/// How work entered Kiln. The legacy multi-projection reader stays available
/// only under its explicit compatibility profile.
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    Ord,
    PartialEq,
    PartialOrd,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum IntakeProfile {
    /// One versioned typed selected-work snapshot.
    TypedSnapshotV1,
    /// The pre-snapshot readiness/intake projections. Existing profiles that
    /// do not name an intake keep this profile; it never claims typed
    /// obligations.
    #[default]
    LegacyReadinessCompatibility,
}

/// The producer's eight cohort identities.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectedWorkCohort {
    pub source: crate::types::ContentId,
    pub intent: crate::types::ContentId,
    pub context: crate::types::ContentId,
    pub verification_subject: crate::types::ContentId,
    pub dependencies: crate::types::ContentId,
    pub obligations: crate::types::ContentId,
    pub selection: crate::types::ContentId,
    pub observation: crate::types::ContentId,
}

#[derive(
    Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum CohortField {
    Source,
    Intent,
    Context,
    VerificationSubject,
    Dependencies,
    Obligations,
    Selection,
    Observation,
    Policy,
    Profile,
    Target,
}

impl CohortField {
    /// Fields whose change invalidates an attempt's contract rather than only
    /// its latest evaluation.
    #[must_use]
    pub const fn requires_replan(self) -> bool {
        !matches!(self, Self::Obligations | Self::Observation)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkSelection {
    pub change: alloc::string::String,
    pub task: Option<alloc::string::String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRevisionKind {
    Exact,
    Projection,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceRootKind {
    Lifecycle,
    Repository,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactStatus {
    Present,
    Missing,
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceArtifactFact {
    pub root: SourceRootKind,
    pub path: alloc::string::String,
    pub bytes: u64,
    pub content: crate::types::ContentId,
    pub status: ArtifactStatus,
}

/// Exact native source/store revision and the selected artifact manifest.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFacts {
    pub revision_kind: SourceRevisionKind,
    pub revision: alloc::string::String,
    pub artifacts: alloc::vec::Vec<SourceArtifactFact>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactState {
    Ready,
    Blocked,
    Unavailable,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyFact {
    pub task: alloc::string::String,
    pub prerequisite: alloc::string::String,
    pub state: FactState,
    pub identity: crate::types::ContentId,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CompletionInputs {
    pub state: FactState,
    pub contract: Option<crate::types::ContentId>,
    pub results: Option<crate::types::ContentId>,
    pub subject: Option<crate::types::ContentId>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextEntryFact {
    pub id: alloc::string::String,
    pub authority: alloc::string::String,
    pub source_root: Option<alloc::string::String>,
    pub path: Option<alloc::string::String>,
    pub status: FactState,
    pub content: Option<crate::types::ContentId>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextFacts {
    pub selection: crate::types::ContentId,
    pub portable: crate::types::ContentId,
    pub entries: alloc::vec::Vec<ContextEntryFact>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageState {
    Ready,
    Blocked,
    Unavailable,
    NotApplicable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageReadiness {
    pub stage: alloc::string::String,
    pub state: StageState,
    pub decision: crate::types::ContentId,
}

/// A producer blocker with its stable identifier; never reworded by Kiln.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StableBlocker {
    pub id: alloc::string::String,
    pub stage: alloc::string::String,
    pub code: alloc::string::String,
    pub target: alloc::string::String,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadinessFacts {
    pub receipt: crate::types::ContentId,
    pub input: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub source: crate::types::ContentId,
    pub evidence: crate::types::ContentId,
    pub valid: bool,
    pub classification: alloc::string::String,
    pub stages: alloc::vec::Vec<StageReadiness>,
    pub blockers: alloc::vec::Vec<StableBlocker>,
    /// Advisory action identifiers only; they never grant execution.
    pub advisory_actions: alloc::vec::Vec<alloc::string::String>,
}
