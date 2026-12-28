//! Wave 4 Self-Deriving Lattice Fabric integration for `kiln-adapter-lattice`:
//!
//! 1. [`ImmutableTreeSnapshot`] conflict-free barrier-free ready-frontier dispatch
//!    ([`ReadyFrontierDispatcher`]).
//! 2. `lattice.agent-revision-lifecycle.v1` FOD binding and deterministic
//!    revocation-cascade DRF `--re-infer` remediation planning
//!    ([`plan_agent_revision_revocation_cascade`]).
//! 3. Repo-pinned `b3:<64 hex>` WASM Cairn pack invocation (forbidding ambient
//!    `$PATH` `cairn`) and Cairn obligation -> `workflow-intent` compile/compare
//!    owner-readmission bridge.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::workflow_intent::{
    INTENT_SCHEMA, IntentAlternative, IntentCohort, IntentCoverage, IntentObligation,
    IntentObservationContract, MAX_INTENT_OBLIGATIONS, WorkflowIntent,
};

/// Canonical schema version for Lattice agent-revision lifecycle FOD bindings.
pub const AGENT_REVISION_LIFECYCLE_SCHEMA: &str = "lattice.agent-revision-lifecycle.v1";
/// Canonical WIT interface for repo-pinned WASM Cairn operation packs.
pub const WASM_CAIRN_OPERATION_INTERFACE: &str = "lattice:operation-pack/operation@1.0.0";
/// Required prefix for locked content-addressed WASM packs (`b3:<64 hex>`).
pub const LOCKED_B3_PREFIX: &str = "b3:";
/// Domain tag separating revocation cascade plan digests.
pub const REVOCATION_CASCADE_PLAN_DOMAIN: &str = "kiln.lattice.revocation-cascade-plan.v1";
/// Domain tag separating workflow-intent plan comparison digests.
pub const WORKFLOW_INTENT_DIFF_DOMAIN: &str = "kiln.lattice.workflow-intent-diff.v1";
/// Domain tag separating canonical compiled workflow-intent DAG plan IDs.
pub const WORKFLOW_INTENT_PLAN_DOMAIN: &str = "kiln.lattice.workflow-intent-plan.v1";
/// Maximum number of DAG nodes scheduled by one ready-frontier dispatcher.
pub const MAX_FRONTIER_NODES: usize = 1024;
/// Maximum number of FOD bindings evaluated in one revocation cascade.
pub const MAX_REVOCATION_BINDINGS: usize = 4096;
/// Maximum UTF-8 byte length of identifiers.
pub const MAX_FABRIC_ID_BYTES: usize = 256;

/// Returns `true` iff `value` is a locked `b3:<64 lowercase hex>` WASM pack reference.
#[must_use]
pub fn is_locked_b3_pack_ref(value: &str) -> bool {
    value
        .strip_prefix(LOCKED_B3_PREFIX)
        .is_some_and(kiln_types::is_hex64)
}

/// Fail-closed errors for Wave 4 Lattice fabric scheduling, agent-revision
/// governance, pinned WASM Cairn invocation, and workflow-intent bridging.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wave4FabricError {
    InvalidDigest {
        field: &'static str,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    DuplicateNodeId {
        node_id: String,
    },
    UnknownParentNode {
        node_id: String,
        parent_id: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    ZeroDrfWeight {
        commit_drv_id: String,
    },
    ZeroDrfQuota {
        tenant: String,
    },
    AmbientCairnBinaryForbidden {
        pack_ref: String,
    },
    AmbientHostImportForbidden {
        import_name: String,
    },
    PackBytesDigestMismatch {
        expected: String,
        actual: String,
    },
    InvalidOperationInterface {
        actual: String,
    },
    CyclicDag {
        remaining_nodes: Vec<String>,
    },
    DuplicateObligationId {
        obligation_id: String,
    },
    UnknownObligationPrerequisite {
        obligation_id: String,
        prerequisite_id: String,
    },
    EmptyObligations,
}

impl fmt::Display for Wave4FabricError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::InvalidIdentifier { field } => {
                write!(f, "identifier '{field}' is empty, oversized, or invalid")
            }
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::DuplicateNodeId { node_id } => {
                write!(f, "duplicate frontier DAG node_id '{node_id}'")
            }
            Self::UnknownParentNode { node_id, parent_id } => {
                write!(
                    f,
                    "frontier node '{node_id}' references unknown parent '{parent_id}'"
                )
            }
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::ZeroDrfWeight { commit_drv_id } => {
                write!(
                    f,
                    "FOD binding '{commit_drv_id}' must declare non-zero drf_weight"
                )
            }
            Self::ZeroDrfQuota { tenant } => {
                write!(f, "DRF quota for tenant '{tenant}' must be non-zero")
            }
            Self::AmbientCairnBinaryForbidden { pack_ref } => write!(
                f,
                "ambient or unlocked Cairn invocation '{pack_ref}' is forbidden; require locked b3:<64 hex> WASM pack"
            ),
            Self::AmbientHostImportForbidden { import_name } => write!(
                f,
                "ambient host import '{import_name}' is forbidden in pinned WASM Cairn packs"
            ),
            Self::PackBytesDigestMismatch { expected, actual } => write!(
                f,
                "WASM Cairn pack digest '{actual}' does not match repo-pinned ref '{expected}'"
            ),
            Self::InvalidOperationInterface { actual } => write!(
                f,
                "invalid operation_interface '{actual}'; expected '{WASM_CAIRN_OPERATION_INTERFACE}'"
            ),
            Self::CyclicDag { remaining_nodes } => write!(
                f,
                "cyclic DAG detected across nodes: {}",
                remaining_nodes.join(", ")
            ),
            Self::DuplicateObligationId { obligation_id } => {
                write!(f, "duplicate Cairn obligation id '{obligation_id}'")
            }
            Self::UnknownObligationPrerequisite {
                obligation_id,
                prerequisite_id,
            } => write!(
                f,
                "Cairn obligation '{obligation_id}' references unknown prerequisite '{prerequisite_id}'"
            ),
            Self::EmptyObligations => {
                write!(
                    f,
                    "Cairn obligation export must contain at least one obligation"
                )
            }
        }
    }
}

impl std::error::Error for Wave4FabricError {}

// ===========================================================================
// 1. ImmutableTreeSnapshot(tree_id) Barrier-Free Ready-Frontier Dispatch
// ===========================================================================

/// Conflict-free immutable BLAKE3 `tree_id` snapshot alias declared by
/// read/verify DAG nodes so Choregraph/Lattice can dispatch them the instant
/// their exact parent finishes without blocking on unrelated wave arms.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct ImmutableTreeSnapshot(pub String);

impl ImmutableTreeSnapshot {
    /// Validates and wraps a canonical lowercase 64-hex BLAKE3 `tree_id`.
    // r[impl derive.w4.barrier_free_frontier]
    pub fn new(tree_id: String) -> Result<Self, Wave4FabricError> {
        if !kiln_types::is_hex64(&tree_id) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "immutable_tree_snapshot.tree_id",
            });
        }
        Ok(Self(tree_id))
    }

    /// Returns the canonical 64-hex BLAKE3 `tree_id`.
    #[must_use]
    pub fn tree_id(&self) -> &str {
        &self.0
    }
}

/// Access pattern of a DAG node for conflict-free frontier dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontierNodeKind {
    /// Read/verify node bound to an immutable `tree_id`: strictly conflict-free
    /// with every other `ReadVerify` node, even on the exact same `tree_id`.
    ReadVerify { snapshot: ImmutableTreeSnapshot },
    /// Mutating node targeting a mutable ref/branch; serializes against other
    /// active mutations on the exact same `target_branch`.
    Mutate { target_branch: String },
}

/// Single DAG node registered with [`ReadyFrontierDispatcher`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontierNodeSpec {
    pub node_id: String,
    pub wave_arm: String,
    pub parents: Vec<String>,
    pub kind: FrontierNodeKind,
}

/// Barrier-free ready-frontier scheduling decision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FrontierDispatchBatch {
    /// Nodes immediately eligible for concurrent execution right now.
    pub dispatchable_node_ids: Vec<String>,
    /// Nodes whose parents finished, deferred only because an active mutator
    /// already holds the same mutable `target_branch`.
    pub deferred_mutable_conflicts: Vec<String>,
}

/// Barrier-free ready-frontier DAG scheduler using [`ImmutableTreeSnapshot`]
/// aliases to eliminate whole-wave synchronization barriers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReadyFrontierDispatcher {
    nodes: BTreeMap<String, FrontierNodeSpec>,
}

impl ReadyFrontierDispatcher {
    /// Validates a DAG of [`FrontierNodeSpec`]s and constructs a dispatcher.
    // r[impl derive.w4.barrier_free_frontier]
    pub fn new(specs: Vec<FrontierNodeSpec>) -> Result<Self, Wave4FabricError> {
        if specs.len() > MAX_FRONTIER_NODES {
            return Err(Wave4FabricError::BoundExceeded {
                collection: "frontier_nodes",
                count: specs.len(),
                max: MAX_FRONTIER_NODES,
            });
        }
        let mut nodes = BTreeMap::new();
        for spec in specs {
            validate_id(&spec.node_id, "frontier.node_id")?;
            validate_id(&spec.wave_arm, "frontier.wave_arm")?;
            match &spec.kind {
                FrontierNodeKind::ReadVerify { snapshot } => {
                    if !kiln_types::is_hex64(snapshot.tree_id()) {
                        return Err(Wave4FabricError::InvalidDigest {
                            field: "immutable_tree_snapshot.tree_id",
                        });
                    }
                }
                FrontierNodeKind::Mutate { target_branch } => {
                    validate_id(target_branch, "frontier.target_branch")?;
                }
            }
            if nodes.contains_key(&spec.node_id) {
                return Err(Wave4FabricError::DuplicateNodeId {
                    node_id: spec.node_id,
                });
            }
            nodes.insert(spec.node_id.clone(), spec);
        }

        for (node_id, spec) in &nodes {
            for parent_id in &spec.parents {
                if !nodes.contains_key(parent_id) {
                    return Err(Wave4FabricError::UnknownParentNode {
                        node_id: node_id.clone(),
                        parent_id: parent_id.clone(),
                    });
                }
            }
        }

        // Fail closed on any cycle (including self-loops) via deterministic Kahn ordering.
        let adj: BTreeMap<&str, Vec<&str>> = nodes
            .iter()
            .map(|(id, spec)| {
                (
                    id.as_str(),
                    spec.parents.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        let _ = compute_topological_waves(&adj)?;

        Ok(Self { nodes })
    }

    /// Computes the next barrier-free dispatch batch given already-completed and
    /// currently-running node IDs.
    ///
    /// A node is ready the instant every parent in `spec.parents` is in
    /// `completed_nodes` — regardless of whether unrelated wave arms have
    /// finished. Multiple `ReadVerify` nodes sharing the same
    /// [`ImmutableTreeSnapshot`] NEVER conflict and dispatch concurrently.
    // r[impl derive.w4.barrier_free_frontier]
    #[must_use]
    pub fn next_ready_frontier(
        &self,
        completed_nodes: &BTreeSet<String>,
        in_flight_nodes: &BTreeSet<String>,
    ) -> FrontierDispatchBatch {
        let mut locked_mutable_branches: BTreeSet<String> = BTreeSet::new();
        for running_id in in_flight_nodes {
            if let Some(spec) = self.nodes.get(running_id)
                && let FrontierNodeKind::Mutate { target_branch } = &spec.kind
            {
                locked_mutable_branches.insert(target_branch.clone());
            }
        }

        let mut dispatchable_node_ids = Vec::new();
        let mut deferred_mutable_conflicts = Vec::new();

        for (node_id, spec) in &self.nodes {
            if completed_nodes.contains(node_id) || in_flight_nodes.contains(node_id) {
                continue;
            }
            let parents_done = spec
                .parents
                .iter()
                .all(|parent| completed_nodes.contains(parent));
            if !parents_done {
                continue;
            }
            match &spec.kind {
                FrontierNodeKind::ReadVerify { .. } => {
                    dispatchable_node_ids.push(node_id.clone());
                }
                FrontierNodeKind::Mutate { target_branch } => {
                    if locked_mutable_branches.insert(target_branch.clone()) {
                        dispatchable_node_ids.push(node_id.clone());
                    } else {
                        deferred_mutable_conflicts.push(node_id.clone());
                    }
                }
            }
        }

        FrontierDispatchBatch {
            dispatchable_node_ids,
            deferred_mutable_conflicts,
        }
    }

    /// Computes the next barrier-free ready frontier while short-circuiting any
    /// ready nodes whose outputs are already memoized in the fleet Iroh-CAS
    /// (`memoized_node_outputs`: `node_id -> output_tree_id`), immediately
    /// releasing their downstream [`ImmutableTreeSnapshot`] children in the same
    /// scheduling pass.
    // r[impl derive.w4.barrier_free_frontier]
    // r[impl derive.w4.iroh_memo_cutoff]
    #[must_use]
    pub fn next_ready_frontier_with_memo(
        &self,
        completed_nodes: &BTreeSet<String>,
        in_flight_nodes: &BTreeSet<String>,
        memoized_node_outputs: &BTreeMap<String, String>,
    ) -> MemoizedFrontierDispatchBatch {
        let mut effective_completed = completed_nodes.clone();
        let mut memo_skipped_node_ids = Vec::new();

        loop {
            let mut progressed = false;
            for (node_id, spec) in &self.nodes {
                if effective_completed.contains(node_id) || in_flight_nodes.contains(node_id) {
                    continue;
                }
                let parents_done = spec
                    .parents
                    .iter()
                    .all(|parent| effective_completed.contains(parent));
                if !parents_done {
                    continue;
                }
                if memoized_node_outputs
                    .get(node_id)
                    .is_some_and(|tree_id| kiln_types::is_hex64(tree_id))
                {
                    effective_completed.insert(node_id.clone());
                    memo_skipped_node_ids.push(node_id.clone());
                    progressed = true;
                }
            }
            if !progressed {
                break;
            }
        }

        let batch = self.next_ready_frontier(&effective_completed, in_flight_nodes);
        MemoizedFrontierDispatchBatch {
            memo_skipped_node_ids,
            dispatchable_node_ids: batch.dispatchable_node_ids,
            deferred_mutable_conflicts: batch.deferred_mutable_conflicts,
        }
    }
}

/// Ready-frontier batch accounting for Iroh-CAS memoized early-cutoff skips.
// r[impl derive.w4.barrier_free_frontier]
// r[impl derive.w4.iroh_memo_cutoff]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemoizedFrontierDispatchBatch {
    /// Ready nodes satisfied directly from the fleet Iroh-CAS memoizer.
    pub memo_skipped_node_ids: Vec<String>,
    /// Remaining ready nodes eligible for immediate concurrent dispatch.
    pub dispatchable_node_ids: Vec<String>,
    /// Mutating nodes deferred only due to an active mutator on the same branch.
    pub deferred_mutable_conflicts: Vec<String>,
}

// ===========================================================================
// 2. Agent-Revision FOD Binding & Revocation-Cascade DRF `--re-infer` Planner
// ===========================================================================

/// Binding recorded on every Kiln FOD commit from `lattice.agent-revision-lifecycle.v1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRevisionFodBinding {
    pub schema_version: String,
    pub agent_revision_id: String,
    pub qualification_ref: String,
    pub repo_id: String,
    pub commit_drv_id: String,
    pub expected_tree_id: String,
    pub drf_tenant: String,
    pub drf_weight: u64,
}

impl AgentRevisionFodBinding {
    /// Fail-closed validation of one FOD agent-revision lifecycle binding.
    // r[impl derive.w4.agent_rev_fod]
    pub fn validate(&self) -> Result<(), Wave4FabricError> {
        if self.schema_version != AGENT_REVISION_LIFECYCLE_SCHEMA {
            return Err(Wave4FabricError::InvalidSchema {
                expected: AGENT_REVISION_LIFECYCLE_SCHEMA,
                actual: self.schema_version.clone(),
            });
        }
        if !kiln_types::is_hex64(&self.agent_revision_id) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "fod.agent_revision_id",
            });
        }
        if !kiln_types::is_hex64(&self.qualification_ref) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "fod.qualification_ref",
            });
        }
        if !kiln_types::is_hex64(&self.commit_drv_id) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "fod.commit_drv_id",
            });
        }
        if !kiln_types::is_hex64(&self.expected_tree_id) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "fod.expected_tree_id",
            });
        }
        validate_id(&self.repo_id, "fod.repo_id")?;
        validate_id(&self.drf_tenant, "fod.drf_tenant")?;
        if self.drf_weight == 0 {
            return Err(Wave4FabricError::ZeroDrfWeight {
                commit_drv_id: self.commit_drv_id.clone(),
            });
        }
        Ok(())
    }
}

/// Request to plan a deterministic revocation-cascade `--re-infer` queue across
/// all enrolled Kiln repositories when Lattice revokes an `agent_revision_id`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevocationCascadeRequest {
    pub revoked_agent_revision_id: String,
    pub revocation_reason: String,
    pub enrolled_fod_commits: Vec<AgentRevisionFodBinding>,
    /// Per-tenant DRF capacity quota (defaults to 1 if a tenant is omitted).
    pub drf_tenant_quotas: BTreeMap<String, u64>,
}

/// Single queued `--re-infer` remediation work item scheduled under DRF fairness.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReInferRemediationItem {
    pub drf_priority_rank: usize,
    pub repo_id: String,
    pub commit_drv_id: String,
    pub expected_tree_id: String,
    pub revoked_agent_revision_id: String,
    pub qualification_ref: String,
    pub drf_tenant: String,
    pub drf_weight: u64,
    pub command_args: Vec<String>,
}

/// Deterministic DRF-scheduled revocation-cascade remediation plan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RevocationCascadePlan {
    pub revoked_agent_revision_id: String,
    pub affected_repos: Vec<String>,
    pub remediation_queue: Vec<ReInferRemediationItem>,
    pub plan_digest: String,
}

/// Emits a deterministic list of affected FOD commits across all enrolled repos
/// and schedules `--re-infer` remediation items under Dominant Resource Fairness
/// (lowest `allocated / quota` share first, with deterministic lexicographic
/// tie-breaking by `(drf_tenant, repo_id, commit_drv_id)`).
// r[impl derive.w4.agent_rev_fod]
// r[impl derive.w4.revocation_cascade]
pub fn plan_agent_revision_revocation_cascade(
    req: &RevocationCascadeRequest,
) -> Result<RevocationCascadePlan, Wave4FabricError> {
    if !kiln_types::is_hex64(&req.revoked_agent_revision_id) {
        return Err(Wave4FabricError::InvalidDigest {
            field: "revoked_agent_revision_id",
        });
    }
    validate_id(&req.revocation_reason, "revocation_reason")?;
    if req.enrolled_fod_commits.len() > MAX_REVOCATION_BINDINGS {
        return Err(Wave4FabricError::BoundExceeded {
            collection: "enrolled_fod_commits",
            count: req.enrolled_fod_commits.len(),
            max: MAX_REVOCATION_BINDINGS,
        });
    }
    for (tenant, &quota) in &req.drf_tenant_quotas {
        validate_id(tenant, "drf_tenant_quotas.key")?;
        if quota == 0 {
            return Err(Wave4FabricError::ZeroDrfQuota {
                tenant: tenant.clone(),
            });
        }
    }

    // Group affected bindings by tenant, sorted deterministically inside each tenant.
    let mut per_tenant: BTreeMap<String, Vec<&AgentRevisionFodBinding>> = BTreeMap::new();
    let mut affected_repos_set: BTreeSet<String> = BTreeSet::new();
    for binding in &req.enrolled_fod_commits {
        binding.validate()?;
        if binding.agent_revision_id == req.revoked_agent_revision_id {
            affected_repos_set.insert(binding.repo_id.clone());
            per_tenant
                .entry(binding.drf_tenant.clone())
                .or_default()
                .push(binding);
        }
    }
    for queue in per_tenant.values_mut() {
        queue.sort_by(|left, right| {
            left.repo_id
                .cmp(&right.repo_id)
                .then_with(|| left.commit_drv_id.cmp(&right.commit_drv_id))
        });
    }

    let mut tenant_allocated: BTreeMap<String, u128> = BTreeMap::new();
    let mut tenant_cursor: BTreeMap<String, usize> = BTreeMap::new();
    let total_affected: usize = per_tenant.values().map(Vec::len).sum();
    let mut remediation_queue = Vec::with_capacity(total_affected);

    // Greedy DRF scheduling: pick the tenant with the smallest exact rational
    // dominant share `allocated_a / quota_a < allocated_b / quota_b`
    // (cross-multiplied in u128 to avoid floating-point nondeterminism).
    while remediation_queue.len() < total_affected {
        let mut chosen_tenant: Option<String> = None;
        let mut chosen_share: (u128, u128) = (u128::MAX, 1);

        for (tenant, items) in &per_tenant {
            let cursor = tenant_cursor.get(tenant).copied().unwrap_or(0);
            if cursor >= items.len() {
                continue;
            }
            let allocated = tenant_allocated.get(tenant).copied().unwrap_or(0);
            let quota = u128::from(req.drf_tenant_quotas.get(tenant).copied().unwrap_or(1));
            let is_better = match &chosen_tenant {
                None => true,
                Some(_) => {
                    let lhs = allocated.saturating_mul(chosen_share.1);
                    let rhs = chosen_share.0.saturating_mul(quota);
                    lhs < rhs
                }
            };
            if is_better {
                chosen_tenant = Some(tenant.clone());
                chosen_share = (allocated, quota);
            }
        }

        let Some(tenant) = chosen_tenant else {
            break;
        };
        let cursor = tenant_cursor.get(&tenant).copied().unwrap_or(0);
        let Some(binding) = per_tenant.get(&tenant).and_then(|items| items.get(cursor)) else {
            break;
        };
        tenant_cursor.insert(tenant.clone(), cursor.saturating_add(1));
        let next_alloc = tenant_allocated
            .get(&tenant)
            .copied()
            .unwrap_or(0)
            .saturating_add(u128::from(binding.drf_weight));
        tenant_allocated.insert(tenant, next_alloc);

        let rank = remediation_queue.len();
        remediation_queue.push(ReInferRemediationItem {
            drf_priority_rank: rank,
            repo_id: binding.repo_id.clone(),
            commit_drv_id: binding.commit_drv_id.clone(),
            expected_tree_id: binding.expected_tree_id.clone(),
            revoked_agent_revision_id: binding.agent_revision_id.clone(),
            qualification_ref: binding.qualification_ref.clone(),
            drf_tenant: binding.drf_tenant.clone(),
            drf_weight: binding.drf_weight,
            command_args: vec![
                "kiln-fleet".to_owned(),
                "fod".to_owned(),
                "--re-infer".to_owned(),
                "--repo".to_owned(),
                binding.repo_id.clone(),
                "--drv".to_owned(),
                binding.commit_drv_id.clone(),
                "--revoked-revision".to_owned(),
                binding.agent_revision_id.clone(),
            ],
        });
    }

    let plan_digest = compute_revocation_plan_digest(
        &req.revoked_agent_revision_id,
        &req.revocation_reason,
        &remediation_queue,
    );

    Ok(RevocationCascadePlan {
        revoked_agent_revision_id: req.revoked_agent_revision_id.clone(),
        affected_repos: affected_repos_set.into_iter().collect(),
        remediation_queue,
        plan_digest,
    })
}

fn compute_revocation_plan_digest(
    revoked_revision: &str,
    reason: &str,
    queue: &[ReInferRemediationItem],
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [REVOCATION_CASCADE_PLAN_DOMAIN, revoked_revision, reason] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    for item in queue {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, item.repo_id.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, item.commit_drv_id.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, item.drf_tenant.as_bytes());
        let rank_u64 = u64::try_from(item.drf_priority_rank).unwrap_or(u64::MAX);
        hasher.update(&rank_u64.to_le_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

// ===========================================================================
// 3. Pinned WASM Cairn Invocation & Obligation -> workflow-intent Bridge
// ===========================================================================

/// Repo-pinned `b3:<64 hex>` WASM Cairn Operation-Pack invocation descriptor.
/// Ambient `$PATH` `cairn` binaries and unpinned paths are strictly forbidden.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PinnedWasmCairnInvocation {
    /// Locked `b3:<64 lowercase hex>` WASM Cairn pack reference.
    pub pack_ref: String,
    /// Must equal `lattice:operation-pack/operation@1.0.0`.
    pub operation_interface: String,
    /// Immutable repo root `tree_id` passed into the zero-syscall Cairn pack.
    pub repo_root_tree_id: String,
    /// Deterministic arguments passed to the Cairn pack entrypoint.
    pub args: Vec<String>,
    /// Ambient host binary fallback MUST remain `false`.
    pub allow_ambient_path_fallback: bool,
}

impl PinnedWasmCairnInvocation {
    /// Fail-closed validation rejecting ambient `$PATH` `cairn` or unpinned refs.
    // r[impl derive.w5.wasm_cairn_sync]
    pub fn validate(&self) -> Result<(), Wave4FabricError> {
        if self.allow_ambient_path_fallback || !is_locked_b3_pack_ref(&self.pack_ref) {
            return Err(Wave4FabricError::AmbientCairnBinaryForbidden {
                pack_ref: self.pack_ref.clone(),
            });
        }
        if self.operation_interface != WASM_CAIRN_OPERATION_INTERFACE {
            return Err(Wave4FabricError::InvalidOperationInterface {
                actual: self.operation_interface.clone(),
            });
        }
        if !kiln_types::is_hex64(&self.repo_root_tree_id) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "wasm_cairn.repo_root_tree_id",
            });
        }
        for arg in &self.args {
            validate_id(arg, "wasm_cairn.args")?;
        }
        Ok(())
    }

    /// Verify raw WASM Cairn Operation-Pack bytes against this repo-pinned
    /// `b3:<64 hex>` digest and reject any ambient host imports fail-closed.
    // r[impl derive.w5.wasm_cairn_sync]
    pub fn verify_pinned_pack_bytes(
        &self,
        wasm_bytes: &[u8],
        declared_imports: &[String],
    ) -> Result<String, Wave4FabricError> {
        self.validate()?;
        if let Some(import_name) = declared_imports.first() {
            return Err(Wave4FabricError::AmbientHostImportForbidden {
                import_name: import_name.clone(),
            });
        }
        let actual = format!("{LOCKED_B3_PREFIX}{}", blake3::hash(wasm_bytes).to_hex());
        if actual != self.pack_ref {
            return Err(Wave4FabricError::PackBytesDigestMismatch {
                expected: self.pack_ref.clone(),
                actual,
            });
        }
        Ok(actual)
    }
}

/// Typed obligation exported from a repo-pinned WASM Cairn pack for direct
/// compilation into `lattice.workflow-intent.v1`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnExportedObligation {
    pub id: String,
    pub obligation_identity: String,
    pub operation_class: String,
    pub action_identity: String,
    pub prerequisites: Vec<String>,
    pub required_capabilities: BTreeSet<String>,
}

/// Export bundle emitted by a pinned WASM Cairn pack for a change.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CairnObligationExport {
    pub change_id: String,
    pub wasm_cairn: PinnedWasmCairnInvocation,
    pub cohort: IntentCohort,
    pub implementation_identity: String,
    pub obligations: Vec<CairnExportedObligation>,
}

/// Compiles a validated [`CairnObligationExport`] directly into a canonical
/// `lattice.workflow-intent.v1` [`WorkflowIntent`] without hand-maintained glue.
// r[impl derive.w4.self_deriving_dag]
pub fn compile_cairn_obligations_to_workflow_intent(
    export: &CairnObligationExport,
) -> Result<WorkflowIntent, Wave4FabricError> {
    validate_id(&export.change_id, "cairn_export.change_id")?;
    export.wasm_cairn.validate()?;
    if !kiln_types::is_hex64(&export.implementation_identity) {
        return Err(Wave4FabricError::InvalidDigest {
            field: "cairn_export.implementation_identity",
        });
    }
    if export.obligations.is_empty() {
        return Err(Wave4FabricError::EmptyObligations);
    }
    if export.obligations.len() > MAX_INTENT_OBLIGATIONS {
        return Err(Wave4FabricError::BoundExceeded {
            collection: "cairn_export.obligations",
            count: export.obligations.len(),
            max: MAX_INTENT_OBLIGATIONS,
        });
    }

    let mut sorted_obs: Vec<&CairnExportedObligation> = export.obligations.iter().collect();
    sorted_obs.sort_by(|left, right| left.id.cmp(&right.id));

    let mut seen_ids = BTreeSet::new();
    for ob in &sorted_obs {
        validate_id(&ob.id, "obligation.id")?;
        if !seen_ids.insert(ob.id.as_str()) {
            return Err(Wave4FabricError::DuplicateObligationId {
                obligation_id: ob.id.clone(),
            });
        }
    }

    let mut adj: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for ob in &sorted_obs {
        for prereq in &ob.prerequisites {
            if !seen_ids.contains(prereq.as_str()) {
                return Err(Wave4FabricError::UnknownObligationPrerequisite {
                    obligation_id: ob.id.clone(),
                    prerequisite_id: prereq.clone(),
                });
            }
        }
        adj.insert(
            ob.id.as_str(),
            ob.prerequisites.iter().map(String::as_str).collect(),
        );
    }
    let _ = compute_topological_waves(&adj)?;

    let mut intent_obligations = Vec::with_capacity(sorted_obs.len());
    let mut alt_obligation_ids = BTreeSet::new();

    for ob in sorted_obs {
        if !kiln_types::is_hex64(&ob.obligation_identity) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "obligation.obligation_identity",
            });
        }
        validate_id(&ob.operation_class, "obligation.operation_class")?;
        if !kiln_types::is_hex64(&ob.action_identity) {
            return Err(Wave4FabricError::InvalidDigest {
                field: "obligation.action_identity",
            });
        }
        let mut prereqs = ob.prerequisites.clone();
        prereqs.sort();
        prereqs.dedup();
        alt_obligation_ids.insert(ob.id.clone());

        intent_obligations.push(IntentObligation {
            id: ob.id.clone(),
            obligation_identity: ob.obligation_identity.clone(),
            guidance_identity: ob.obligation_identity.clone(),
            remaining_condition_identity: ob.action_identity.clone(),
            operation_class: ob.operation_class.clone(),
            action_identity: ob.action_identity.clone(),
            prerequisites: prereqs,
            required_observations: vec![IntentObservationContract {
                id: format!("obs.{}", ob.id),
                schema: "cairn.workflow-obligation-evidence-reference.v1".to_owned(),
                predicate_identity: ob.obligation_identity.clone(),
            }],
            precondition_identity: export.wasm_cairn.repo_root_tree_id.clone(),
            required_capabilities: ob.required_capabilities.clone(),
        });
    }

    let alt_id = format!("cairn.{}", export.change_id);
    Ok(WorkflowIntent {
        schema: INTENT_SCHEMA.to_owned(),
        cohort: export.cohort.clone(),
        coverage: IntentCoverage::Complete,
        unsupported_fields: Vec::new(),
        obligations: intent_obligations,
        alternatives: vec![IntentAlternative {
            id: alt_id.clone(),
            implementation_identity: export.implementation_identity.clone(),
            obligations: alt_obligation_ids,
        }],
        selected_alternative: Some(alt_id),
    })
}

/// Result of comparing two compiled `lattice.workflow-intent.v1` plans to enforce
/// explicit owner readmission on any obligation diff (`workflow-intent compare`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowIntentCompareVerdict {
    /// Obligations and identities are identical; no owner readmission required.
    Unchanged { intent_digest: String },
    /// Obligations changed; execution is blocked until explicit owner readmission.
    OwnerReadmissionRequired {
        added_obligations: Vec<String>,
        removed_obligations: Vec<String>,
        modified_obligations: Vec<String>,
        diff_digest: String,
    },
}

impl WorkflowIntentCompareVerdict {
    /// Returns `true` iff explicit owner readmission is required before execution.
    #[must_use]
    pub const fn requires_owner_readmission(&self) -> bool {
        match self {
            Self::Unchanged { .. } => false,
            Self::OwnerReadmissionRequired { .. } => true,
        }
    }
}

/// Compares a baseline and proposed [`WorkflowIntent`] (compiled from Cairn
/// obligations) so any obligation diff triggers explicit owner readmission.
// r[impl derive.w4.self_deriving_dag]
#[must_use]
pub fn compare_workflow_intents(
    baseline: &WorkflowIntent,
    proposed: &WorkflowIntent,
) -> WorkflowIntentCompareVerdict {
    let base_map: BTreeMap<&str, &IntentObligation> = baseline
        .obligations
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();
    let prop_map: BTreeMap<&str, &IntentObligation> = proposed
        .obligations
        .iter()
        .map(|o| (o.id.as_str(), o))
        .collect();

    let mut added = Vec::new();
    let mut removed = Vec::new();
    let mut modified = Vec::new();

    for (id, prop_ob) in &prop_map {
        match base_map.get(id) {
            None => added.push((*id).to_owned()),
            Some(base_ob) if base_ob != prop_ob => modified.push((*id).to_owned()),
            Some(_) => {}
        }
    }
    for id in base_map.keys() {
        if !prop_map.contains_key(id) {
            removed.push((*id).to_owned());
        }
    }

    let cohort_changed = baseline.cohort != proposed.cohort
        || baseline.selected_alternative != proposed.selected_alternative;

    let mut hasher = blake3::Hasher::new();
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        WORKFLOW_INTENT_DIFF_DOMAIN.as_bytes(),
    );
    for id in &added {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, b"+");
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, id.as_bytes());
    }
    for id in &removed {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, b"-");
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, id.as_bytes());
    }
    for id in &modified {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, b"~");
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, id.as_bytes());
    }
    for ob in &proposed.obligations {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, ob.id.as_bytes());
        kiln_ci_core::preview::update_len_prefixed_le(
            &mut hasher,
            ob.obligation_identity.as_bytes(),
        );
    }
    let digest = hasher.finalize().to_hex().to_string();

    if added.is_empty() && removed.is_empty() && modified.is_empty() && !cohort_changed {
        WorkflowIntentCompareVerdict::Unchanged {
            intent_digest: digest,
        }
    } else {
        WorkflowIntentCompareVerdict::OwnerReadmissionRequired {
            added_obligations: added,
            removed_obligations: removed,
            modified_obligations: modified,
            diff_digest: digest,
        }
    }
}

/// Self-derived canonical Lattice execution DAG plan compiled directly from a
/// pinned WASM Cairn obligation export (`lattice.workflow-intent-plan.v1`).
// r[impl derive.w4.self_deriving_dag]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DerivedWorkflowIntentPlan {
    pub plan_id: String,
    pub wasm_cairn_pack_ref: String,
    pub intent: WorkflowIntent,
    /// Deterministic Kahn topological execution waves over obligation IDs.
    pub topological_waves: Vec<Vec<String>>,
}

/// Compile a validated [`CairnObligationExport`] into a deterministic,
/// permutation-invariant [`DerivedWorkflowIntentPlan`] with canonical
/// topological execution waves and a BLAKE3 `plan_id`.
// r[impl derive.w4.self_deriving_dag]
pub fn derive_workflow_intent_dag_plan(
    export: &CairnObligationExport,
) -> Result<DerivedWorkflowIntentPlan, Wave4FabricError> {
    let intent = compile_cairn_obligations_to_workflow_intent(export)?;
    let adj: BTreeMap<&str, Vec<&str>> = intent
        .obligations
        .iter()
        .map(|ob| {
            (
                ob.id.as_str(),
                ob.prerequisites.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    let topological_waves = compute_topological_waves(&adj)?;

    let mut hasher = blake3::Hasher::new();
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        WORKFLOW_INTENT_PLAN_DOMAIN.as_bytes(),
    );
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        export.wasm_cairn.pack_ref.as_bytes(),
    );
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        export.wasm_cairn.repo_root_tree_id.as_bytes(),
    );
    for wave in &topological_waves {
        let wave_len = u64::try_from(wave.len()).unwrap_or(u64::MAX);
        hasher.update(&wave_len.to_le_bytes());
        for id in wave {
            kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, id.as_bytes());
        }
    }
    for ob in &intent.obligations {
        for field in [
            ob.id.as_str(),
            ob.obligation_identity.as_str(),
            ob.operation_class.as_str(),
            ob.action_identity.as_str(),
            ob.precondition_identity.as_str(),
        ] {
            kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
        }
        for prereq in &ob.prerequisites {
            kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, prereq.as_bytes());
        }
        for cap in &ob.required_capabilities {
            kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, cap.as_bytes());
        }
    }
    let plan_id = format!("{LOCKED_B3_PREFIX}{}", hasher.finalize().to_hex());

    Ok(DerivedWorkflowIntentPlan {
        plan_id,
        wasm_cairn_pack_ref: export.wasm_cairn.pack_ref.clone(),
        intent,
        topological_waves,
    })
}

/// Compare two [`DerivedWorkflowIntentPlan`]s so any obligation, edge, cohort,
/// or pinned WASM Cairn pack change flags drift and blocks dispatch until owner
/// readmission (`lattice workflow-intent compare`).
// r[impl derive.w4.self_deriving_dag]
#[must_use]
pub fn compare_derived_workflow_plans(
    baseline: &DerivedWorkflowIntentPlan,
    proposed: &DerivedWorkflowIntentPlan,
) -> WorkflowIntentCompareVerdict {
    let base_verdict = compare_workflow_intents(&baseline.intent, &proposed.intent);
    if base_verdict.requires_owner_readmission() {
        return base_verdict;
    }
    if baseline.wasm_cairn_pack_ref != proposed.wasm_cairn_pack_ref
        || baseline.plan_id != proposed.plan_id
    {
        return WorkflowIntentCompareVerdict::OwnerReadmissionRequired {
            added_obligations: Vec::new(),
            removed_obligations: Vec::new(),
            modified_obligations: vec!["cairn.pack_or_plan_identity".to_owned()],
            diff_digest: blake3::hash(
                format!("{}:{}", baseline.plan_id, proposed.plan_id).as_bytes(),
            )
            .to_hex()
            .to_string(),
        };
    }
    base_verdict
}

fn compute_topological_waves(
    parents_by_node: &BTreeMap<&str, Vec<&str>>,
) -> Result<Vec<Vec<String>>, Wave4FabricError> {
    let mut in_degree: BTreeMap<&str, usize> = BTreeMap::new();
    let mut children: BTreeMap<&str, Vec<&str>> = BTreeMap::new();

    for (&node, parents) in parents_by_node {
        let mut unique_parents = BTreeSet::new();
        for &parent in parents {
            if unique_parents.insert(parent) {
                children.entry(parent).or_default().push(node);
            }
        }
        in_degree.insert(node, unique_parents.len());
    }

    let mut waves = Vec::new();
    let mut visited: usize = 0;

    loop {
        let ready: Vec<&str> = in_degree
            .iter()
            .filter_map(|(&node, &deg)| (deg == 0).then_some(node))
            .collect();
        if ready.is_empty() {
            break;
        }
        let mut wave = Vec::with_capacity(ready.len());
        for node in &ready {
            in_degree.remove(node);
            visited = visited.saturating_add(1);
            wave.push((*node).to_owned());
        }
        for node in &ready {
            if let Some(node_children) = children.get(node) {
                for child in node_children {
                    if let Some(deg) = in_degree.get_mut(child) {
                        *deg = deg.saturating_sub(1);
                    }
                }
            }
        }
        waves.push(wave);
    }

    if visited != parents_by_node.len() {
        return Err(Wave4FabricError::CyclicDag {
            remaining_nodes: in_degree.keys().map(|node| (*node).to_owned()).collect(),
        });
    }

    Ok(waves)
}

fn validate_id(value: &str, field: &'static str) -> Result<(), Wave4FabricError> {
    if value.is_empty()
        || value.len() > MAX_FABRIC_ID_BYTES
        || value.trim() != value
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err(Wave4FabricError::InvalidIdentifier { field });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn b3_ref(ch: char) -> String {
        format!("{LOCKED_B3_PREFIX}{}", hex64(ch))
    }

    #[test]
    fn barrier_free_frontier_dispatches_shared_immutable_snapshot_without_waiting_on_other_arms() {
        let snap = match ImmutableTreeSnapshot::new(hex64('a')) {
            Ok(s) => s,
            Err(err) => {
                assert!(err.to_string().is_empty(), "snapshot err: {err}");
                return;
            }
        };

        let dispatcher = match ReadyFrontierDispatcher::new(vec![
            FrontierNodeSpec {
                node_id: "arm_a_build".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec![],
                kind: FrontierNodeKind::Mutate {
                    target_branch: "refs/heads/arm-a".to_owned(),
                },
            },
            FrontierNodeSpec {
                node_id: "arm_b_slow".to_owned(),
                wave_arm: "arm_b".to_owned(),
                parents: vec![],
                kind: FrontierNodeKind::Mutate {
                    target_branch: "refs/heads/arm-b".to_owned(),
                },
            },
            // Both read/verify children share the exact same ImmutableTreeSnapshot(tree_id)
            FrontierNodeSpec {
                node_id: "arm_a_verify_octet".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["arm_a_build".to_owned()],
                kind: FrontierNodeKind::ReadVerify {
                    snapshot: snap.clone(),
                },
            },
            FrontierNodeSpec {
                node_id: "arm_a_verify_noble".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["arm_a_build".to_owned()],
                kind: FrontierNodeKind::ReadVerify { snapshot: snap },
            },
        ]) {
            Ok(d) => d,
            Err(err) => {
                assert!(err.to_string().is_empty(), "dispatcher err: {err}");
                return;
            }
        };

        // arm_a_build finishes while arm_b_slow is still running -> BOTH read/verify
        // nodes dispatch immediately with zero conflict and no barrier wait on arm_b_slow!
        let completed = BTreeSet::from(["arm_a_build".to_owned()]);
        let in_flight = BTreeSet::from(["arm_b_slow".to_owned()]);
        let batch = dispatcher.next_ready_frontier(&completed, &in_flight);
        assert_eq!(
            batch.dispatchable_node_ids,
            vec![
                "arm_a_verify_noble".to_owned(),
                "arm_a_verify_octet".to_owned()
            ]
        );
        assert!(batch.deferred_mutable_conflicts.is_empty());
    }

    #[test]
    fn revocation_cascade_plans_drf_fair_re_infer_queue_across_repos() {
        let revoked = hex64('9');
        let healthy = hex64('1');
        let req = RevocationCascadeRequest {
            revoked_agent_revision_id: revoked.clone(),
            revocation_reason: "qualification_regressed".to_owned(),
            enrolled_fod_commits: vec![
                AgentRevisionFodBinding {
                    schema_version: AGENT_REVISION_LIFECYCLE_SCHEMA.to_owned(),
                    agent_revision_id: revoked.clone(),
                    qualification_ref: hex64('2'),
                    repo_id: "OnixResearch/kiln".to_owned(),
                    commit_drv_id: hex64('a'),
                    expected_tree_id: hex64('b'),
                    drf_tenant: "tenant-heavy".to_owned(),
                    drf_weight: 2,
                },
                AgentRevisionFodBinding {
                    schema_version: AGENT_REVISION_LIFECYCLE_SCHEMA.to_owned(),
                    agent_revision_id: revoked.clone(),
                    qualification_ref: hex64('2'),
                    repo_id: "OnixResearch/lattice".to_owned(),
                    commit_drv_id: hex64('c'),
                    expected_tree_id: hex64('d'),
                    drf_tenant: "tenant-heavy".to_owned(),
                    drf_weight: 2,
                },
                AgentRevisionFodBinding {
                    schema_version: AGENT_REVISION_LIFECYCLE_SCHEMA.to_owned(),
                    agent_revision_id: revoked.clone(),
                    qualification_ref: hex64('2'),
                    repo_id: "OnixResearch/cairn".to_owned(),
                    commit_drv_id: hex64('e'),
                    expected_tree_id: hex64('f'),
                    drf_tenant: "tenant-small".to_owned(),
                    drf_weight: 1,
                },
                // Healthy revision must be excluded
                AgentRevisionFodBinding {
                    schema_version: AGENT_REVISION_LIFECYCLE_SCHEMA.to_owned(),
                    agent_revision_id: healthy,
                    qualification_ref: hex64('3'),
                    repo_id: "OnixResearch/noble-lang".to_owned(),
                    commit_drv_id: hex64('4'),
                    expected_tree_id: hex64('5'),
                    drf_tenant: "tenant-small".to_owned(),
                    drf_weight: 1,
                },
            ],
            drf_tenant_quotas: BTreeMap::from([
                ("tenant-heavy".to_owned(), 2),
                ("tenant-small".to_owned(), 2),
            ]),
        };

        let plan = match plan_agent_revision_revocation_cascade(&req) {
            Ok(p) => p,
            Err(err) => {
                assert!(err.to_string().is_empty(), "cascade err: {err}");
                return;
            }
        };

        assert_eq!(plan.remediation_queue.len(), 3);
        assert_eq!(
            plan.affected_repos,
            vec![
                "OnixResearch/cairn".to_owned(),
                "OnixResearch/kiln".to_owned(),
                "OnixResearch/lattice".to_owned(),
            ]
        );
        // Under DRF fairness, tenant-heavy gets slot 0 (share 0->1.0), tenant-small gets
        // slot 1 (share 0->0.5), then tenant-heavy gets slot 2 — interleaving tenants!
        let tenants: Vec<&str> = plan
            .remediation_queue
            .iter()
            .map(|item| item.drf_tenant.as_str())
            .collect();
        assert_eq!(
            tenants,
            vec!["tenant-heavy", "tenant-small", "tenant-heavy"]
        );
        for item in &plan.remediation_queue {
            assert!(item.command_args.iter().any(|arg| arg == "--re-infer"));
        }
        assert!(kiln_types::is_hex64(&plan.plan_digest));
    }

    #[test]
    fn forbids_ambient_path_cairn_and_bridges_obligations_into_workflow_intent_compare() {
        let ambient = PinnedWasmCairnInvocation {
            pack_ref: "cairn".to_owned(),
            operation_interface: WASM_CAIRN_OPERATION_INTERFACE.to_owned(),
            repo_root_tree_id: hex64('a'),
            args: vec!["check".to_owned()],
            allow_ambient_path_fallback: false,
        };
        assert!(matches!(
            ambient.validate(),
            Err(Wave4FabricError::AmbientCairnBinaryForbidden { .. })
        ));

        let fallback_enabled = PinnedWasmCairnInvocation {
            pack_ref: b3_ref('1'),
            operation_interface: WASM_CAIRN_OPERATION_INTERFACE.to_owned(),
            repo_root_tree_id: hex64('a'),
            args: vec!["check".to_owned()],
            allow_ambient_path_fallback: true,
        };
        assert!(matches!(
            fallback_enabled.validate(),
            Err(Wave4FabricError::AmbientCairnBinaryForbidden { .. })
        ));

        let cohort = IntentCohort {
            producer_identity: hex64('1'),
            selection_identity: hex64('2'),
            obligations_identity: hex64('3'),
            profile_identity: hex64('4'),
            context_identity: hex64('5'),
            source_identity: hex64('6'),
            policy_identity: hex64('7'),
            dependency_identity: hex64('8'),
        };
        let export = CairnObligationExport {
            change_id: "derive-world-lattice-self-deriving".to_owned(),
            wasm_cairn: PinnedWasmCairnInvocation {
                pack_ref: b3_ref('c'),
                operation_interface: WASM_CAIRN_OPERATION_INTERFACE.to_owned(),
                repo_root_tree_id: hex64('a'),
                args: vec!["export-obligations".to_owned()],
                allow_ambient_path_fallback: false,
            },
            cohort,
            implementation_identity: hex64('d'),
            obligations: vec![CairnExportedObligation {
                id: "ob.verify_recipe".to_owned(),
                obligation_identity: hex64('e'),
                operation_class: "cairn.verify_recipe".to_owned(),
                action_identity: hex64('f'),
                prerequisites: vec![],
                required_capabilities: BTreeSet::from(["wasm-cairn".to_owned()]),
            }],
        };

        let baseline = match compile_cairn_obligations_to_workflow_intent(&export) {
            Ok(i) => i,
            Err(err) => {
                assert!(err.to_string().is_empty(), "compile err: {err}");
                return;
            }
        };
        assert!(!compare_workflow_intents(&baseline, &baseline).requires_owner_readmission());

        let mut modified_export = export;
        modified_export.obligations.push(CairnExportedObligation {
            id: "ob.noble_triple_kernel".to_owned(),
            obligation_identity: hex64('7'),
            operation_class: "noble.triple_kernel_check".to_owned(),
            action_identity: hex64('8'),
            prerequisites: vec!["ob.verify_recipe".to_owned()],
            required_capabilities: BTreeSet::from(["noble-kernel".to_owned()]),
        });
        let proposed = match compile_cairn_obligations_to_workflow_intent(&modified_export) {
            Ok(i) => i,
            Err(err) => {
                assert!(err.to_string().is_empty(), "compile proposed err: {err}");
                return;
            }
        };
        let diff = compare_workflow_intents(&baseline, &proposed);
        assert!(diff.requires_owner_readmission());
        assert!(matches!(
            diff,
            WorkflowIntentCompareVerdict::OwnerReadmissionRequired {
                added_obligations,
                ..
            } if added_obligations == vec!["ob.noble_triple_kernel".to_owned()]
        ));
    }

    // r[verify derive.w4.self_deriving_dag]
    // r[verify derive.w5.wasm_cairn_sync]
    #[test]
    fn self_deriving_dag_is_permutation_invariant_and_rejects_cycles_and_tampered_wasm_pack() {
        let wasm_bytes = b"\0asm\x01\x00\x00\x00cairn-pack-v1";
        let pinned_ref = format!("{LOCKED_B3_PREFIX}{}", blake3::hash(wasm_bytes).to_hex());
        let wasm_cairn = PinnedWasmCairnInvocation {
            pack_ref: pinned_ref.clone(),
            operation_interface: WASM_CAIRN_OPERATION_INTERFACE.to_owned(),
            repo_root_tree_id: hex64('a'),
            args: vec!["export-obligations".to_owned()],
            allow_ambient_path_fallback: false,
        };
        assert_eq!(
            wasm_cairn.verify_pinned_pack_bytes(wasm_bytes, &[]),
            Ok(pinned_ref)
        );
        // 1-byte tamper or ambient import fails closed.
        assert!(matches!(
            wasm_cairn.verify_pinned_pack_bytes(b"\0asm\x01\x00\x00\x00tampered", &[]),
            Err(Wave4FabricError::PackBytesDigestMismatch { .. })
        ));
        assert!(matches!(
            wasm_cairn.verify_pinned_pack_bytes(
                wasm_bytes,
                &["wasi:filesystem/preopens@0.2.0".to_owned()]
            ),
            Err(Wave4FabricError::AmbientHostImportForbidden { .. })
        ));

        let cohort = IntentCohort {
            producer_identity: hex64('1'),
            selection_identity: hex64('2'),
            obligations_identity: hex64('3'),
            profile_identity: hex64('4'),
            context_identity: hex64('5'),
            source_identity: hex64('6'),
            policy_identity: hex64('7'),
            dependency_identity: hex64('8'),
        };
        let ob_a = CairnExportedObligation {
            id: "ob.a_mantle_replay".to_owned(),
            obligation_identity: hex64('a'),
            operation_class: "mantle.vcs.replay".to_owned(),
            action_identity: hex64('1'),
            prerequisites: vec![],
            required_capabilities: BTreeSet::from(["mantle".to_owned()]),
        };
        let ob_b = CairnExportedObligation {
            id: "ob.b_egglog_sat".to_owned(),
            obligation_identity: hex64('b'),
            operation_class: "egglog.saturate".to_owned(),
            action_identity: hex64('2'),
            prerequisites: vec!["ob.a_mantle_replay".to_owned()],
            required_capabilities: BTreeSet::from(["wasm".to_owned()]),
        };
        let ob_c = CairnExportedObligation {
            id: "ob.c_noble_kernel".to_owned(),
            obligation_identity: hex64('c'),
            operation_class: "noble.triple_kernel_check".to_owned(),
            action_identity: hex64('3'),
            prerequisites: vec![
                "ob.b_egglog_sat".to_owned(),
                "ob.a_mantle_replay".to_owned(),
            ],
            required_capabilities: BTreeSet::from(["noble".to_owned()]),
        };

        let export_abc = CairnObligationExport {
            change_id: "derive-world-lattice-self-deriving".to_owned(),
            wasm_cairn: wasm_cairn.clone(),
            cohort: cohort.clone(),
            implementation_identity: hex64('d'),
            obligations: vec![ob_a.clone(), ob_b.clone(), ob_c.clone()],
        };
        let export_cba = CairnObligationExport {
            change_id: "derive-world-lattice-self-deriving".to_owned(),
            wasm_cairn: wasm_cairn.clone(),
            cohort: cohort.clone(),
            implementation_identity: hex64('d'),
            obligations: vec![ob_c, ob_a.clone(), ob_b.clone()],
        };

        let plan_abc =
            derive_workflow_intent_dag_plan(&export_abc).unwrap_or_else(|e| unreachable!("{e}"));
        let plan_cba =
            derive_workflow_intent_dag_plan(&export_cba).unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(plan_abc, plan_cba);
        assert_eq!(
            plan_abc.topological_waves,
            vec![
                vec!["ob.a_mantle_replay".to_owned()],
                vec!["ob.b_egglog_sat".to_owned()],
                vec!["ob.c_noble_kernel".to_owned()],
            ]
        );
        assert!(!compare_derived_workflow_plans(&plan_abc, &plan_cba).requires_owner_readmission());

        // Cyclic obligations fail closed.
        let mut cyc_a = ob_a.clone();
        cyc_a.prerequisites.push("ob.b_egglog_sat".to_owned());
        let cyclic_export = CairnObligationExport {
            change_id: "cyclic-change".to_owned(),
            wasm_cairn: wasm_cairn.clone(),
            cohort: cohort.clone(),
            implementation_identity: hex64('d'),
            obligations: vec![cyc_a, ob_b],
        };
        assert!(matches!(
            derive_workflow_intent_dag_plan(&cyclic_export),
            Err(Wave4FabricError::CyclicDag { .. })
        ));

        // Unknown prerequisite fails closed.
        let mut unknown_prereq = ob_a.clone();
        unknown_prereq
            .prerequisites
            .push("ob.nonexistent".to_owned());
        let bad_prereq_export = CairnObligationExport {
            change_id: "unknown-prereq".to_owned(),
            wasm_cairn: wasm_cairn.clone(),
            cohort: cohort.clone(),
            implementation_identity: hex64('d'),
            obligations: vec![unknown_prereq],
        };
        assert!(matches!(
            derive_workflow_intent_dag_plan(&bad_prereq_export),
            Err(Wave4FabricError::UnknownObligationPrerequisite { .. })
        ));

        // Duplicate obligation ID fails closed.
        let dup_export = CairnObligationExport {
            change_id: "dup-ob".to_owned(),
            wasm_cairn,
            cohort,
            implementation_identity: hex64('d'),
            obligations: vec![ob_a.clone(), ob_a],
        };
        assert!(matches!(
            derive_workflow_intent_dag_plan(&dup_export),
            Err(Wave4FabricError::DuplicateObligationId { .. })
        ));
    }

    // r[verify derive.w4.barrier_free_frontier]
    // r[verify derive.w4.iroh_memo_cutoff]
    #[test]
    fn frontier_dispatcher_rejects_cycles_serializes_same_branch_mutators_and_memo_short_circuits()
    {
        // 1. Cycle in frontier DAG fails closed.
        let snap = ImmutableTreeSnapshot::new(hex64('a')).unwrap_or_else(|e| unreachable!("{e}"));
        let cyclic = ReadyFrontierDispatcher::new(vec![
            FrontierNodeSpec {
                node_id: "n1".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["n2".to_owned()],
                kind: FrontierNodeKind::ReadVerify {
                    snapshot: snap.clone(),
                },
            },
            FrontierNodeSpec {
                node_id: "n2".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["n1".to_owned()],
                kind: FrontierNodeKind::ReadVerify {
                    snapshot: snap.clone(),
                },
            },
        ]);
        assert!(matches!(cyclic, Err(Wave4FabricError::CyclicDag { .. })));

        // 2. Invalid ImmutableTreeSnapshot fails closed.
        assert!(matches!(
            ImmutableTreeSnapshot::new("UPPERCASE_INVALID".to_owned()),
            Err(Wave4FabricError::InvalidDigest { .. })
        ));

        // 3. Memoized upstream node skips directly to ImmutableTreeSnapshot children,
        //    while two mutators on the same branch serialize cleanly.
        let dispatcher = ReadyFrontierDispatcher::new(vec![
            FrontierNodeSpec {
                node_id: "upstream_memo_hit".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec![],
                kind: FrontierNodeKind::ReadVerify {
                    snapshot: snap.clone(),
                },
            },
            FrontierNodeSpec {
                node_id: "child_verify_1".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["upstream_memo_hit".to_owned()],
                kind: FrontierNodeKind::ReadVerify {
                    snapshot: snap.clone(),
                },
            },
            FrontierNodeSpec {
                node_id: "child_verify_2".to_owned(),
                wave_arm: "arm_a".to_owned(),
                parents: vec!["upstream_memo_hit".to_owned()],
                kind: FrontierNodeKind::ReadVerify { snapshot: snap },
            },
            FrontierNodeSpec {
                node_id: "mut_main_1".to_owned(),
                wave_arm: "arm_b".to_owned(),
                parents: vec![],
                kind: FrontierNodeKind::Mutate {
                    target_branch: "refs/heads/main".to_owned(),
                },
            },
            FrontierNodeSpec {
                node_id: "mut_main_2".to_owned(),
                wave_arm: "arm_c".to_owned(),
                parents: vec![],
                kind: FrontierNodeKind::Mutate {
                    target_branch: "refs/heads/main".to_owned(),
                },
            },
        ])
        .unwrap_or_else(|e| unreachable!("{e}"));

        let memo = BTreeMap::from([("upstream_memo_hit".to_owned(), hex64('b'))]);
        let batch =
            dispatcher.next_ready_frontier_with_memo(&BTreeSet::new(), &BTreeSet::new(), &memo);
        assert_eq!(
            batch.memo_skipped_node_ids,
            vec!["upstream_memo_hit".to_owned()]
        );
        assert_eq!(
            batch.dispatchable_node_ids,
            vec![
                "child_verify_1".to_owned(),
                "child_verify_2".to_owned(),
                "mut_main_1".to_owned(),
            ]
        );
        assert_eq!(
            batch.deferred_mutable_conflicts,
            vec!["mut_main_2".to_owned()]
        );
    }
}
