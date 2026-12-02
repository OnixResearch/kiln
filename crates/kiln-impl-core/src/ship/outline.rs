//! Opt-in review of an implementation plan before attempt admission (#93).
//!
//! A plan is a pinned artifact for one exact work version. Reviewers named by
//! an explicit policy annotate named regions, resolve blocking feedback and
//! accept or request changes; the author proposes revisions that name the plan
//! they replace. The work ledger turns an unaccepted plan into a block reason
//! only while the policy selects the work's repository. Accepting a plan never
//! claims, reserves or dispatches an attempt.
// r[impl kiln.implementation.plan_review]

mod diff;
mod model;
mod records;
mod replay;
mod rules;
#[cfg(test)]
mod suite;

pub use self::diff::compare_plans;
pub use self::model::{
    ImplementationPlan, MAX_PLAN_ANNOTATIONS, MAX_PLAN_CASES, MAX_PLAN_DECISIONS,
    MAX_PLAN_NAME_BYTES, MAX_PLAN_REPOSITORIES, MAX_PLAN_REVIEWERS, MAX_PLAN_REVISIONS,
    MAX_PLAN_STEPS, MAX_PLAN_TEXT_BYTES, PLAN_CASES_SCHEMA, PLAN_RECEIPT_SCHEMA,
    PLAN_REVIEW_POLICY_SCHEMA, PLAN_SCHEMA, PlanAnnotation, PlanComparison, PlanDecision,
    PlanFeedback, PlanFeedbackItem, PlanGate, PlanNote, PlanRegion, PlanResolution,
    PlanReviewCommand, PlanReviewPolicy, PlanReviewResult, PlanStep, PlanThread, PlanVerdict,
    TextSpan,
};
pub use self::records::{
    CaseAnnotation, CaseCounts, CaseDecision, CaseOutcome, CaseProvenance, CaseResolution,
    CaseResult, PlanCase, PlanCases, PlanReviewReceipt, UnavailableReason,
};
pub use self::replay::plan_review_receipt;
