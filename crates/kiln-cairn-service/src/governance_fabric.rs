//! Wave 5 Cairn Governance Fabric service orchestration:
//!
//! 1. Pre-dispatch `concurrent-change-footprints` non-interference analysis
//!    ([`check_pre_dispatch_non_interference`]): detects interface invalidations
//!    and overlapping mutations before parallel authors fire and emits
//!    deterministic Replay-Train ordering edges ([`ReplayTrainOrderingEdge`]).
//! 2. Floating consistency-analysis, typed refinement (`verified_candidate` +
//!    Lean 4 / Egglog / Noble proof checkers), and zero-bloat Iroh-CAS
//!    `scoped-claim` archive gate orchestration
//!    ([`evaluate_wave5_governance_gate`]).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

pub use cairn_gate_contract::governance_fabric::{
    ConcurrentFootprintVerdictV1, ConsistencyRefinementVerdictV1, FloatingCairnSyncTipV1,
    PinnedWasmCairnPackV1, ProofCheckerKindV1, RefinementProofBindingV1, ReplayTrainOrderingEdgeV1,
    ScopedClaimArchivePackV1,
};
use kiln_adapter_cairn::governance_fabric::{
    CommutativeSyncVerdict, PinnedWasmCairnPackSpec, is_locked_b3_cairn_pack,
};
use serde::{Deserialize, Serialize};

/// Canonical schema version for Cairn concurrent-change-footprints reports.
pub const CONCURRENT_FOOTPRINTS_SCHEMA: &str = "cairn.concurrent-change-footprints-report.v1";
/// Canonical schema version for floating spec consistency-analysis reports.
pub const FLOATING_CONSISTENCY_SCHEMA: &str = "cairn.consistency-analysis.v1";
/// Canonical schema version for typed refinement proof bundles.
pub const REFINEMENT_TYPED_DEPS_SCHEMA: &str = "cairn.refinement-typed-dependencies.v1";
/// Domain tag separating Replay-Train ordering edge BLAKE3 digests.
pub const ORDERING_EDGE_DOMAIN: &str = "kiln.cairn.replay-train-ordering-edge.v1";
/// Domain tag separating pre-dispatch non-interference check digests.
pub const NON_INTERFERENCE_CHECK_DOMAIN: &str = "kiln.cairn.non-interference-check.v1";
/// Domain tag separating aggregate Wave 5 governance gate digests.
pub const WAVE5_GOVERNANCE_GATE_DOMAIN: &str = "kiln.cairn.wave5-governance-gate.v1";
/// Maximum concurrent change footprints checked in one pre-dispatch batch.
pub const MAX_CONCURRENT_FOOTPRINTS: usize = 128;
/// Maximum proof checker receipts bound to one refinement bundle.
pub const MAX_PROOF_CHECKERS: usize = 64;
/// Maximum UTF-8 byte length of service governance identifiers.
pub const MAX_SERVICE_ID_BYTES: usize = 256;

/// Fail-closed validation errors for Wave 5 Cairn service governance checks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GovernanceFabricError {
    InvalidSchema {
        expected: &'static str,
        actual: String,
    },
    InvalidIdentifier {
        field: &'static str,
    },
    InvalidDigest {
        field: &'static str,
    },
    DuplicateChangeId {
        change_id: String,
    },
    BoundExceeded {
        collection: &'static str,
        count: usize,
        max: usize,
    },
    EmptyFootprints,
}

impl fmt::Display for GovernanceFabricError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InvalidIdentifier { field } => {
                write!(f, "identifier '{field}' is empty, oversized, or invalid")
            }
            Self::InvalidDigest { field } => {
                write!(
                    f,
                    "field '{field}' must be a canonical lowercase 64-hex BLAKE3 digest"
                )
            }
            Self::DuplicateChangeId { change_id } => {
                write!(
                    f,
                    "duplicate change_id '{change_id}' in concurrent footprints batch"
                )
            }
            Self::BoundExceeded {
                collection,
                count,
                max,
            } => write!(f, "{collection} length {count} exceeds bound {max}"),
            Self::EmptyFootprints => {
                write!(
                    f,
                    "at least one change footprint is required for non-interference check"
                )
            }
        }
    }
}

impl std::error::Error for GovernanceFabricError {}

// ===========================================================================
// 1. Pre-Dispatch `concurrent-change-footprints` Non-Interference Check
// ===========================================================================

/// Semantic footprint declared for one candidate change prior to parallel swarm dispatch.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeFootprint {
    pub change_id: String,
    pub author_id: String,
    /// Public interfaces mutated or invalidated by this change.
    pub mutated_interfaces: BTreeSet<String>,
    /// Public interfaces read or depended upon by this change.
    pub consumed_interfaces: BTreeSet<String>,
    /// Repository-relative file paths modified by this change.
    pub touched_paths: BTreeSet<String>,
}

impl ChangeFootprint {
    fn validate(&self) -> Result<(), GovernanceFabricError> {
        validate_id(&self.change_id, "footprint.change_id")?;
        validate_id(&self.author_id, "footprint.author_id")?;
        for sym in &self.mutated_interfaces {
            validate_id(sym, "footprint.mutated_interfaces")?;
        }
        for sym in &self.consumed_interfaces {
            validate_id(sym, "footprint.consumed_interfaces")?;
        }
        for path in &self.touched_paths {
            validate_id(path, "footprint.touched_paths")?;
        }
        Ok(())
    }
}

/// Classification of semantic interference detected between two concurrent changes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterferenceKind {
    /// `before_change_id` mutates an interface consumed by `after_change_id`.
    InterfaceInvalidation,
    /// Both changes mutate the exact same public interface; serialize deterministically.
    ConcurrentInterfaceMutation,
    /// Both changes modify the same file path; serialize deterministically.
    OverlappingTouchedPath,
}

impl InterferenceKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InterfaceInvalidation => "interface_invalidation",
            Self::ConcurrentInterfaceMutation => "concurrent_interface_mutation",
            Self::OverlappingTouchedPath => "overlapping_touched_path",
        }
    }
}

/// Deterministic ordering dependency injected into the Replay Train when
/// pre-dispatch non-interference analysis detects semantic interference.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayTrainOrderingEdge {
    pub before_change_id: String,
    pub after_change_id: String,
    pub reason: InterferenceKind,
    pub conflicting_items: Vec<String>,
    pub edge_digest: String,
}

/// Result of [`check_pre_dispatch_non_interference`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NonInterferenceVerdict {
    /// All footprints are semantically disjoint; parallel authors may fire immediately.
    DisjointParallelSafe {
        change_ids: Vec<String>,
        check_digest: String,
    },
    /// Non-cyclic semantic interference detected; emit deterministic Replay-Train
    /// ordering edges before allowing admission/landing.
    OrderedSerializationRequired {
        ordering_edges: Vec<ReplayTrainOrderingEdge>,
        topological_order: Vec<String>,
        check_digest: String,
    },
    /// Mutual/cyclic interface invalidation detected; fail closed and block dispatch!
    CyclicInterferenceBlocked {
        cycle_changes: Vec<String>,
        ordering_edges: Vec<ReplayTrainOrderingEdge>,
        check_digest: String,
    },
}

impl NonInterferenceVerdict {
    /// Returns `true` iff parallel dispatch is safe without blocking on a cycle.
    #[must_use]
    pub const fn is_dispatchable(&self) -> bool {
        match self {
            Self::DisjointParallelSafe { .. } | Self::OrderedSerializationRequired { .. } => true,
            Self::CyclicInterferenceBlocked { .. } => false,
        }
    }
}

/// Inspects candidate footprints before parallel swarm/Slurm dispatch fires,
/// detecting interface invalidations and overlapping mutations and emitting
/// deterministic [`ReplayTrainOrderingEdge`] dependencies (or failing closed
/// on mutual cyclic interface invalidation).
// r[impl derive.w5.non_interference]
pub fn check_pre_dispatch_non_interference(
    footprints: &[ChangeFootprint],
) -> Result<NonInterferenceVerdict, GovernanceFabricError> {
    if footprints.is_empty() {
        return Err(GovernanceFabricError::EmptyFootprints);
    }
    if footprints.len() > MAX_CONCURRENT_FOOTPRINTS {
        return Err(GovernanceFabricError::BoundExceeded {
            collection: "footprints",
            count: footprints.len(),
            max: MAX_CONCURRENT_FOOTPRINTS,
        });
    }

    let mut by_id: BTreeMap<String, &ChangeFootprint> = BTreeMap::new();
    for fp in footprints {
        fp.validate()?;
        if by_id.contains_key(&fp.change_id) {
            return Err(GovernanceFabricError::DuplicateChangeId {
                change_id: fp.change_id.clone(),
            });
        }
        by_id.insert(fp.change_id.clone(), fp);
    }

    let ordered: Vec<&ChangeFootprint> = by_id.values().copied().collect();
    let mut edges: Vec<ReplayTrainOrderingEdge> = Vec::new();

    for (idx_a, fp_a) in ordered.iter().enumerate() {
        for fp_b in ordered.iter().skip(idx_a.saturating_add(1)) {
            let a_invalidates_b: Vec<String> = fp_a
                .mutated_interfaces
                .intersection(&fp_b.consumed_interfaces)
                .cloned()
                .collect();
            let b_invalidates_a: Vec<String> = fp_b
                .mutated_interfaces
                .intersection(&fp_a.consumed_interfaces)
                .cloned()
                .collect();

            if !a_invalidates_b.is_empty() {
                edges.push(build_ordering_edge(
                    &fp_a.change_id,
                    &fp_b.change_id,
                    InterferenceKind::InterfaceInvalidation,
                    a_invalidates_b,
                ));
            }
            if !b_invalidates_a.is_empty() {
                edges.push(build_ordering_edge(
                    &fp_b.change_id,
                    &fp_a.change_id,
                    InterferenceKind::InterfaceInvalidation,
                    b_invalidates_a,
                ));
            }

            // Symmetric write-write interference only emits a canonical lexicographic
            // edge (`fp_a` -> `fp_b`, since `ordered` is sorted by `change_id`) when
            // no directional interface invalidation already ordered them.
            if fp_a
                .mutated_interfaces
                .intersection(&fp_b.mutated_interfaces)
                .next()
                .is_some()
            {
                let shared: Vec<String> = fp_a
                    .mutated_interfaces
                    .intersection(&fp_b.mutated_interfaces)
                    .cloned()
                    .collect();
                edges.push(build_ordering_edge(
                    &fp_a.change_id,
                    &fp_b.change_id,
                    InterferenceKind::ConcurrentInterfaceMutation,
                    shared,
                ));
            } else if fp_a
                .touched_paths
                .intersection(&fp_b.touched_paths)
                .next()
                .is_some()
            {
                let shared_paths: Vec<String> = fp_a
                    .touched_paths
                    .intersection(&fp_b.touched_paths)
                    .cloned()
                    .collect();
                edges.push(build_ordering_edge(
                    &fp_a.change_id,
                    &fp_b.change_id,
                    InterferenceKind::OverlappingTouchedPath,
                    shared_paths,
                ));
            }
        }
    }

    edges.sort_by(|left, right| {
        left.before_change_id
            .cmp(&right.before_change_id)
            .then_with(|| left.after_change_id.cmp(&right.after_change_id))
            .then_with(|| left.reason.cmp(&right.reason))
    });

    let change_ids: Vec<String> = by_id.keys().cloned().collect();
    let check_digest = compute_non_interference_digest(&change_ids, &edges);

    if edges.is_empty() {
        return Ok(NonInterferenceVerdict::DisjointParallelSafe {
            change_ids,
            check_digest,
        });
    }

    // Kahn's topological sort to verify acyclicity and produce deterministic train order.
    let mut in_degree: BTreeMap<String, usize> =
        change_ids.iter().map(|id| (id.clone(), 0)).collect();
    let mut adjacency: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for edge in &edges {
        let inserted = adjacency
            .entry(edge.before_change_id.clone())
            .or_default()
            .insert(edge.after_change_id.clone());
        if inserted && let Some(deg) = in_degree.get_mut(&edge.after_change_id) {
            *deg = deg.saturating_add(1);
        }
    }

    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    let mut topo_order = Vec::with_capacity(change_ids.len());

    while let Some(node) = ready.pop_first() {
        topo_order.push(node.clone());
        if let Some(neighbors) = adjacency.get(&node) {
            for next in neighbors {
                if let Some(deg) = in_degree.get_mut(next) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(next.clone());
                    }
                }
            }
        }
    }

    if topo_order.len() < change_ids.len() {
        let resolved: BTreeSet<&str> = topo_order.iter().map(String::as_str).collect();
        let cycle_changes: Vec<String> = change_ids
            .into_iter()
            .filter(|id| !resolved.contains(id.as_str()))
            .collect();
        return Ok(NonInterferenceVerdict::CyclicInterferenceBlocked {
            cycle_changes,
            ordering_edges: edges,
            check_digest,
        });
    }

    Ok(NonInterferenceVerdict::OrderedSerializationRequired {
        ordering_edges: edges,
        topological_order: topo_order,
        check_digest,
    })
}

fn build_ordering_edge(
    before_change_id: &str,
    after_change_id: &str,
    reason: InterferenceKind,
    mut conflicting_items: Vec<String>,
) -> ReplayTrainOrderingEdge {
    conflicting_items.sort();
    conflicting_items.dedup();
    let mut hasher = blake3::Hasher::new();
    for field in [
        ORDERING_EDGE_DOMAIN,
        before_change_id,
        after_change_id,
        reason.as_str(),
    ] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    for item in &conflicting_items {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, item.as_bytes());
    }
    ReplayTrainOrderingEdge {
        before_change_id: before_change_id.to_owned(),
        after_change_id: after_change_id.to_owned(),
        reason,
        conflicting_items,
        edge_digest: hasher.finalize().to_hex().to_string(),
    }
}

fn compute_non_interference_digest(
    change_ids: &[String],
    edges: &[ReplayTrainOrderingEdge],
) -> String {
    let mut hasher = blake3::Hasher::new();
    kiln_ci_core::preview::update_len_prefixed_le(
        &mut hasher,
        NON_INTERFERENCE_CHECK_DOMAIN.as_bytes(),
    );
    for id in change_ids {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, id.as_bytes());
    }
    for edge in edges {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, edge.edge_digest.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

// ===========================================================================
// 2. Floating Consistency, Typed Refinement & Iroh Scoped-Claim Archive Gate
// ===========================================================================

/// Floating spec consistency-analysis report (`consistency-analysis.ncl`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingConsistencyReport {
    pub schema_version: String,
    pub floating_specs_digest: String,
    pub contradiction_count: usize,
    pub unresolved_conflicts: Vec<String>,
}

/// Formal proof checker family backing `refinement-typed-dependencies.ncl`.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProofCheckerKind {
    Lean4,
    Egglog,
    NobleKernel,
}

impl ProofCheckerKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lean4 => "lean4",
            Self::Egglog => "egglog",
            Self::NobleKernel => "noble_kernel",
        }
    }
}

/// Individual proof-checker verification receipt inside a typed refinement bundle.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProofCheckerReceipt {
    pub checker: ProofCheckerKind,
    pub checker_pack_ref: String,
    pub proof_digest: String,
    pub verified: bool,
}

/// Typed refinement verification bundle (`refinement-typed-dependencies.ncl`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedRefinementProofBundle {
    pub schema_version: String,
    pub change_id: String,
    pub verified_candidate: bool,
    pub proof_checkers: Vec<ProofCheckerReceipt>,
}

/// Reference to a tamper-verified zero-bloat Iroh-CAS `scoped-claim` archive pack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IrohScopedClaimArchiveRef {
    pub archive_id: String,
    pub repo_id: String,
    /// Locked `b3:<64 hex>` content ref emitted by `kiln-adapter-iroh::memo_archive`.
    pub pack_content_ref: String,
    pub claim_count: usize,
    pub unique_blob_count: usize,
    pub replicated_peer_hosts: Vec<String>,
    pub tamper_verified: bool,
}

/// Combined input for the Wave 5 Cairn Governance Fabric service gate.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Wave5GovernanceGateInput {
    pub wasm_cairn_pack: PinnedWasmCairnPackSpec,
    pub footprints: Vec<ChangeFootprint>,
    pub consistency: FloatingConsistencyReport,
    pub refinement: TypedRefinementProofBundle,
    pub archive: IrohScopedClaimArchiveRef,
    pub sync_verdict: CommutativeSyncVerdict,
}

/// Reason why the Wave 5 Cairn Governance Fabric gate blocked admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Wave5GateBlockReason {
    InvalidWasmCairnPack { detail: String },
    InvalidFootprints { detail: String },
    CyclicInterference { cycle_changes: Vec<String> },
    SpecContradictionsDetected { contradiction_count: usize },
    InvalidConsistencyReport { detail: String },
    RefinementNotVerified { detail: String },
    ArchiveNotVerified { detail: String },
    NonCommutativeFloatingSync,
}

/// Final orchestrated Wave 5 Cairn Governance gate report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wave5GovernanceGateReport {
    pub admitted: bool,
    pub ordering_edges: Vec<ReplayTrainOrderingEdge>,
    pub block_reasons: Vec<Wave5GateBlockReason>,
    pub gate_digest: String,
}

/// Orchestrates all Wave 5 Cairn Governance gates in `kiln-cairn-service`:
/// pinned WASM Cairn pack, pre-dispatch non-interference, floating consistency,
/// typed refinement (`verified_candidate` + Lean 4 / Egglog proof checkers),
/// tamper-verified Iroh `scoped-claim` archive, and commutative floating `cairn sync`.
// r[impl derive.w5.non_interference]
// r[impl derive.w5.specs_refinement_archive]
// r[impl derive.w5.wasm_cairn_sync]
#[must_use]
pub fn evaluate_wave5_governance_gate(
    input: &Wave5GovernanceGateInput,
) -> Wave5GovernanceGateReport {
    let mut block_reasons = Vec::new();
    let mut ordering_edges = Vec::new();

    if let Err(err) = input.wasm_cairn_pack.validate() {
        block_reasons.push(Wave5GateBlockReason::InvalidWasmCairnPack {
            detail: err.to_string(),
        });
    }

    match check_pre_dispatch_non_interference(&input.footprints) {
        Ok(NonInterferenceVerdict::DisjointParallelSafe { .. }) => {}
        Ok(NonInterferenceVerdict::OrderedSerializationRequired {
            ordering_edges: edges,
            ..
        }) => {
            ordering_edges = edges;
        }
        Ok(NonInterferenceVerdict::CyclicInterferenceBlocked {
            cycle_changes,
            ordering_edges: edges,
            ..
        }) => {
            ordering_edges = edges;
            block_reasons.push(Wave5GateBlockReason::CyclicInterference { cycle_changes });
        }
        Err(err) => {
            block_reasons.push(Wave5GateBlockReason::InvalidFootprints {
                detail: err.to_string(),
            });
        }
    }

    if input.consistency.schema_version != FLOATING_CONSISTENCY_SCHEMA
        || !kiln_types::is_hex64(&input.consistency.floating_specs_digest)
    {
        block_reasons.push(Wave5GateBlockReason::InvalidConsistencyReport {
            detail: "consistency report schema or floating_specs_digest invalid".to_owned(),
        });
    } else if input.consistency.contradiction_count > 0
        || !input.consistency.unresolved_conflicts.is_empty()
    {
        block_reasons.push(Wave5GateBlockReason::SpecContradictionsDetected {
            contradiction_count: input
                .consistency
                .contradiction_count
                .max(input.consistency.unresolved_conflicts.len()),
        });
    }

    if input.refinement.schema_version != REFINEMENT_TYPED_DEPS_SCHEMA
        || !input.refinement.verified_candidate
        || input.refinement.proof_checkers.is_empty()
        || input.refinement.proof_checkers.len() > MAX_PROOF_CHECKERS
    {
        block_reasons.push(Wave5GateBlockReason::RefinementNotVerified {
            detail: "typed refinement must declare verified_candidate=true with >=1 proof checker"
                .to_owned(),
        });
    } else {
        for receipt in &input.refinement.proof_checkers {
            if !receipt.verified
                || !is_locked_b3_cairn_pack(&receipt.checker_pack_ref)
                || !kiln_types::is_hex64(&receipt.proof_digest)
            {
                block_reasons.push(Wave5GateBlockReason::RefinementNotVerified {
                    detail: format!(
                        "proof checker '{}' failed verification or carries unlocked/invalid digest",
                        receipt.checker.as_str()
                    ),
                });
            }
        }
    }

    if !input.archive.tamper_verified
        || !is_locked_b3_cairn_pack(&input.archive.pack_content_ref)
        || input.archive.claim_count == 0
        || input.archive.unique_blob_count == 0
        || input.archive.unique_blob_count > input.archive.claim_count
        || input.archive.replicated_peer_hosts.is_empty()
    {
        block_reasons.push(Wave5GateBlockReason::ArchiveNotVerified {
            detail: "iroh scoped-claim archive must be tamper-verified, locked b3:, non-empty, and replicated"
                .to_owned(),
        });
    }

    if !input.sync_verdict.is_commutative() {
        block_reasons.push(Wave5GateBlockReason::NonCommutativeFloatingSync);
    }

    let admitted = block_reasons.is_empty();
    let gate_digest = compute_gate_digest(
        admitted,
        &input.wasm_cairn_pack.pack_ref,
        &input.consistency.floating_specs_digest,
        &input.archive.pack_content_ref,
        &ordering_edges,
        block_reasons.len(),
    );

    Wave5GovernanceGateReport {
        admitted,
        ordering_edges,
        block_reasons,
        gate_digest,
    }
}

fn compute_gate_digest(
    admitted: bool,
    pack_ref: &str,
    specs_digest: &str,
    archive_ref: &str,
    edges: &[ReplayTrainOrderingEdge],
    block_count: usize,
) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        WAVE5_GOVERNANCE_GATE_DOMAIN,
        pack_ref,
        specs_digest,
        archive_ref,
    ] {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, field.as_bytes());
    }
    hasher.update(&[u8::from(admitted)]);
    let block_u64 = u64::try_from(block_count).unwrap_or(u64::MAX);
    hasher.update(&block_u64.to_le_bytes());
    for edge in edges {
        kiln_ci_core::preview::update_len_prefixed_le(&mut hasher, edge.edge_digest.as_bytes());
    }
    hasher.finalize().to_hex().to_string()
}

fn validate_id(value: &str, field: &'static str) -> Result<(), GovernanceFabricError> {
    if value.is_empty()
        || value.len() > MAX_SERVICE_ID_BYTES
        || value.trim() != value
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_graphic() || byte == b' ')
    {
        return Err(GovernanceFabricError::InvalidIdentifier { field });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use kiln_adapter_cairn::governance_fabric::{
        LOCKED_B3_PREFIX, WASM_CAIRN_INTERFACE, WASM_CAIRN_PACK_SCHEMA,
    };

    use super::*;

    fn hex64(ch: char) -> String {
        std::iter::repeat_n(ch, 64).collect()
    }

    fn b3_ref(ch: char) -> String {
        format!("{LOCKED_B3_PREFIX}{}", hex64(ch))
    }

    #[test]
    fn emits_deterministic_ordering_edge_on_interface_invalidation_and_blocks_cycles() {
        let change_provider = ChangeFootprint {
            change_id: "change-provider".to_owned(),
            author_id: "agent-a".to_owned(),
            mutated_interfaces: BTreeSet::from(["kiln::api::ReplayTrain::admit".to_owned()]),
            consumed_interfaces: BTreeSet::new(),
            touched_paths: BTreeSet::from(["crates/kiln-ci-core/src/replay_train.rs".to_owned()]),
        };
        let change_consumer = ChangeFootprint {
            change_id: "change-consumer".to_owned(),
            author_id: "agent-b".to_owned(),
            mutated_interfaces: BTreeSet::new(),
            consumed_interfaces: BTreeSet::from(["kiln::api::ReplayTrain::admit".to_owned()]),
            touched_paths: BTreeSet::from(["crates/kiln-cairn-service/src/work.rs".to_owned()]),
        };

        let verdict = match check_pre_dispatch_non_interference(&[
            change_consumer.clone(),
            change_provider.clone(),
        ]) {
            Ok(v) => v,
            Err(err) => {
                assert!(err.to_string().is_empty(), "non-interference err: {err}");
                return;
            }
        };
        assert!(verdict.is_dispatchable());
        match verdict {
            NonInterferenceVerdict::OrderedSerializationRequired {
                ordering_edges,
                topological_order,
                ..
            } => {
                assert_eq!(ordering_edges.len(), 1);
                if let Some(edge) = ordering_edges.first() {
                    assert_eq!(edge.before_change_id, "change-provider");
                    assert_eq!(edge.after_change_id, "change-consumer");
                    assert_eq!(edge.reason, InterferenceKind::InterfaceInvalidation);
                }
                assert_eq!(
                    topological_order,
                    vec!["change-provider".to_owned(), "change-consumer".to_owned()]
                );
            }
            other => assert!(
                matches!(
                    other,
                    NonInterferenceVerdict::OrderedSerializationRequired { .. }
                ),
                "unexpected verdict: {other:?}"
            ),
        }

        // Mutual interface invalidation must fail closed as a blocked cycle!
        let mut mutual_a = change_provider;
        mutual_a
            .consumed_interfaces
            .insert("kiln::service::WorkQueue::enqueue".to_owned());
        let mut mutual_b = change_consumer;
        mutual_b
            .mutated_interfaces
            .insert("kiln::service::WorkQueue::enqueue".to_owned());
        let cyclic = match check_pre_dispatch_non_interference(&[mutual_a, mutual_b]) {
            Ok(v) => v,
            Err(err) => {
                assert!(err.to_string().is_empty(), "cycle check err: {err}");
                return;
            }
        };
        assert!(!cyclic.is_dispatchable());
        assert!(matches!(
            cyclic,
            NonInterferenceVerdict::CyclicInterferenceBlocked { .. }
        ));
    }

    #[test]
    fn wave5_governance_gate_orchestrates_consistency_refinement_archive_and_sync() {
        let base_input = Wave5GovernanceGateInput {
            wasm_cairn_pack: PinnedWasmCairnPackSpec {
                schema_version: WASM_CAIRN_PACK_SCHEMA.to_owned(),
                repo_id: "OnixResearch/kiln".to_owned(),
                pack_ref: b3_ref('c'),
                operation_interface: WASM_CAIRN_INTERFACE.to_owned(),
                entrypoint: "cairn_check".to_owned(),
                declared_imports: Vec::new(),
                fallback_ambient_path_allowed: false,
            },
            footprints: vec![
                ChangeFootprint {
                    change_id: "change-1".to_owned(),
                    author_id: "author-1".to_owned(),
                    mutated_interfaces: BTreeSet::from(["iface::A".to_owned()]),
                    consumed_interfaces: BTreeSet::new(),
                    touched_paths: BTreeSet::from(["crates/a/src/lib.rs".to_owned()]),
                },
                ChangeFootprint {
                    change_id: "change-2".to_owned(),
                    author_id: "author-2".to_owned(),
                    mutated_interfaces: BTreeSet::from(["iface::B".to_owned()]),
                    consumed_interfaces: BTreeSet::new(),
                    touched_paths: BTreeSet::from(["crates/b/src/lib.rs".to_owned()]),
                },
            ],
            consistency: FloatingConsistencyReport {
                schema_version: FLOATING_CONSISTENCY_SCHEMA.to_owned(),
                floating_specs_digest: hex64('4'),
                contradiction_count: 0,
                unresolved_conflicts: Vec::new(),
            },
            refinement: TypedRefinementProofBundle {
                schema_version: REFINEMENT_TYPED_DEPS_SCHEMA.to_owned(),
                change_id: "derive-world-cairn-governance".to_owned(),
                verified_candidate: true,
                proof_checkers: vec![
                    ProofCheckerReceipt {
                        checker: ProofCheckerKind::Lean4,
                        checker_pack_ref: b3_ref('1'),
                        proof_digest: hex64('5'),
                        verified: true,
                    },
                    ProofCheckerReceipt {
                        checker: ProofCheckerKind::Egglog,
                        checker_pack_ref: b3_ref('2'),
                        proof_digest: hex64('6'),
                        verified: true,
                    },
                ],
            },
            archive: IrohScopedClaimArchiveRef {
                archive_id: "archive-w5-01".to_owned(),
                repo_id: "OnixResearch/kiln".to_owned(),
                pack_content_ref: b3_ref('7'),
                claim_count: 5,
                unique_blob_count: 3,
                replicated_peer_hosts: vec!["aspen3".to_owned(), "britton-mac-pro".to_owned()],
                tamper_verified: true,
            },
            sync_verdict: CommutativeSyncVerdict::CommutativeVerified {
                base_tree_id: hex64('a'),
                wasm_cairn_pack_ref: b3_ref('c'),
                derived_specs_digest: hex64('4'),
                commutativity_proof_digest: hex64('8'),
            },
        };

        let passed = evaluate_wave5_governance_gate(&base_input);
        assert!(passed.admitted);
        assert!(passed.block_reasons.is_empty());
        assert!(kiln_types::is_hex64(&passed.gate_digest));

        // Unverified archive tamper blocks admission fail-closed.
        let mut tampered_archive = base_input;
        tampered_archive.archive.tamper_verified = false;
        let blocked = evaluate_wave5_governance_gate(&tampered_archive);
        assert!(!blocked.admitted);
        assert!(matches!(
            blocked.block_reasons.first(),
            Some(Wave5GateBlockReason::ArchiveNotVerified { .. })
        ));
    }
}
