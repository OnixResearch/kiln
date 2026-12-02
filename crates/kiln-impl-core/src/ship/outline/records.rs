//! Frozen case and receipt wire contracts for plan review comparison.

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaseProvenance {
    /// Written for this fixture in the style of an agent plan.
    Synthetic,
    /// A captured agent plan; unavailable until its bytes are present.
    AgentCapture,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseAnnotation {
    pub id: alloc::string::String,
    pub revision: u32,
    pub region: super::model::PlanRegion,
    pub note: super::model::PlanNote,
    pub blocking: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResolution {
    pub annotation: alloc::string::String,
    pub revision: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseDecision {
    pub revision: u32,
    pub verdict: super::model::PlanVerdict,
}

/// One frozen case. Commands of a revision replay in the order annotations,
/// resolutions, decisions, after that revision is proposed.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCase {
    pub id: alloc::string::String,
    pub provenance: CaseProvenance,
    pub author: alloc::string::String,
    /// Plan revisions in order, as their steps.
    pub revisions: alloc::vec::Vec<alloc::vec::Vec<super::model::PlanStep>>,
    pub annotations: alloc::vec::Vec<CaseAnnotation>,
    pub resolutions: alloc::vec::Vec<CaseResolution>,
    pub decisions: alloc::vec::Vec<CaseDecision>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanCases {
    pub schema: alloc::string::String,
    /// The work version every case's plans bind to.
    pub work_identity: crate::types::ContentId,
    pub reviewer: alloc::string::String,
    pub cases: alloc::vec::Vec<PlanCase>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnavailableReason {
    MissingPlan,
    NotReviewed,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum CaseOutcome {
    /// Review accepted a different plan than the first revision.
    Changed {
        accepted: crate::types::ContentId,
        comparison: super::model::PlanComparison,
    },
    /// No plan was accepted, where accepting the first revision would have
    /// admitted implementation.
    Prevented {
        gate: super::model::PlanGate,
    },
    Unchanged {
        accepted: crate::types::ContentId,
    },
    Unavailable {
        reason: UnavailableReason,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseResult {
    pub id: alloc::string::String,
    pub provenance: CaseProvenance,
    /// The first revision, which a skim-and-approve path would accept.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub first: Option<crate::types::ContentId>,
    pub outcome: CaseOutcome,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaseCounts {
    pub changed: u32,
    pub prevented: u32,
    pub unchanged: u32,
    pub unavailable: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanReviewReceipt {
    pub schema: alloc::string::String,
    /// BLAKE3 over the canonical JSON of the frozen cases.
    pub cases: crate::types::ContentId,
    pub results: alloc::vec::Vec<CaseResult>,
    pub counts: CaseCounts,
    pub non_claims: alloc::vec::Vec<alloc::string::String>,
}
