// r[impl campaign.documentation]
// r[impl campaign.documentation.example]
// r[verify campaign.documentation.example]
//! Product-neutral `no_std + alloc` adaptive exploration policy core.
//!
//! The crate consumes explicit values and returns deterministic admission,
//! frontier, selection, pruning, stop, cache, and receipt decisions. It does
//! not implement Choregraph history, execution, persistence, retries, replay,
//! minimization, clocks, randomness, or release authority.
//!
//! # The decision loop
//!
//! The consumer supplies candidates ([`admit_candidates`]) and integer guidance ranks for them
//! ([`admit_guidance`]). For each [`plan_next`] request the core answers exactly one
//! [`NextDecision`]: `Select` one candidate to run, `Wait` for results, guidance, or capacity, or
//! `Stop` with a reason. Every admission, decision, and result ([`admit_result`]) becomes a
//! [`CampaignControlEvent`] that the host makes durable in its control log before acting on it.
//! A [`FrontierState`] comes only from [`reconstruct`] over that log or from
//! [`apply_control_event`] on the previous state, so the log alone rebuilds every state; the core
//! itself never mutates, persists, or executes anything.
//!
//! # Modules
//!
//! - [`identity`]: canonical content-derived [`Id`] values and their framed derivation.
//! - [`model`]: the explicit values consumers supply and the core returns, from admissions and
//!   candidates to decisions, control events, results, and receipts.
//! - [`frontier`]: the sealed [`FrontierState`] and the only functions that build it.
//! - [`policy`]: admission, planning, settlement, retention, stop, cache, and receipt decisions.
//! - [`discipline`]: frontier-discipline checks for roles, dynamics, production policy
//!   selection, differential evidence, and declared scheduling.
//! - [`advisory`]: the advisory seam, through which an external advisor such as an AI campaign
//!   manager reads a bounded brief and proposes control actions that the core admits only under
//!   a declared mandate and only as ordinary control events.
//! - [`error`]: the typed [`CampaignError`] refusals.
//!
//! # Example
//!
//! One campaign with one root and a one-unit budget: the consumer admits one candidate and its
//! guidance, the core selects it, the run's result settles it, and the spent budget stops the
//! campaign.
//!
//! ```
//! use campaign_core::{
//!     AdmissionRule, CampaignAdmission, CampaignControlEvent, CampaignError, CandidateRecord,
//!     ChildObservation, DuplicateCandidateRule, ExplorationBounds, FrontierState, GuidanceRecord,
//!     Id, IdKind, NextDecision, PolicyImplementation, ProjectionBinding, ResourceAmount,
//!     ResultObservation, RootMoment, SelectionCountDecay, SelectionEvent, SelectionMode,
//!     SelectionProfile, SelectionRequest, StopReason, StoppingRule, derive_id,
//! };
//!
//! fn id(kind: IdKind, tag: &[u8]) -> Id {
//!     derive_id(kind, tag, &[])
//! }
//!
//! /// Applies a control event and appends it to the log; a real host makes it durable first.
//! fn record(
//!     log: &mut Vec<CampaignControlEvent>,
//!     state: FrontierState,
//!     event: CampaignControlEvent,
//! ) -> Result<FrontierState, CampaignError> {
//!     let next = campaign_core::apply_control_event(state, &event)?;
//!     log.push(event);
//!     Ok(next)
//! }
//!
//! /// Plans the next decision for the current state against the admitted projection.
//! fn plan(
//!     state: &FrontierState,
//!     profile: &SelectionProfile,
//! ) -> Result<NextDecision, CampaignError> {
//!     let projection = &state.admission().projection;
//!     let request = SelectionRequest {
//!         request_id: id(IdKind::Request, b"request"),
//!         campaign_id: state.admission().campaign_id,
//!         state_id: state.state_id(),
//!         profile: profile.clone(),
//!         entropy: None,
//!         expected_generation: projection.generation,
//!         expected_head_id: projection.head_id,
//!     };
//!     Ok(campaign_core::plan_next(state, request, projection)?.decision)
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
//!     let one_cpu = vec![ResourceAmount { dimension_id: cpu, amount: 1 }];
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
//!         resource_budgets: one_cpu.clone(),
//!         operation_schema_ids: vec![schema_id],
//!     })?;
//!     let mut log = vec![admitted];
//!     let state = campaign_core::reconstruct(&log)?;
//!     let campaign_id = state.admission().campaign_id;
//!     let adapter_id = state.admission().adapter_id;
//!
//!     // The consumer supplies one candidate under the root, then integer guidance for it.
//!     let candidate = CandidateRecord {
//!         candidate_id: Id::absent(),
//!         campaign_id,
//!         parent_moment_id: root_id,
//!         operation_profile_id: id(IdKind::OperationProfile, b"operation"),
//!         operation_schema_id: schema_id,
//!         source_adapter_id: adapter_id,
//!         depth: 1,
//!         cost_profile_id: id(IdKind::CostProfile, b"cost"),
//!         declared_costs: one_cpu,
//!         operation_generation_profile_id: id(IdKind::Policy, b"generation"),
//!     };
//!     let rule = AdmissionRule { duplicate_candidate: DuplicateCandidateRule::Reject };
//!     let coalescing_policy_id = id(IdKind::CoalescingPolicy, b"coalesce");
//!     let event =
//!         campaign_core::admit_candidates(&state, vec![candidate], rule, coalescing_policy_id)?;
//!     let state = record(&mut log, state, event)?;
//!     let guidance = GuidanceRecord {
//!         guidance_id: Id::absent(),
//!         campaign_id,
//!         candidate_id: state.candidates()[0].candidate.candidate_id,
//!         generation: 1,
//!         ranks: vec![10],
//!         source_facts_id: id(IdKind::SourceFacts, b"facts"),
//!         ordering_profile_id: state.admission().guidance_profile_id,
//!         adapter_id,
//!     };
//!     let event = campaign_core::admit_guidance(&state, guidance)?;
//!     let state = record(&mut log, state, event)?;
//!
//!     // The core selects the only candidate; the host publishes the selection, then runs it.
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
//!     let NextDecision::Select(selection) = plan(&state, &profile)? else {
//!         panic!("the only guided candidate is selected");
//!     };
//!     let published = SelectionEvent::new(*selection, profile.clone(), None)?;
//!     let state = record(&mut log, state, CampaignControlEvent::SelectionPublished(published))?;
//!
//!     // The run reports one child moment; its exact result settles the selection.
//!     let outstanding = state.outstanding()[0].clone();
//!     let selection_id = outstanding.selection_id;
//!     let child = ChildObservation {
//!         reservation_id: Id::absent(),
//!         child_moment_id: derive_id(IdKind::ChildMoment, b"child", &[selection_id]),
//!         discovery_id: Id::absent(),
//!         event_payload_id: derive_id(IdKind::EventPayload, b"child-payload", &[selection_id]),
//!     }
//!     .derive(campaign_id, selection_id)?;
//!     let result = ResultObservation {
//!         result_id: Id::absent(),
//!         campaign_id,
//!         selection_id,
//!         parent_moment_id: outstanding.parent_moment_id,
//!         operation_id: outstanding.operation_id,
//!         adapter_id,
//!         payload_id: derive_id(IdKind::EventPayload, b"result-payload", &[selection_id]),
//!         children: vec![child],
//!         findings: Vec::new(),
//!         derived_records: Vec::new(),
//!         reward: None,
//!     };
//!     let event = campaign_core::admit_result(&state, result)?;
//!     let state = record(&mut log, state, event)?;
//!
//!     // Nothing fits the spent budget, so the core answers Stop; the host records the stop.
//!     let NextDecision::Stop(stop) = plan(&state, &profile)? else {
//!         panic!("the spent budget stops the campaign");
//!     };
//!     assert_eq!(stop.reason, StopReason::BudgetExhausted { dimensions: vec![cpu] });
//!     let event = campaign_core::admit_stop(&state, stop.reason)?;
//!     let state = record(&mut log, state, event)?;
//!     assert!(state.stopped().is_some());
//!     assert_eq!(campaign_core::reconstruct(&log)?, state);
//!     Ok(())
//! }
//! ```

#![no_std]
#![forbid(unsafe_code)]
#![cfg_attr(dylint_lib = "octet", feature(register_tool))]
#![cfg_attr(dylint_lib = "octet", register_tool(tigerstyle))]

// r[impl campaign.functional_core]
extern crate alloc;

pub mod advisory;
pub mod discipline;
pub mod error;
/// The sealed frontier state and the replay functions that alone build it from control events.
pub mod frontier;
pub mod identity;
pub mod model;
/// Policy decisions: admission, planning, settlement, retention, stop, cache, and receipts.
pub mod policy;

pub use advisory::*;
pub use discipline::*;
pub use error::{CampaignError, CampaignResult};
pub use frontier::{
    FrontierState, KnownMoment, PayloadBinding, Settlement, StableDiscovery, apply_control_event,
    reconstruct,
};
pub use identity::{DIGEST_LENGTH, FrameWriter, Id, IdKind, derive_id};
pub use model::*;
pub use policy::*;
