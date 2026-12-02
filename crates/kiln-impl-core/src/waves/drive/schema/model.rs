#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberObservation {
    pub member: alloc::string::String,
    pub stage: crate::waves::drive::schema::spec::MemberStage,
    pub enumeration: crate::waves::drive::schema::spec::EnumerationState,
    pub source_identity: Option<crate::types::ContentId>,
    pub policy_identity: crate::types::ContentId,
    pub subject_identity: Option<crate::types::ContentId>,
    pub integration_target_identity: Option<crate::types::ContentId>,
    pub profile_identity: crate::types::ContentId,
    pub dependencies: alloc::vec::Vec<alloc::string::String>,
    pub remaining_obligations: alloc::collections::BTreeSet<alloc::string::String>,
    pub dependency_reason: Option<alloc::string::String>,
    pub canonical_work_key: Option<crate::types::ContentId>,
    pub work_identity: Option<crate::types::ContentId>,
    pub attempt_identity: Option<crate::types::ContentId>,
    pub attempt_fence: Option<u64>,
    pub context_identity: Option<crate::types::ContentId>,
    #[serde(default = "crate::defaults::none")]
    pub native_context_identity: Option<crate::types::ContentId>,
    pub context_freshness: crate::waves::drive::schema::spec::Freshness,
    pub candidate_freshness: crate::waves::drive::schema::spec::Freshness,
    pub policy_freshness: crate::waves::drive::schema::spec::Freshness,
    pub verifier_freshness: crate::waves::drive::schema::spec::Freshness,
    pub target_freshness: crate::waves::drive::schema::spec::Freshness,
    pub evidence: alloc::vec::Vec<crate::types::ContentId>,
    pub blockers: alloc::vec::Vec<alloc::string::String>,
    pub required_checks_satisfied: bool,
    pub required_reviews_satisfied: bool,
    pub delivery_route_supported: Option<bool>,
    pub recovery: Option<RecoveryDisposition>,
    pub consumed_budget: u64,
    pub reserved_budget: u64,
    pub unknown_budget: u64,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecoveryDisposition {
    ArtifactRepair,
    CodingRepair,
    InfrastructureRetry,
    UnknownOutcome,
    SemanticReplan,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetainedAttemptContext {
    pub attempt_identity: crate::types::ContentId,
    pub work_identity: crate::types::ContentId,
    pub selection_identity: crate::types::ContentId,
    pub context_identity: crate::types::ContentId,
    pub decision_revisions: alloc::vec::Vec<alloc::string::String>,
    pub exact_manifest: alloc::vec::Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImpactObservation {
    pub member: alloc::string::String,
    pub source_before: Option<crate::types::ContentId>,
    pub source_after: Option<crate::types::ContentId>,
    pub policy_before: crate::types::ContentId,
    pub policy_after: crate::types::ContentId,
    pub target_freshness_before: crate::waves::drive::schema::spec::Freshness,
    pub target_freshness_after: crate::waves::drive::schema::spec::Freshness,
    pub context_before: Option<crate::types::ContentId>,
    pub context_after: Option<crate::types::ContentId>,
    pub target_identity_before: Option<crate::types::ContentId>,
    pub target_identity_after: Option<crate::types::ContentId>,
    #[serde(default = "crate::defaults::none")]
    pub native_context_before: Option<crate::types::ContentId>,
    #[serde(default = "crate::defaults::none")]
    pub native_context_after: Option<crate::types::ContentId>,
    pub action: CampaignOperation,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CampaignOperation {
    Reconcile,
    AuthorArtifact,
    RepairArtifact,
    Code,
    RepairCode,
    RetryInfrastructure,
    Verify,
    Publish,
    Integrate,
    Lifecycle,
    RequestDecision,
    Wait,
    Replan,
    Blocked,
    Complete,
}

impl CampaignOperation {
    /// Owner effects the campaign persists as intent before dispatch.
    #[must_use]
    pub const fn is_owner_effect(self) -> bool {
        matches!(
            self,
            Self::AuthorArtifact
                | Self::RepairArtifact
                | Self::Code
                | Self::RepairCode
                | Self::RetryInfrastructure
                | Self::Verify
                | Self::Publish
                | Self::Integrate
                | Self::Lifecycle
        )
    }

    /// Owner effects that need the repository's single canonical writer claim.
    #[must_use]
    pub const fn requires_writer_claim(self) -> bool {
        matches!(
            self,
            Self::AuthorArtifact
                | Self::RepairArtifact
                | Self::Code
                | Self::RepairCode
                | Self::RetryInfrastructure
        )
    }

    /// Owner that resolves this operation when no observation names one.
    #[must_use]
    pub const fn owner(self) -> &'static str {
        match self {
            Self::Code | Self::RepairCode | Self::RetryInfrastructure => "work-attempt-owner",
            Self::AuthorArtifact | Self::RepairArtifact => "artifact-owner",
            Self::Verify => "verification-owner",
            Self::Publish | Self::Integrate => "publication-owner",
            Self::Lifecycle => "cairn-lifecycle-owner",
            Self::Reconcile => "attempt-reconciliation-owner",
            Self::RequestDecision | Self::Wait | Self::Replan | Self::Blocked | Self::Complete => {
                "campaign-policy"
            }
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignBudgetObservation {
    pub parent_budget_identity: crate::types::ContentId,
    pub owner_observation_identity: crate::types::ContentId,
    pub consumed: u64,
    pub reserved: u64,
    pub unknown: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PendingEffect {
    pub effect_id: crate::types::ContentId,
    pub member: alloc::string::String,
    pub operation: CampaignOperation,
    pub owner: alloc::string::String,
    pub intent_identity: crate::types::ContentId,
    pub state: EffectState,
    pub progress_applied: bool,
    pub selection_identity: crate::types::ContentId,
    #[serde(default = "crate::defaults::none")]
    pub source_identity: Option<crate::types::ContentId>,
    pub work_identity: Option<crate::types::ContentId>,
    pub attempt_identity: Option<crate::types::ContentId>,
    pub attempt_fence: Option<u64>,
    pub subject_identity: Option<crate::types::ContentId>,
    pub policy_identity: crate::types::ContentId,
    pub context_identity: Option<crate::types::ContentId>,
    #[serde(default = "crate::defaults::none")]
    pub native_context_identity: Option<crate::types::ContentId>,
    pub profile_identity: crate::types::ContentId,
    #[serde(default = "crate::defaults::none")]
    pub evidence_identity: Option<crate::types::ContentId>,
    pub integration_target_identity: Option<crate::types::ContentId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectState {
    IntentPersisted,
    Unknown,
    ObservedComplete,
    ObservedFailed,
    RejectedStale,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignState {
    pub contract: crate::waves::drive::schema::spec::CampaignContract,
    pub selection_identity: crate::types::ContentId,
    pub observations: alloc::collections::BTreeMap<alloc::string::String, MemberObservation>,
    pub decisions: alloc::collections::BTreeMap<
        crate::types::ContentId,
        crate::waves::drive::schema::spec::HumanDecisionRequest,
    >,
    pub pending_effects: alloc::collections::BTreeMap<crate::types::ContentId, PendingEffect>,
    pub paused: bool,
    pub cancelled: bool,
    pub revision_history: alloc::vec::Vec<crate::types::ContentId>,
    pub attempt_contexts: alloc::collections::BTreeMap<
        crate::types::ContentId,
        alloc::collections::BTreeMap<crate::types::ContentId, RetainedAttemptContext>,
    >,
    pub impacts: alloc::vec::Vec<ImpactObservation>,
    pub budget: Option<CampaignBudgetObservation>,
    /// Typed selected-work history per member key; absent for members on the
    /// legacy compatibility intake.
    #[serde(
        default = "crate::defaults::map",
        skip_serializing_if = "alloc::collections::BTreeMap::is_empty"
    )]
    pub selected_work: alloc::collections::BTreeMap<
        alloc::string::String,
        crate::selected_work::SelectedWorkHistory,
    >,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignDecision {
    pub operation: CampaignOperation,
    pub member: Option<alloc::string::String>,
    pub reason: alloc::string::String,
    pub owner: Option<alloc::string::String>,
    pub effect_intent: Option<crate::types::ContentId>,
}

/// Why a campaign evaluation selected its decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionBasis {
    /// An unapplied effect, cancellation, completion, pause or bounded
    /// decision demand precedes all member work.
    CampaignBarrier,
    /// The first member, in deterministic order, with an admissible owner effect.
    MemberAction,
    /// No member can act; the first member-local hold is surfaced.
    MemberHold,
    /// No member has an action or a hold of its own.
    NoEligibleMember,
}

/// One selected decision and every member-local explanation retained with it.
/// A hold binds only its member: another member's action neither resolves
/// nor hides it.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CampaignEvaluation {
    pub decision: CampaignDecision,
    pub basis: SelectionBasis,
    /// Waits, blockers and replans in selection order, one per unsatisfied member.
    pub holds: alloc::vec::Vec<CampaignDecision>,
}

/// One member's position in campaign selection.
pub(crate) enum MemberEvaluation {
    /// An owner effect the campaign may persist and dispatch now.
    Action(CampaignDecision),
    /// A condition in this member's own scope, surfaced only when no member can act.
    Hold(CampaignDecision),
    /// A wait on a dependency, the repository writer slot, an incomplete
    /// observation or a stage without a campaign action. It stays visible but
    /// is never surfaced in place of a member's own hold.
    Deferred(CampaignDecision),
}
