//! Advisory seam: an external advisor reads a bounded brief of one exact frontier state and
//! proposes control actions, which the core admits only under a declared mandate and only as
//! ordinary control events.
//!
//! An advisor is any consumer component that proposes what a campaign should do next, such as
//! an AI campaign manager. Campaign never calls, hosts, or trusts one: the advisor identity and
//! the source facts of its output are opaque identities, a proposal is untrusted input, and every
//! admitted action becomes the control event that its existing entry point builds, so replaying
//! the control log never needs the advisor, the mandate, or the brief.
//!
//! # The advisory loop
//!
//! 1. The host binds human-authored [`AdvisoryTerms`] to one campaign and one advisor identity as
//!    an [`AdvisoryMandate`].
//! 2. [`brief_advisor`] projects the [`AdvisoryBrief`] of the current frontier state.
//! 3. The consumer presents the brief to its advisor and converts the advice it gets back into an
//!    [`AdvisoryProposal`] bound to that brief.
//! 4. [`review_advisory_proposal`] admits the whole proposal as ordered control events with an
//!    [`AdvisoryReceipt`], or refuses it with one typed error and no events.
//! 5. The host publishes the events in order, each durably before the next, exactly as it
//!    publishes the control events it builds itself.
//!
//! # Example
//!
//! An advisor scores the one unguided candidate of a fresh campaign. Review admits the score as
//! an ordinary guidance event, and the planner then selects the candidate.
//!
//! ```
//! use campaign_core::{
//!     AdmissionRule, AdvisoryActionKind, AdvisoryGrant, AdvisoryMandate, AdvisoryProposal,
//!     AdvisoryReview, AdvisoryTerms, CampaignAdmission, CampaignError, CandidateRecord,
//!     DuplicateCandidateRule, ExplorationBounds, GuidanceRecord, Id, IdKind, NextDecision,
//!     PolicyImplementation, ProjectionBinding, ResourceAmount, RootMoment, SelectionCountDecay,
//!     SelectionMode, SelectionProfile, SelectionRequest, StoppingRule, derive_id,
//! };
//!
//! fn id(kind: IdKind, tag: &[u8]) -> Id {
//!     derive_id(kind, tag, &[])
//! }
//!
//! fn main() -> Result<(), CampaignError> {
//!     const WIDE: u64 = 8;
//!     let projection = ProjectionBinding {
//!         projection_id: Id::absent(),
//!         graph_id: id(IdKind::Graph, b"graph"),
//!         control_branch_id: id(IdKind::ControlBranch, b"branch"),
//!         control_branch_name_id: id(IdKind::ControlBranch, b"branch-name"),
//!         generation: 1,
//!         head_id: id(IdKind::Head, b"head"),
//!         projection_schema_id: id(IdKind::Projection, b"projection-schema"),
//!         adapter_id: id(IdKind::Adapter, b"adapter"),
//!         control_domain_id: id(IdKind::ControlDomain, b"domain"),
//!     }
//!     .derive()?;
//!     let bounds = ExplorationBounds {
//!         bounds_id: Id::absent(),
//!         max_roots: WIDE, max_candidates: WIDE, max_candidate_batch: WIDE,
//!         max_retained_candidates: WIDE, max_selections: WIDE, max_guidance_records: WIDE,
//!         max_outstanding: 1, max_depth: WIDE, max_child_moments: WIDE,
//!         max_derived_records: WIDE, max_rank_dimensions: 1, max_rank_magnitude: 100,
//!         max_findings: WIDE, max_control_events: 16, max_resource_dimensions: 1,
//!         max_operation_schemas: 1, max_prune_batch: WIDE,
//!     }
//!     .derive()?;
//!     let cpu = id(IdKind::ResourceDimension, b"cpu");
//!     let root_id = id(IdKind::RootMoment, b"root");
//!     let schema_id = id(IdKind::OperationSchema, b"schema");
//!     let admitted = campaign_core::admit_campaign(CampaignAdmission {
//!         campaign_id: Id::absent(),
//!         schema_version: campaign_core::CAMPAIGN_SCHEMA_VERSION,
//!         policy_id: id(IdKind::Policy, b"policy"),
//!         guidance_profile_id: id(IdKind::GuidanceProfile, b"guidance"),
//!         entropy_profile_id: id(IdKind::EntropyProfile, b"entropy"),
//!         budget_profile_id: id(IdKind::BudgetProfile, b"budget"),
//!         adapter_id: projection.adapter_id,
//!         control_domain_id: projection.control_domain_id,
//!         roots: vec![RootMoment {
//!             moment_id: root_id,
//!             projection_id: projection.projection_id,
//!             adapter_id: projection.adapter_id,
//!         }],
//!         projection,
//!         bounds,
//!         resource_budgets: vec![ResourceAmount { dimension_id: cpu, amount: WIDE }],
//!         operation_schema_ids: vec![schema_id],
//!     })?;
//!     let mut log = vec![admitted];
//!     let state = campaign_core::reconstruct(&log)?;
//!     let campaign_id = state.admission().campaign_id;
//!     let adapter_id = state.admission().adapter_id;
//!     let rule = AdmissionRule { duplicate_candidate: DuplicateCandidateRule::Reject };
//!     let coalescing_policy_id = id(IdKind::CoalescingPolicy, b"coalesce");
//!     let candidate = CandidateRecord {
//!         candidate_id: Id::absent(),
//!         campaign_id,
//!         parent_moment_id: root_id,
//!         operation_profile_id: id(IdKind::OperationProfile, b"operation"),
//!         operation_schema_id: schema_id,
//!         source_adapter_id: adapter_id,
//!         depth: 1,
//!         cost_profile_id: id(IdKind::CostProfile, b"cost"),
//!         declared_costs: vec![ResourceAmount { dimension_id: cpu, amount: 1 }],
//!         operation_generation_profile_id: id(IdKind::Policy, b"generation"),
//!     };
//!     let event =
//!         campaign_core::admit_candidates(&state, vec![candidate], rule, coalescing_policy_id)?;
//!     let state = campaign_core::apply_control_event(state, &event)?;
//!     log.push(event);
//!
//!     // The host grants its advisor guidance only, and briefs it on the current state.
//!     let mandate = AdvisoryMandate {
//!         mandate_id: Id::absent(),
//!         campaign_id,
//!         advisor_id: id(IdKind::Advisor, b"campaign-manager"),
//!         terms: AdvisoryTerms {
//!             brief_window: WIDE,
//!             grants: vec![AdvisoryGrant { action: AdvisoryActionKind::Guidance, max_per_proposal: 4 }],
//!         },
//!     }
//!     .derive()?;
//!     let brief = campaign_core::brief_advisor(&state, &mandate)?;
//!     let briefed = &brief.candidates[0];
//!     assert!(briefed.latest_guidance.is_none());
//!
//!     // The consumer converts the advisor's score into a proposal bound to the brief.
//!     let proposal = AdvisoryProposal {
//!         proposal_id: Id::absent(),
//!         campaign_id,
//!         state_id: brief.state_id,
//!         brief_id: brief.brief_id,
//!         mandate_id: mandate.mandate_id,
//!         advisor_id: mandate.advisor_id,
//!         source_facts_id: id(IdKind::SourceFacts, b"advisor-output"),
//!         candidates: Vec::new(),
//!         guidance: vec![GuidanceRecord {
//!             guidance_id: Id::absent(),
//!             campaign_id,
//!             candidate_id: briefed.candidate.candidate_id,
//!             generation: 1,
//!             ranks: vec![10],
//!             source_facts_id: id(IdKind::SourceFacts, b"advisor-score"),
//!             ordering_profile_id: state.admission().guidance_profile_id,
//!             adapter_id,
//!         }],
//!         revisions: Vec::new(),
//!         retirements: Vec::new(),
//!         prune: None,
//!         stop_reason_id: None,
//!     }
//!     .derive()?;
//!     let admission = campaign_core::review_advisory_proposal(
//!         &state,
//!         AdvisoryReview { mandate, proposal, admission_rule: rule, coalescing_policy_id },
//!     )?;
//!
//!     // The host publishes each event durably and in order; replaying the log needs no advisor.
//!     let mut state = state;
//!     for event in admission.events {
//!         state = campaign_core::apply_control_event(state, &event)?;
//!         log.push(event);
//!     }
//!     assert_eq!(state.state_id(), admission.receipt.state_after_id);
//!     assert_eq!(campaign_core::reconstruct(&log)?, state);
//!
//!     // The planner selects the candidate the advisor scored.
//!     let profile = SelectionProfile {
//!         profile_id: Id::absent(),
//!         scheduling_policy_id: id(IdKind::SchedulingProfile, b"schedule"),
//!         admission_policy_id: rule.admission_policy_id()?,
//!         coalescing_policy_id,
//!         mode: SelectionMode::Ranked,
//!         decay: SelectionCountDecay::None,
//!         stopping: StoppingRule::default(),
//!         implementation: PolicyImplementation::ProductionCompiled {
//!             policy_id: state.admission().policy_id,
//!         },
//!     }
//!     .derive()?;
//!     let request = SelectionRequest {
//!         request_id: id(IdKind::Request, b"request"),
//!         campaign_id,
//!         state_id: state.state_id(),
//!         profile,
//!         entropy: None,
//!         expected_generation: state.admission().projection.generation,
//!         expected_head_id: state.admission().projection.head_id,
//!     };
//!     let plan = campaign_core::plan_next(&state, request, &state.admission().projection)?;
//!     assert!(matches!(plan.decision, NextDecision::Select(_)));
//!     Ok(())
//! }
//! ```
// r[impl campaign.advisory.boundary]
// r[impl campaign.advisory.boundary.neutral]
// r[impl campaign.advisory.boundary.authority]
// r[verify campaign.advisory.boundary.replay]
// r[verify campaign.advisory.review.valid]

mod brief;
mod mandate;
mod proposal;
mod receipt;
mod review;

pub use brief::{AdvisoryBrief, BriefedCandidate, brief_advisor};
pub use mandate::{
    ADVISORY_ACTION_COUNT, AdvisoryActionKind, AdvisoryGrant, AdvisoryMandate, AdvisoryTerms,
    STOP_GRANT_LIMIT,
};
pub use proposal::{AdvisoryProposal, AdvisoryPrune, AdvisoryRetirement};
pub use receipt::{
    ADVISORY_NON_CLAIM_COUNT, AdvisoryNonClaim, AdvisoryReceipt, derive_advisory_receipt_id,
    validate_advisory_receipt,
};
pub use review::{AdvisoryAdmission, AdvisoryReview, review_advisory_proposal};
