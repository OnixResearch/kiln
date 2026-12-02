//! Core wire contracts for opt-in implementation plan review.

pub const PLAN_SCHEMA: &str = "kiln.implementation-plan.v1";
pub const PLAN_REVIEW_POLICY_SCHEMA: &str = "kiln.implementation-plan-review-policy.v1";
pub const PLAN_CASES_SCHEMA: &str = "kiln.plan-review.cases.v1";
pub const PLAN_RECEIPT_SCHEMA: &str = "kiln.plan-review.receipt.v1";
pub const MAX_PLAN_STEPS: usize = 64;
pub const MAX_PLAN_REVISIONS: u32 = 16;
pub const MAX_PLAN_ANNOTATIONS: usize = 256;
pub const MAX_PLAN_DECISIONS: usize = 64;
pub const MAX_PLAN_TEXT_BYTES: usize = 4_096;
/// Bound on step, annotation, author and reviewer names.
pub const MAX_PLAN_NAME_BYTES: usize = 128;
pub const MAX_PLAN_REVIEWERS: usize = 32;
pub const MAX_PLAN_REPOSITORIES: usize = 64;
pub const MAX_PLAN_CASES: usize = 16;

/// Explicit opt-in. Without it, implementation admission is unchanged.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanReviewPolicy {
    pub schema: alloc::string::String,
    /// Repositories whose work needs an accepted plan before a claim.
    pub repositories: alloc::collections::BTreeSet<alloc::string::String>,
    /// Reviewers who may annotate, resolve and decide.
    pub reviewers: alloc::collections::BTreeSet<alloc::string::String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanStep {
    pub id: alloc::string::String,
    pub text: alloc::string::String,
}

/// One pinned plan revision for one exact work version.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImplementationPlan {
    pub schema: alloc::string::String,
    pub work_identity: crate::types::ContentId,
    /// 1-based revision within the work version's review thread.
    pub revision: u32,
    /// The pinned plan this revision replaces; absent only for revision 1.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub previous: Option<crate::types::ContentId>,
    pub author: alloc::string::String,
    pub steps: alloc::vec::Vec<PlanStep>,
}

/// A byte range `[start, end)` of one step's text, on character boundaries.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextSpan {
    pub start: u32,
    pub end: u32,
}

/// A named region of one pinned plan: a whole step, or a span of its text.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanRegion {
    pub step: alloc::string::String,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub span: Option<TextSpan>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanNote {
    Comment {
        text: alloc::string::String,
    },
    /// Remove the whole step.
    Delete,
    /// Replace the region with this text.
    Replace {
        text: alloc::string::String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanAnnotation {
    /// Unique within the work version's thread.
    pub id: alloc::string::String,
    pub plan: crate::types::ContentId,
    pub reviewer: alloc::string::String,
    pub region: PlanRegion,
    pub note: PlanNote,
    pub blocking: bool,
}

/// A reviewer's statement that a blocking annotation is resolved, against
/// the latest revision.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanResolution {
    pub annotation: alloc::string::String,
    pub plan: crate::types::ContentId,
    pub reviewer: alloc::string::String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanVerdict {
    Accepted,
    ChangesRequested,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDecision {
    pub plan: crate::types::ContentId,
    pub reviewer: alloc::string::String,
    pub verdict: PlanVerdict,
}

/// Whether the latest plan admits implementation, and if not, why.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "gate", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanGate {
    NoPlan,
    Unresolved {
        annotations: alloc::vec::Vec<alloc::string::String>,
    },
    Unreviewed {
        plan: crate::types::ContentId,
    },
    ChangesRequested {
        plan: crate::types::ContentId,
    },
    Accepted {
        plan: crate::types::ContentId,
    },
}

/// The review thread of one exact work version, in command order.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanThread {
    pub plans: alloc::vec::Vec<ImplementationPlan>,
    pub annotations: alloc::vec::Vec<PlanAnnotation>,
    pub resolutions: alloc::vec::Vec<PlanResolution>,
    pub decisions: alloc::vec::Vec<PlanDecision>,
}

/// One annotation as returned to the plan's author.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanFeedbackItem {
    pub annotation: alloc::string::String,
    /// The revision that was annotated.
    pub revision: u32,
    pub reviewer: alloc::string::String,
    pub region: PlanRegion,
    pub quoted: alloc::string::String,
    pub note: PlanNote,
    pub blocking: bool,
    /// The revision a reviewer resolved it against.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub resolved_in: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanFeedback {
    pub work_identity: crate::types::ContentId,
    pub plan: crate::types::ContentId,
    pub revision: u32,
    pub gate: PlanGate,
    pub items: alloc::vec::Vec<PlanFeedbackItem>,
    /// The latest revision against the one it replaces.
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub comparison: Option<PlanComparison>,
}

/// Step-level comparison of a revision with an earlier pinned plan.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanComparison {
    pub previous: crate::types::ContentId,
    pub current: crate::types::ContentId,
    /// Same id and text, in current order.
    pub kept: alloc::vec::Vec<alloc::string::String>,
    /// Same id, new text, in current order.
    pub changed: alloc::vec::Vec<alloc::string::String>,
    /// Only in the current plan, in current order.
    pub added: alloc::vec::Vec<alloc::string::String>,
    /// Only in the previous plan, in previous order.
    pub removed: alloc::vec::Vec<alloc::string::String>,
    /// Steps present in both appear in a different order.
    pub reordered: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanReviewCommand {
    /// Set or clear the opt-in policy.
    Configure {
        policy: Option<PlanReviewPolicy>,
    },
    Propose {
        plan: ImplementationPlan,
    },
    Annotate {
        work: crate::types::ContentId,
        annotation: PlanAnnotation,
    },
    Resolve {
        work: crate::types::ContentId,
        resolution: PlanResolution,
    },
    Decide {
        work: crate::types::ContentId,
        decision: PlanDecision,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "result", rename_all = "snake_case", deny_unknown_fields)]
pub enum PlanReviewResult {
    Configured,
    Proposed { plan: crate::types::ContentId },
    Reviewed { gate: PlanGate },
}
