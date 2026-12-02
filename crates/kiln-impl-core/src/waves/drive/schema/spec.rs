//! Versioned selected-set implementation campaigns.
//!
//! Campaign state coordinates existing owners; it never creates work claims,
//! verifies candidates, publishes, integrates, or mutates Cairn lifecycle.

pub const CAMPAIGN_SCHEMA: &str = "kiln.implementation-campaign.v1";
pub const MAX_MEMBERS: usize = 1_000;
pub const MAX_DEPENDENCIES: usize = 64;
pub const MAX_CONTEXT_ITEMS: usize = 128;
pub const MAX_CONTEXT_MANIFEST_BYTES: usize = 65_536;
pub const MAX_OUTSTANDING_DECISIONS: usize = 256;
pub const MAX_ID_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum MemberSelector {
    WholeChange {
        change: alloc::string::String,
    },
    Tasks {
        change: alloc::string::String,
        tasks: alloc::vec::Vec<alloc::string::String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompletionGoal {
    VerifiedCandidate,
    VerifiedPullRequest,
    IntegratedChange,
    NativeLifecycleComplete,
}

impl CompletionGoal {
    pub const fn reached_by(self, stage: MemberStage) -> bool {
        match self {
            Self::VerifiedCandidate => matches!(
                stage,
                MemberStage::VerifiedCandidate
                    | MemberStage::VerifiedPullRequest
                    | MemberStage::Integrated
                    | MemberStage::Complete
            ),
            Self::VerifiedPullRequest => matches!(
                stage,
                MemberStage::VerifiedPullRequest | MemberStage::Integrated | MemberStage::Complete
            ),
            Self::IntegratedChange => {
                matches!(stage, MemberStage::Integrated | MemberStage::Complete)
            }
            Self::NativeLifecycleComplete => matches!(stage, MemberStage::Complete),
        }
    }

    pub const fn unit_goal(self, has_remaining: bool) -> Self {
        if matches!(self, Self::NativeLifecycleComplete) && has_remaining {
            Self::IntegratedChange
        } else {
            self
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowProfile {
    SpecDriven,
    Assurance,
    OutcomeMachine,
    NoSpecDelta,
    Unknown,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
// r[impl kiln.implementation.campaign.context]
pub struct DecisionContextBinding {
    pub decision_id: alloc::string::String,
    pub native_adr_id: Option<alloc::string::String>,
    pub revision: alloc::string::String,
    pub selected_alternative: alloc::string::String,
    pub evidence: alloc::vec::Vec<crate::types::ContentId>,
    pub supersedes: alloc::vec::Vec<alloc::string::String>,
    pub projection_identity: crate::types::ContentId,
    pub required: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
// r[impl kiln.implementation.campaign.bindings]
pub struct MemberBinding {
    pub selector: MemberSelector,
    pub profile: WorkflowProfile,
    pub profile_version: crate::types::ContentId,
    pub repository_instructions: crate::types::ContentId,
    pub policy: crate::types::ContentId,
    pub required_checks: alloc::vec::Vec<alloc::string::String>,
    pub required_reviews: alloc::vec::Vec<alloc::string::String>,
    pub integration_policy: crate::types::ContentId,
    pub goal: CompletionGoal,
    pub prerequisite_inclusion: bool,
    pub context: alloc::vec::Vec<DecisionContextBinding>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
// r[impl kiln.implementation.campaign.scope]
pub struct CampaignContract {
    pub schema: alloc::string::String,
    pub campaign_id: alloc::string::String,
    pub revision: u64,
    pub repository: alloc::string::String,
    pub members: alloc::vec::Vec<MemberBinding>,
    pub max_concurrency: u16,
    pub max_outstanding_decisions: u16,
    pub parent_budget_id: crate::types::ContentId,
    pub agent_definition: crate::types::ContentId,
    pub require_one_writer_per_repository: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnumerationState {
    NotObserved,
    Complete,
    IncompleteLimit,
    MissingSource,
    Invalid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberStage {
    Selected,
    Missing,
    Planning,
    Blocked,
    Ready,
    Claimed,
    Executing,
    Candidate,
    Verifying,
    VerifiedCandidate,
    VerifiedPullRequest,
    Integrated,
    Lifecycle,
    Complete,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Current,
    Stale,
    Unknown,
    NotApplicable,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Preference,
    EmpiricalUncertainty,
    RequiredReview,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionRequestState {
    Unissued,
    Outstanding,
    Resolved,
    Expired,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HumanDecisionRequest {
    pub identity: crate::types::ContentId,
    pub kind: DecisionKind,
    pub member: alloc::string::String,
    pub work_identity: Option<crate::types::ContentId>,
    pub decision_revision: Option<alloc::string::String>,
    pub policy_identity: crate::types::ContentId,
    pub candidate_identity: Option<crate::types::ContentId>,
    pub state: DecisionRequestState,
    pub created_ms: u64,
    pub question: alloc::string::String,
    pub options: alloc::vec::Vec<alloc::string::String>,
    pub recommendation: Option<alloc::string::String>,
    pub priority: u8,
    pub pending_reason: Option<alloc::string::String>,
    pub resolved_answer: Option<alloc::string::String>,
    pub active_effort_ms: Option<u64>,
}
