//! Pure `#![no_std]` + `alloc` bridges onto vendored Onix ecosystem core engines:
//!
//! - [`campaign_core`]: deterministic frontier admission, candidate selection,
//!   budget-bounded stopping, and log replay reconstruction.
//! - [`execution_graph_core`] / [`choregraph_core`] / [`choregraph_history`]:
//!   bounded execution DAG admission, cycle refusal, topological ordering, and
//!   concurrency-capped wave scheduling.
//! - [`component_lifecycle_core`]: generation- and episode-fenced provider/worker
//!   lifecycle transitions with mandatory drain-before-cleanup enforcement.
//! - [`content_identity_core`]: versioned, non-secret domain-separated BLAKE3
//!   content identity derivation.

// r[impl kiln.eco.core.nostd_boundary]
// r[impl kiln.eco.core.nostd_boundary.provider_free]
// r[impl kiln.eco.core.campaign]
// r[impl kiln.eco.core.campaign.parity]
// r[impl kiln.eco.core.campaign.bounds]
// r[impl kiln.eco.core.execution_graph]
// r[impl kiln.eco.core.execution_graph.cycle]
// r[impl kiln.eco.core.execution_graph.waves]
// r[impl kiln.eco.core.admission_lifecycle]
// r[impl kiln.eco.core.admission_lifecycle.drain]
// r[impl kiln.eco.core.schema_identity]
// r[impl kiln.eco.core.schema_identity.blake3]

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use campaign_core;
pub use choregraph_core;
pub use choregraph_history;
pub use component_lifecycle_core;
pub use content_identity_core;
pub use execution_graph_core;

use component_lifecycle_core::{
    ComponentDeclaration, ComponentGeneration, ComponentId, Generation, ImplementationId,
    InterfaceId, Lifecycle, LifecycleEpisode, LifecycleError, LifecycleFence, LifecyclePhase,
    Limits, Provision, ProvisionId, Requirement, RequirementId, SnapshotId, commit_view,
    resolve_target,
};
use content_identity_core::{Domain, IdentityError, IdentityHasher};
use execution_graph_core::{
    admission::{Diagnostic as GraphDiagnostic, DiagnosticCode, admit_graph},
    structure::{Edge, Node, Topology},
};
use kiln_types::{ContentId, CoreResult, Diagnostic};

/// Maximum nodes accepted in one pure Kiln execution DAG wave plan.
pub const MAX_EXECUTION_DAG_NODES: usize = 512;

/// Derive a domain-separated BLAKE3 [`ContentId`] via `content-identity-core`.
///
/// Rejects empty, unversioned, and security-sensitive domain labels fail-closed.
///
/// # Errors
/// Returns a [`Diagnostic`] when domain validation or digest construction fails.
pub fn derive_domain_content_id(domain: &str, payload: &[u8]) -> CoreResult<ContentId> {
    let parsed = Domain::new(domain).map_err(identity_error_to_diagnostic)?;
    let mut hasher = IdentityHasher::new(parsed);
    hasher.update_raw(b"\0").update_raw(payload);
    ContentId::from_blake3_hex(hasher.finish().to_hex())
}

fn identity_error_to_diagnostic(error: IdentityError) -> Diagnostic {
    let code = match error {
        IdentityError::EmptyDomain => "identity_domain_empty",
        IdentityError::UnversionedDomain { .. } => "identity_domain_unversioned",
        IdentityError::SecuritySensitiveDomain { .. } => "identity_domain_security_sensitive",
        IdentityError::LengthOverflow => "identity_length_overflow",
        IdentityError::DuplicateMapKey { .. } => "identity_duplicate_map_key",
        IdentityError::InvalidHexDigest => "identity_invalid_hex_digest",
    };
    Diagnostic::new(
        code,
        "identity.domain",
        "content-identity-core rejected identity domain",
    )
}

/// Admitted deterministic execution DAG backed by `execution-graph-core` / `choregraph-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedExecutionDag {
    /// Deterministic topological execution order.
    pub topological_order: Vec<String>,
    /// Execution waves respecting `max_concurrent` and dependency readiness.
    pub waves: Vec<Vec<String>>,
}

/// Admit a dependency graph (`(dependent, dependency)` edges where `dependency`
/// must finish before `dependent` starts) via `execution-graph-core` and partition
/// ready nodes into deterministic concurrency-capped waves.
///
/// # Errors
/// Fails closed on zero concurrency, node-count overflow, self-loops, unknown
/// endpoints, duplicate nodes/edges, or directed dependency cycles.
pub fn plan_execution_dag_waves(
    node_ids: &[&str],
    edges: &[(&str, &str)],
    max_concurrent: usize,
) -> Result<AdmittedExecutionDag, Vec<GraphDiagnostic>> {
    if max_concurrent == 0 || node_ids.len() > MAX_EXECUTION_DAG_NODES {
        return Err(vec![GraphDiagnostic {
            code: DiagnosticCode::GraphTooLarge,
            node_id: None,
            related_node_id: None,
            message: String::from("execution DAG node count or concurrency bound invalid"),
        }]);
    }
    let topology = Topology::new(
        node_ids.iter().copied().map(Node::new).collect(),
        edges
            .iter()
            .map(|&(dependent, dependency)| Edge::new(dependency, dependent))
            .collect(),
    );
    let plan = admit_graph(&topology)?;
    let topological_order = plan.topological_order.clone();

    // Compute exact dependency level for every admitted node in topological order.
    let mut prereqs: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &id in node_ids {
        prereqs.insert(id, Vec::new());
    }
    for &(dependent, dependency) in edges {
        if let Some(list) = prereqs.get_mut(dependent) {
            list.push(dependency);
        }
    }

    let mut depth_by_node: BTreeMap<String, usize> = BTreeMap::new();
    let mut max_depth: usize = 0;
    for node in &topological_order {
        let mut level: usize = 0;
        if let Some(deps) = prereqs.get(node.as_str()) {
            for &dep in deps {
                if let Some(&dep_level) = depth_by_node.get(dep) {
                    let candidate = dep_level.saturating_add(1);
                    if candidate > level {
                        level = candidate;
                    }
                }
            }
        }
        depth_by_node.insert(node.clone(), level);
        if level > max_depth {
            max_depth = level;
        }
    }

    let mut waves: Vec<Vec<String>> = Vec::new();
    if !topological_order.is_empty() {
        for level in 0..=max_depth {
            let mut level_nodes: Vec<String> = topological_order
                .iter()
                .filter(|node| depth_by_node.get(node.as_str()).copied() == Some(level))
                .cloned()
                .collect();
            level_nodes.sort();
            for chunk in level_nodes.chunks(max_concurrent) {
                waves.push(chunk.to_vec());
            }
        }
    }

    Ok(AdmittedExecutionDag {
        topological_order,
        waves,
    })
}

/// Pure `#![no_std]` Kiln provider/worker lifecycle harness backed by `component-lifecycle-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderLifecycleHarness {
    lifecycle: Lifecycle,
    fence: LifecycleFence,
}

impl ProviderLifecycleHarness {
    /// Admit a single-provider / single-consumer snapshot and activate the
    /// consumer component generation under a fenced [`Lifecycle`].
    ///
    /// # Errors
    /// Returns a [`Diagnostic`] if identifiers, snapshot admission, view
    /// resolution, or lifecycle activation fail.
    pub fn activate_provider_worker(
        snapshot_name: &str,
        provider_name: &str,
        worker_name: &str,
        interface_name: &str,
    ) -> CoreResult<Self> {
        let limits = Limits::new(64, 128, 32, 32)
            .map_err(|_| Diagnostic::new("lifecycle_limits", "lifecycle", "invalid limits"))?;
        let snap_id = SnapshotId::parse(snapshot_name, limits).map_err(|_| {
            Diagnostic::new("lifecycle_snapshot_id", "lifecycle", "invalid snapshot")
        })?;
        let iface = InterfaceId::parse(interface_name, limits).map_err(|_| {
            Diagnostic::new("lifecycle_interface", "lifecycle", "invalid interface")
        })?;
        let provider_key = ComponentGeneration {
            component: ComponentId::parse(provider_name, limits).map_err(|_| {
                Diagnostic::new("lifecycle_provider_id", "lifecycle", "invalid provider")
            })?,
            generation: Generation::first(),
        };
        let worker_key = ComponentGeneration {
            component: ComponentId::parse(worker_name, limits).map_err(|_| {
                Diagnostic::new("lifecycle_worker_id", "lifecycle", "invalid worker")
            })?,
            generation: Generation::first(),
        };
        let provider_decl = ComponentDeclaration {
            key: provider_key,
            implementation: ImplementationId::parse("provider-impl", limits)
                .map_err(|_| Diagnostic::new("lifecycle_impl", "lifecycle", "invalid impl"))?,
            requirements: Vec::new(),
            provisions: vec![Provision {
                id: ProvisionId::parse("prov-main", limits)
                    .map_err(|_| Diagnostic::new("lifecycle_prov", "lifecycle", "invalid prov"))?,
                interface: iface.clone(),
            }],
        };
        let worker_decl = ComponentDeclaration {
            key: worker_key.clone(),
            implementation: ImplementationId::parse("worker-impl", limits)
                .map_err(|_| Diagnostic::new("lifecycle_impl", "lifecycle", "invalid impl"))?,
            requirements: vec![Requirement {
                id: RequirementId::parse("req-main", limits)
                    .map_err(|_| Diagnostic::new("lifecycle_req", "lifecycle", "invalid req"))?,
                interface: iface,
            }],
            provisions: Vec::new(),
        };
        let snapshot = component_lifecycle_core::admit_snapshot(
            snap_id,
            vec![provider_decl, worker_decl],
            limits,
        )
        .map_err(|_| Diagnostic::new("lifecycle_catalog", "lifecycle", "catalog refused"))?;
        let target = resolve_target(&snapshot, &worker_key)
            .map_err(|_| Diagnostic::new("lifecycle_target", "lifecycle", "target refused"))?;
        let committed = commit_view(&snapshot, &worker_key, target.clone(), limits)
            .map_err(|_| Diagnostic::new("lifecycle_commit", "lifecycle", "commit refused"))?;

        let lifecycle = Lifecycle::new(worker_key, LifecycleEpisode::first());
        let fence = lifecycle.fence().clone();
        let lifecycle = lifecycle
            .begin_activation(&fence, target)
            .and_then(|lc| lc.activation_succeeded(&fence, committed))
            .map_err(|_| {
                Diagnostic::new("lifecycle_activate", "lifecycle", "activation refused")
            })?;
        Ok(Self { lifecycle, fence })
    }

    /// Current public lifecycle phase.
    #[must_use]
    pub const fn phase(&self) -> LifecyclePhase {
        self.lifecycle.phase()
    }

    /// Active lifecycle fence.
    #[must_use]
    pub const fn fence(&self) -> &LifecycleFence {
        &self.fence
    }

    /// Admit one active in-flight use.
    pub fn admit_use(self) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.admit_use(&self.fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }

    /// Release one in-flight use.
    pub fn release_use(self) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.release_use(&self.fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }

    /// Fence new work and transition to `Draining`.
    pub fn request_drain(self) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.request_drain(&self.fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }

    /// Transition to `Cleaning` (fails closed with [`LifecycleError::UsesRemain`] if uses > 0).
    pub fn begin_cleanup(self) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.begin_cleanup(&self.fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }

    /// Mark cleanup complete (`Cleaned`).
    pub fn cleanup_succeeded(self) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.cleanup_succeeded(&self.fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }

    /// Attempt drain using an explicit caller-supplied fence (for stale-fence checks).
    pub fn request_drain_with_fence(self, fence: &LifecycleFence) -> Result<Self, LifecycleError> {
        let lifecycle = self.lifecycle.request_drain(fence)?;
        Ok(Self {
            lifecycle,
            fence: self.fence,
        })
    }
}

/// Deterministic `#![no_std]` campaign frontier step proof backed by `campaign-core`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignFrontierReplaySummary {
    pub campaign_id: campaign_core::Id,
    pub selected_candidate: campaign_core::Id,
    pub stop_reason: campaign_core::StopReason,
    pub event_count: usize,
    pub replay_state_id: campaign_core::Id,
}

/// Run a deterministic single-candidate campaign lifecycle (`admit -> candidate ->
/// guidance -> plan_next(Select) -> settle(Result) -> plan_next(Stop) -> reconstruct`)
/// entirely inside pure `#![no_std]` `campaign-core`, enforcing `max_outstanding`
/// and budget bounds and verifying log replay equivalence.
///
/// # Errors
/// Returns [`campaign_core::CampaignError`] on invalid bounds, stale projections,
/// or replay mismatches.
pub fn run_deterministic_campaign_frontier_step(
    campaign_label: &str,
    candidate_label: &str,
    budget_units: u64,
    cost_units: u64,
) -> CoreResult<CampaignFrontierReplaySummary> {
    use campaign_core::{
        AdmissionRule, CampaignAdmission, CampaignControlEvent, CandidateRecord, ChildObservation,
        DuplicateCandidateRule, ExplorationBounds, GuidanceRecord, Id, IdKind, NextDecision,
        PolicyImplementation, ProjectionBinding, ResourceAmount, ResultObservation, RootMoment,
        SelectionCountDecay, SelectionEvent, SelectionMode, SelectionProfile, SelectionRequest,
        StoppingRule, admit_campaign, admit_candidates, admit_guidance, admit_result, admit_stop,
        apply_control_event, derive_id, plan_next, reconstruct,
    };

    let map_err = |code: &'static str| {
        move |_err: campaign_core::CampaignError| {
            Diagnostic::new(code, "campaign", "campaign-core refused operation")
        }
    };

    let tag = campaign_label.as_bytes();
    let cand_tag = candidate_label.as_bytes();
    let projection = ProjectionBinding {
        projection_id: Id::absent(),
        graph_id: derive_id(IdKind::Graph, tag, &[]),
        control_branch_id: derive_id(IdKind::ControlBranch, tag, &[]),
        control_branch_name_id: derive_id(IdKind::ControlBranch, b"main", &[]),
        generation: 1,
        head_id: derive_id(IdKind::Head, tag, &[]),
        projection_schema_id: derive_id(
            IdKind::Projection,
            b"kiln.implementation-campaign.v1",
            &[],
        ),
        adapter_id: derive_id(IdKind::Adapter, b"kiln-implementer", &[]),
        control_domain_id: derive_id(IdKind::ControlDomain, b"kiln-campaign", &[]),
    }
    .derive()
    .map_err(map_err("campaign_projection"))?;
    let bounds = ExplorationBounds {
        bounds_id: Id::absent(),
        max_roots: 8,
        max_candidates: 16,
        max_candidate_batch: 8,
        max_retained_candidates: 16,
        max_selections: 8,
        max_guidance_records: 16,
        max_outstanding: 1,
        max_depth: 8,
        max_child_moments: 8,
        max_derived_records: 8,
        max_rank_dimensions: 1,
        max_rank_magnitude: 100,
        max_findings: 8,
        max_control_events: 16,
        max_resource_dimensions: 1,
        max_operation_schemas: 1,
        max_prune_batch: 8,
    }
    .derive()
    .map_err(map_err("campaign_bounds"))?;
    let units_dim = derive_id(IdKind::ResourceDimension, b"attempt-units", &[]);
    let root_id = derive_id(IdKind::RootMoment, tag, &[]);
    let schema_id = derive_id(IdKind::OperationSchema, b"kiln.campaign.member.v1", &[]);
    let admitted = admit_campaign(CampaignAdmission {
        campaign_id: Id::absent(),
        schema_version: campaign_core::CAMPAIGN_SCHEMA_VERSION,
        policy_id: derive_id(IdKind::Policy, b"kiln-campaign-policy", &[]),
        guidance_profile_id: derive_id(IdKind::GuidanceProfile, b"kiln-guidance", &[]),
        entropy_profile_id: derive_id(IdKind::EntropyProfile, b"kiln-deterministic", &[]),
        budget_profile_id: derive_id(IdKind::BudgetProfile, b"kiln-budget", &[]),
        adapter_id: projection.adapter_id,
        control_domain_id: projection.control_domain_id,
        roots: vec![RootMoment {
            moment_id: root_id,
            projection_id: projection.projection_id,
            adapter_id: projection.adapter_id,
        }],
        projection: projection.clone(),
        bounds,
        resource_budgets: vec![ResourceAmount {
            dimension_id: units_dim,
            amount: budget_units,
        }],
        operation_schema_ids: vec![schema_id],
    })
    .map_err(map_err("campaign_admit"))?;
    let mut log = vec![admitted];
    let state = reconstruct(&log).map_err(map_err("campaign_reconstruct"))?;
    let campaign_id = state.admission().campaign_id;
    let adapter_id = state.admission().adapter_id;

    let candidate = CandidateRecord {
        candidate_id: Id::absent(),
        campaign_id,
        parent_moment_id: root_id,
        operation_profile_id: derive_id(IdKind::OperationProfile, cand_tag, &[]),
        operation_schema_id: schema_id,
        source_adapter_id: adapter_id,
        depth: 1,
        cost_profile_id: derive_id(IdKind::CostProfile, b"cost", &[]),
        declared_costs: vec![ResourceAmount {
            dimension_id: units_dim,
            amount: cost_units,
        }],
        operation_generation_profile_id: derive_id(IdKind::Policy, b"generation", &[]),
    };
    let rule = AdmissionRule {
        duplicate_candidate: DuplicateCandidateRule::Reject,
    };
    let coalescing_policy_id = derive_id(IdKind::CoalescingPolicy, b"coalesce", &[]);
    let cand_event = admit_candidates(&state, vec![candidate], rule, coalescing_policy_id)
        .map_err(map_err("campaign_candidate"))?;
    let state = apply_control_event(state, &cand_event).map_err(map_err("campaign_apply"))?;
    log.push(cand_event);

    let candidate_id = state
        .candidates()
        .first()
        .ok_or_else(|| Diagnostic::new("campaign_no_candidate", "campaign", "missing candidate"))?
        .candidate
        .candidate_id;
    let guidance = GuidanceRecord {
        guidance_id: Id::absent(),
        campaign_id,
        candidate_id,
        generation: 1,
        ranks: vec![10],
        source_facts_id: derive_id(IdKind::SourceFacts, cand_tag, &[]),
        ordering_profile_id: state.admission().guidance_profile_id,
        adapter_id,
    };
    let guid_event = admit_guidance(&state, guidance).map_err(map_err("campaign_guidance"))?;
    let state = apply_control_event(state, &guid_event).map_err(map_err("campaign_apply"))?;
    log.push(guid_event);

    let profile = SelectionProfile {
        profile_id: Id::absent(),
        scheduling_policy_id: derive_id(IdKind::SchedulingProfile, b"schedule", &[]),
        admission_policy_id: rule
            .admission_policy_id()
            .map_err(map_err("campaign_policy"))?,
        coalescing_policy_id,
        mode: SelectionMode::Ranked,
        decay: SelectionCountDecay::None,
        stopping: StoppingRule::default(),
        implementation: PolicyImplementation::ProductionCompiled {
            policy_id: state.admission().policy_id,
        },
    }
    .derive()
    .map_err(map_err("campaign_profile"))?;
    let request = SelectionRequest {
        request_id: derive_id(IdKind::Request, b"select-1", &[campaign_id]),
        campaign_id,
        state_id: state.state_id(),
        profile: profile.clone(),
        entropy: None,
        expected_generation: projection.generation,
        expected_head_id: projection.head_id,
    };
    let decision = plan_next(&state, request, &projection)
        .map_err(map_err("campaign_plan_next"))?
        .decision;
    let selection = match decision {
        NextDecision::Select(selection) => selection,
        NextDecision::Wait(_) | NextDecision::Stop(_) => {
            return Err(Diagnostic::new(
                "campaign_not_selected",
                "campaign",
                "campaign-core did not select candidate under current budget",
            ));
        }
    };
    let published = SelectionEvent::new(*selection, profile.clone(), None)
        .map_err(map_err("campaign_selection_event"))?;
    let select_event = CampaignControlEvent::SelectionPublished(published);
    let state = apply_control_event(state, &select_event).map_err(map_err("campaign_apply"))?;
    log.push(select_event);

    let outstanding = state
        .outstanding()
        .first()
        .ok_or_else(|| {
            Diagnostic::new("campaign_no_outstanding", "campaign", "missing outstanding")
        })?
        .clone();
    let selection_id = outstanding.selection_id;
    let child = ChildObservation {
        reservation_id: Id::absent(),
        child_moment_id: derive_id(IdKind::ChildMoment, cand_tag, &[selection_id]),
        discovery_id: Id::absent(),
        event_payload_id: derive_id(IdKind::EventPayload, b"child-payload", &[selection_id]),
    }
    .derive(campaign_id, selection_id)
    .map_err(map_err("campaign_child"))?;
    let result = ResultObservation {
        result_id: Id::absent(),
        campaign_id,
        selection_id,
        parent_moment_id: outstanding.parent_moment_id,
        operation_id: outstanding.operation_id,
        adapter_id,
        payload_id: derive_id(IdKind::EventPayload, b"result-payload", &[selection_id]),
        children: vec![child],
        findings: Vec::new(),
        derived_records: Vec::new(),
        reward: None,
    };
    let res_event = admit_result(&state, result).map_err(map_err("campaign_result"))?;
    let state = apply_control_event(state, &res_event).map_err(map_err("campaign_apply"))?;
    log.push(res_event);

    let stop_request = SelectionRequest {
        request_id: derive_id(IdKind::Request, b"select-2", &[campaign_id]),
        campaign_id,
        state_id: state.state_id(),
        profile,
        entropy: None,
        expected_generation: projection.generation,
        expected_head_id: projection.head_id,
    };
    let stop_decision = plan_next(&state, stop_request, &projection)
        .map_err(map_err("campaign_plan_stop"))?
        .decision;
    let stop_reason = match stop_decision {
        NextDecision::Stop(stop) => stop.reason,
        NextDecision::Select(_) | NextDecision::Wait(_) => {
            return Err(Diagnostic::new(
                "campaign_expected_stop",
                "campaign",
                "campaign-core did not stop after exhausting budget",
            ));
        }
    };
    let stop_event = admit_stop(&state, stop_reason.clone()).map_err(map_err("campaign_stop"))?;
    let state = apply_control_event(state, &stop_event).map_err(map_err("campaign_apply"))?;
    log.push(stop_event);

    let replayed = reconstruct(&log).map_err(map_err("campaign_replay"))?;
    if replayed != state {
        return Err(Diagnostic::new(
            "campaign_replay_mismatch",
            "campaign",
            "campaign-core log replay diverged",
        ));
    }

    Ok(CampaignFrontierReplaySummary {
        campaign_id,
        selected_candidate: candidate_id,
        stop_reason,
        event_count: log.len(),
        replay_state_id: replayed.state_id(),
    })
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;

    use super::*;

    // r[verify kiln.eco.core.schema_identity.blake3]
    #[test]
    fn content_identity_core_derives_stable_digest_and_rejects_bad_domains() {
        let d1 = derive_domain_content_id("kiln.core.bridge.v1", b"payload")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let d2 = derive_domain_content_id("kiln.core.bridge.v1", b"payload")
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(d1, d2);
        assert!(derive_domain_content_id("", b"payload").is_err());
        assert!(derive_domain_content_id("unversioned-domain", b"payload").is_err());
        assert!(derive_domain_content_id("kiln.secret.token.v1", b"payload").is_err());
    }

    // r[verify kiln.eco.core.execution_graph.cycle]
    // r[verify kiln.eco.core.execution_graph.waves]
    #[test]
    fn execution_graph_core_plans_bounded_waves_and_rejects_cycles() {
        let plan = plan_execution_dag_waves(
            &["base", "svc-a", "svc-b", "app"],
            &[
                ("svc-a", "base"),
                ("svc-b", "base"),
                ("app", "svc-a"),
                ("app", "svc-b"),
            ],
            1,
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            plan.topological_order.first().map(String::as_str),
            Some("base")
        );
        assert_eq!(
            plan.topological_order.last().map(String::as_str),
            Some("app")
        );
        assert_eq!(
            plan.waves,
            vec![
                vec!["base".to_string()],
                vec!["svc-a".to_string()],
                vec!["svc-b".to_string()],
                vec!["app".to_string()],
            ]
        );

        let cyclic = plan_execution_dag_waves(&["a", "b"], &[("a", "b"), ("b", "a")], 2);
        let Err(diags) = cyclic else {
            unreachable!("cycle must fail closed");
        };
        assert!(
            diags
                .iter()
                .any(|d| d.code == DiagnosticCode::CycleDetected)
        );

        // Zero concurrency fails closed.
        assert!(plan_execution_dag_waves(&["a"], &[], 0).is_err());
    }

    // r[verify kiln.eco.core.admission_lifecycle.drain]
    #[test]
    fn component_lifecycle_core_enforces_drain_before_cleanup_and_rejects_stale_fence() {
        let harness = ProviderLifecycleHarness::activate_provider_worker(
            "kiln-snap-1",
            "github-provider",
            "impl-worker",
            "kiln.provider.v1",
        )
        .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(harness.phase(), LifecyclePhase::Active);

        // Stale episode fence fails closed.
        let mut stale_fence = harness.fence().clone();
        stale_fence.episode = LifecycleEpisode::new(2).unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(
            harness.clone().request_drain_with_fence(&stale_fence),
            Err(LifecycleError::StaleEpisode)
        );

        // Active use blocks cleanup until released; draining refuses new uses.
        let harness = harness
            .admit_use()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let harness = harness
            .request_drain()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(harness.phase(), LifecyclePhase::Draining);
        assert_eq!(
            harness.clone().admit_use(),
            Err(LifecycleError::InvalidPhase(LifecyclePhase::Draining))
        );
        assert!(matches!(
            harness.clone().begin_cleanup(),
            Err(LifecycleError::UsesRemain(_))
        ));

        let harness = harness
            .release_use()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let harness = harness
            .begin_cleanup()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(harness.phase(), LifecyclePhase::Cleaning);
        let harness = harness
            .cleanup_succeeded()
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(harness.phase(), LifecyclePhase::Cleaned);
    }

    // r[verify kiln.eco.core.campaign.parity]
    // r[verify kiln.eco.core.campaign.bounds]
    #[test]
    fn campaign_core_deterministic_frontier_replays_and_stops_on_exhausted_budget() {
        let summary_a = run_deterministic_campaign_frontier_step("kiln-wave-2", "member-1", 1, 1)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        let summary_b = run_deterministic_campaign_frontier_step("kiln-wave-2", "member-1", 1, 1)
            .unwrap_or_else(|e| unreachable!("{e:?}"));
        assert_eq!(summary_a, summary_b);
        assert_eq!(summary_a.event_count, 6);
        assert!(matches!(
            summary_a.stop_reason,
            campaign_core::StopReason::BudgetExhausted { .. }
        ));

        // Zero budget refuses selection (fails closed before selecting any candidate).
        assert!(run_deterministic_campaign_frontier_step("kiln-wave-2", "member-1", 0, 1).is_err());
    }
}
