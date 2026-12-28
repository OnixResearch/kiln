//! Wave 9 whole-cluster `molten-world-replay` pre-canary gate contract
//! (`kiln.aspen.molten-world-replay-canary-gate.v1`).
//!
//! Models and verifies deterministic whole-cluster recorded-trace replay over
//! `molten-fabric-time` and `molten-distributed-multinode-core` before
//! admitting Wave 0 canary (`aspen2`), bridging directly into
//! [`crate::silicon_to_world::ClusterPreCanaryReplayEvidence`].

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::silicon_to_world::{
    ClusterPreCanaryReplayEvidence, MIN_PRE_CANARY_CLUSTER_NODES,
    UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED,
};

/// Canonical schema version for sealed `molten-world-replay` canary verdicts.
pub const MOLTEN_WORLD_REPLAY_GATE_SCHEMA_V1: &str =
    "kiln.aspen.molten-world-replay-canary-gate.v1";

/// Domain separator for deterministic `molten-world-replay` report digests.
const MOLTEN_WORLD_REPLAY_REPORT_DOMAIN_V1: &str = "kiln.aspen.molten-world-replay-report.v1";

/// Domain separator for sealed canary gate verdict digests.
const MOLTEN_WORLD_REPLAY_VERDICT_DOMAIN_V1: &str = "kiln.aspen.molten-world-replay-verdict.v1";

/// Maximum bounded number of cluster nodes accepted in one replay trace.
pub const MAX_REPLAY_CLUSTER_NODES: usize = 64;

const MAX_REPLAY_ID_BYTES: usize = 128;

/// Deterministic `molten-fabric-time` virtual-clock window for cluster replay.
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FabricTimeWindow {
    pub epoch: u64,
    pub start_tick: u64,
    pub end_tick: u64,
    pub monotonic_clock_verified: bool,
}

/// Per-node `molten-distributed-multinode-core` recorded-trace replay result.
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultinodeReplayNodeTrace {
    pub node_id: String,
    pub events_replayed: u64,
    pub expected_world_root_blake3: String,
    pub observed_world_root_blake3: String,
    pub p99_latency_us: u64,
    pub error_rate_ppm: u64,
    pub availability_ppm: u64,
    pub injected_faults_survived: u64,
    pub unrecovered_faults: u64,
}

/// SLO thresholds enforced by `molten-reliability-model-core` during replay.
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterReplaySloPolicy {
    pub max_p99_latency_us: u64,
    pub max_error_rate_ppm: u64,
    pub min_required_availability_ppm: u64,
}

/// Whole-cluster `molten-world-replay` pre-canary admission request.
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoltenWorldReplayCanaryRequest {
    pub target_canary_host: String,
    pub canary_wave: u8,
    pub candidate_generation: u64,
    pub trace_corpus_digest_blake3: String,
    pub fabric_time: FabricTimeWindow,
    pub node_traces: Vec<MultinodeReplayNodeTrace>,
    pub linearizability_violations: u64,
    pub slo_policy: ClusterReplaySloPolicy,
    pub uki_threshold_status_line: String,
}

/// Fail-closed refusal reasons emitted by the `molten-world-replay` canary gate.
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MoltenWorldReplayGateError {
    UnattestedUkiStatus {
        status_line: String,
    },
    InvalidFabricTimeWindow {
        reason: String,
    },
    InsufficientClusterNodes {
        observed: usize,
        required: usize,
    },
    TooManyReplayNodes {
        observed: usize,
        max: usize,
    },
    DuplicateReplayNode {
        node_id: String,
    },
    ZeroEventsReplayed {
        node_id: String,
    },
    NodeWorldRootDiverged {
        node_id: String,
        expected_root: String,
        observed_root: String,
    },
    UnrecoveredClusterFault {
        node_id: String,
        unrecovered_faults: u64,
    },
    LinearizabilityViolation {
        count: u64,
    },
    SloBudgetExceeded {
        node_id: String,
        detail: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidField {
        field: String,
        reason: String,
    },
    VerdictDigestMismatch,
}

impl fmt::Display for MoltenWorldReplayGateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnattestedUkiStatus { status_line } => {
                write!(
                    f,
                    "UKI threshold status '{status_line}' is not UNSEALED_ATTESTED"
                )
            }
            Self::InvalidFabricTimeWindow { reason } => {
                write!(f, "invalid molten-fabric-time window: {reason}")
            }
            Self::InsufficientClusterNodes { observed, required } => write!(
                f,
                "whole-cluster replay requires >= {required} distinct nodes, observed {observed}"
            ),
            Self::TooManyReplayNodes { observed, max } => {
                write!(
                    f,
                    "cluster replay node count {observed} exceeds bound {max}"
                )
            }
            Self::DuplicateReplayNode { node_id } => {
                write!(f, "duplicate cluster replay trace for node '{node_id}'")
            }
            Self::ZeroEventsReplayed { node_id } => {
                write!(f, "cluster replay node '{node_id}' replayed zero events")
            }
            Self::NodeWorldRootDiverged {
                node_id,
                expected_root,
                observed_root,
            } => write!(
                f,
                "cluster replay node '{node_id}' diverged: expected '{expected_root}', observed '{observed_root}'"
            ),
            Self::UnrecoveredClusterFault {
                node_id,
                unrecovered_faults,
            } => write!(
                f,
                "cluster replay node '{node_id}' suffered {unrecovered_faults} unrecovered fault(s)"
            ),
            Self::LinearizabilityViolation { count } => {
                write!(
                    f,
                    "whole-cluster replay detected {count} linearizability violation(s)"
                )
            }
            Self::SloBudgetExceeded { node_id, detail } => {
                write!(f, "cluster replay node '{node_id}' breached SLO: {detail}")
            }
            Self::InvalidDigest { field } => {
                write!(f, "invalid 64-char lowercase BLAKE3 digest for '{field}'")
            }
            Self::InvalidField { field, reason } => {
                write!(f, "invalid field '{field}': {reason}")
            }
            Self::VerdictDigestMismatch => {
                f.write_str("molten-world-replay canary verdict digest mismatch")
            }
        }
    }
}

impl std::error::Error for MoltenWorldReplayGateError {}

/// Sealed whole-cluster `molten-world-replay` canary gate verdict authorizing
/// Wave 0 canary admission (`aspen2`).
// r[impl derive.w9.cluster_replay_gate]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MoltenWorldReplayCanaryVerdict {
    pub schema_version: String,
    pub target_canary_host: String,
    pub canary_wave: u8,
    pub candidate_generation: u64,
    pub fabric_time_epoch: u64,
    pub fabric_time_ticks_elapsed: u64,
    pub cluster_nodes_replayed: usize,
    pub total_events_replayed: u64,
    pub total_injected_faults_survived: u64,
    pub worst_p99_latency_us: u64,
    pub max_p99_latency_us: u64,
    pub worst_error_rate_ppm: u64,
    pub max_error_rate_ppm: u64,
    pub min_observed_availability_ppm: u64,
    pub min_required_availability_ppm: u64,
    pub canary_admitted: bool,
    pub replay_report_digest: String,
    pub verdict_digest: String,
}

impl MoltenWorldReplayCanaryVerdict {
    /// Convert this verified whole-cluster replay verdict directly into
    /// [`ClusterPreCanaryReplayEvidence`] for [`crate::silicon_to_world::evaluate_silicon_to_world_promotion`].
    // r[impl derive.w9.cluster_replay_gate]
    #[must_use]
    pub fn to_cluster_pre_canary_replay_evidence(&self) -> ClusterPreCanaryReplayEvidence {
        ClusterPreCanaryReplayEvidence {
            cluster_nodes_replayed: self.cluster_nodes_replayed,
            total_events_replayed: self.total_events_replayed,
            worst_p99_latency_us: self.worst_p99_latency_us,
            max_p99_latency_us: self.max_p99_latency_us,
            worst_error_rate_ppm: self.worst_error_rate_ppm,
            max_error_rate_ppm: self.max_error_rate_ppm,
            min_observed_availability_ppm: self.min_observed_availability_ppm,
            min_required_availability_ppm: self.min_required_availability_ppm,
            linearizability_violations: 0,
            all_nodes_matched: self.canary_admitted,
            replay_report_digest: self.replay_report_digest.clone(),
        }
    }
}

/// Evaluate whole-cluster deterministic `molten-world-replay` over
/// `molten-fabric-time` and `molten-distributed-multinode-core` fail-closed
/// before admitting Wave 0 canary (`aspen2`).
// r[impl derive.w9.cluster_replay_gate]
pub fn evaluate_molten_world_replay_canary_gate(
    request: &MoltenWorldReplayCanaryRequest,
) -> Result<MoltenWorldReplayCanaryVerdict, MoltenWorldReplayGateError> {
    validate_id("target_canary_host", &request.target_canary_host)?;
    if request.candidate_generation == 0 {
        return Err(MoltenWorldReplayGateError::InvalidField {
            field: "candidate_generation".to_owned(),
            reason: "must be >= 1".to_owned(),
        });
    }
    if request.uki_threshold_status_line != UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED {
        return Err(MoltenWorldReplayGateError::UnattestedUkiStatus {
            status_line: request.uki_threshold_status_line.clone(),
        });
    }
    validate_hex64(
        "trace_corpus_digest_blake3",
        &request.trace_corpus_digest_blake3,
    )?;

    // 1. Deterministic molten-fabric-time bounds.
    if !request.fabric_time.monotonic_clock_verified {
        return Err(MoltenWorldReplayGateError::InvalidFabricTimeWindow {
            reason: "monotonic_clock_verified must be true".to_owned(),
        });
    }
    if request.fabric_time.end_tick <= request.fabric_time.start_tick {
        return Err(MoltenWorldReplayGateError::InvalidFabricTimeWindow {
            reason: "end_tick must be strictly greater than start_tick".to_owned(),
        });
    }

    // 2. Bounded cluster coverage (>= 5 distinct nodes).
    if request.node_traces.len() > MAX_REPLAY_CLUSTER_NODES {
        return Err(MoltenWorldReplayGateError::TooManyReplayNodes {
            observed: request.node_traces.len(),
            max: MAX_REPLAY_CLUSTER_NODES,
        });
    }
    if request.node_traces.len() < MIN_PRE_CANARY_CLUSTER_NODES {
        return Err(MoltenWorldReplayGateError::InsufficientClusterNodes {
            observed: request.node_traces.len(),
            required: MIN_PRE_CANARY_CLUSTER_NODES,
        });
    }
    if request.linearizability_violations > 0 {
        return Err(MoltenWorldReplayGateError::LinearizabilityViolation {
            count: request.linearizability_violations,
        });
    }

    // 3. Per-node state-root parity, fault recovery, and SLO checks in canonical node order.
    let mut seen_nodes = BTreeSet::new();
    let mut sorted_traces: BTreeMap<&str, &MultinodeReplayNodeTrace> = BTreeMap::new();
    let mut total_events_replayed: u64 = 0;
    let mut total_injected_faults_survived: u64 = 0;
    let mut worst_p99_latency_us: u64 = 0;
    let mut worst_error_rate_ppm: u64 = 0;
    let mut min_observed_availability_ppm: u64 = u64::MAX;

    for trace in &request.node_traces {
        validate_id("node_traces.node_id", &trace.node_id)?;
        if !seen_nodes.insert(trace.node_id.as_str()) {
            return Err(MoltenWorldReplayGateError::DuplicateReplayNode {
                node_id: trace.node_id.clone(),
            });
        }
        validate_hex64(
            "node_traces.expected_world_root_blake3",
            &trace.expected_world_root_blake3,
        )?;
        validate_hex64(
            "node_traces.observed_world_root_blake3",
            &trace.observed_world_root_blake3,
        )?;
        if trace.events_replayed == 0 {
            return Err(MoltenWorldReplayGateError::ZeroEventsReplayed {
                node_id: trace.node_id.clone(),
            });
        }
        if trace.unrecovered_faults > 0 {
            return Err(MoltenWorldReplayGateError::UnrecoveredClusterFault {
                node_id: trace.node_id.clone(),
                unrecovered_faults: trace.unrecovered_faults,
            });
        }
        if trace.observed_world_root_blake3 != trace.expected_world_root_blake3 {
            return Err(MoltenWorldReplayGateError::NodeWorldRootDiverged {
                node_id: trace.node_id.clone(),
                expected_root: trace.expected_world_root_blake3.clone(),
                observed_root: trace.observed_world_root_blake3.clone(),
            });
        }
        if trace.p99_latency_us > request.slo_policy.max_p99_latency_us {
            return Err(MoltenWorldReplayGateError::SloBudgetExceeded {
                node_id: trace.node_id.clone(),
                detail: format!(
                    "p99 latency {}us exceeds {}us",
                    trace.p99_latency_us, request.slo_policy.max_p99_latency_us
                ),
            });
        }
        if trace.error_rate_ppm > request.slo_policy.max_error_rate_ppm {
            return Err(MoltenWorldReplayGateError::SloBudgetExceeded {
                node_id: trace.node_id.clone(),
                detail: format!(
                    "error rate {}ppm exceeds {}ppm",
                    trace.error_rate_ppm, request.slo_policy.max_error_rate_ppm
                ),
            });
        }
        if trace.availability_ppm < request.slo_policy.min_required_availability_ppm {
            return Err(MoltenWorldReplayGateError::SloBudgetExceeded {
                node_id: trace.node_id.clone(),
                detail: format!(
                    "availability {}ppm below {}ppm",
                    trace.availability_ppm, request.slo_policy.min_required_availability_ppm
                ),
            });
        }

        total_events_replayed = total_events_replayed.saturating_add(trace.events_replayed);
        total_injected_faults_survived =
            total_injected_faults_survived.saturating_add(trace.injected_faults_survived);
        worst_p99_latency_us = worst_p99_latency_us.max(trace.p99_latency_us);
        worst_error_rate_ppm = worst_error_rate_ppm.max(trace.error_rate_ppm);
        min_observed_availability_ppm = min_observed_availability_ppm.min(trace.availability_ppm);
        sorted_traces.insert(trace.node_id.as_str(), trace);
    }

    let replay_report_digest = compute_replay_report_digest(request, &sorted_traces);
    let mut verdict = MoltenWorldReplayCanaryVerdict {
        schema_version: MOLTEN_WORLD_REPLAY_GATE_SCHEMA_V1.to_owned(),
        target_canary_host: request.target_canary_host.clone(),
        canary_wave: request.canary_wave,
        candidate_generation: request.candidate_generation,
        fabric_time_epoch: request.fabric_time.epoch,
        fabric_time_ticks_elapsed: request
            .fabric_time
            .end_tick
            .saturating_sub(request.fabric_time.start_tick),
        cluster_nodes_replayed: sorted_traces.len(),
        total_events_replayed,
        total_injected_faults_survived,
        worst_p99_latency_us,
        max_p99_latency_us: request.slo_policy.max_p99_latency_us,
        worst_error_rate_ppm,
        max_error_rate_ppm: request.slo_policy.max_error_rate_ppm,
        min_observed_availability_ppm,
        min_required_availability_ppm: request.slo_policy.min_required_availability_ppm,
        canary_admitted: true,
        replay_report_digest,
        verdict_digest: String::new(),
    };
    verdict.verdict_digest = compute_verdict_digest(&verdict);
    Ok(verdict)
}

/// Verify a sealed [`MoltenWorldReplayCanaryVerdict`] fail-closed before
/// advancing Wave 0 canary (`aspen2`).
// r[impl derive.w9.cluster_replay_gate]
pub fn verify_molten_world_replay_canary_verdict(
    verdict: &MoltenWorldReplayCanaryVerdict,
) -> Result<(), MoltenWorldReplayGateError> {
    if verdict.schema_version != MOLTEN_WORLD_REPLAY_GATE_SCHEMA_V1 {
        return Err(MoltenWorldReplayGateError::InvalidField {
            field: "schema_version".to_owned(),
            reason: format!("unsupported schema '{}'", verdict.schema_version),
        });
    }
    validate_id("target_canary_host", &verdict.target_canary_host)?;
    validate_hex64("replay_report_digest", &verdict.replay_report_digest)?;
    validate_hex64("verdict_digest", &verdict.verdict_digest)?;
    if verdict.cluster_nodes_replayed < MIN_PRE_CANARY_CLUSTER_NODES {
        return Err(MoltenWorldReplayGateError::InsufficientClusterNodes {
            observed: verdict.cluster_nodes_replayed,
            required: MIN_PRE_CANARY_CLUSTER_NODES,
        });
    }
    if !verdict.canary_admitted {
        return Err(MoltenWorldReplayGateError::InvalidField {
            field: "canary_admitted".to_owned(),
            reason: "verdict did not admit canary rollout".to_owned(),
        });
    }
    let expected = compute_verdict_digest(verdict);
    if expected != verdict.verdict_digest {
        return Err(MoltenWorldReplayGateError::VerdictDigestMismatch);
    }
    Ok(())
}

fn compute_replay_report_digest(
    request: &MoltenWorldReplayCanaryRequest,
    sorted_traces: &BTreeMap<&str, &MultinodeReplayNodeTrace>,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(MOLTEN_WORLD_REPLAY_REPORT_DOMAIN_V1.as_bytes());
    hash_str(&mut hasher, "corpus", &request.trace_corpus_digest_blake3);
    hash_u64(&mut hasher, "epoch", request.fabric_time.epoch);
    hash_u64(&mut hasher, "start_tick", request.fabric_time.start_tick);
    hash_u64(&mut hasher, "end_tick", request.fabric_time.end_tick);
    for (&node_id, trace) in sorted_traces {
        hash_str(&mut hasher, "node_id", node_id);
        hash_u64(&mut hasher, "events", trace.events_replayed);
        hash_str(&mut hasher, "root", &trace.observed_world_root_blake3);
        hash_u64(&mut hasher, "p99", trace.p99_latency_us);
        hash_u64(&mut hasher, "err_ppm", trace.error_rate_ppm);
        hash_u64(&mut hasher, "avail_ppm", trace.availability_ppm);
        hash_u64(&mut hasher, "faults_ok", trace.injected_faults_survived);
    }
    hasher.finalize().to_hex().to_string()
}

fn compute_verdict_digest(verdict: &MoltenWorldReplayCanaryVerdict) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(MOLTEN_WORLD_REPLAY_VERDICT_DOMAIN_V1.as_bytes());
    hash_str(&mut hasher, "schema", &verdict.schema_version);
    hash_str(&mut hasher, "host", &verdict.target_canary_host);
    hash_u64(&mut hasher, "wave", u64::from(verdict.canary_wave));
    hash_u64(&mut hasher, "gen", verdict.candidate_generation);
    hash_u64(&mut hasher, "epoch", verdict.fabric_time_epoch);
    hash_u64(&mut hasher, "ticks", verdict.fabric_time_ticks_elapsed);
    hash_u64(
        &mut hasher,
        "nodes",
        u64::try_from(verdict.cluster_nodes_replayed).unwrap_or(u64::MAX),
    );
    hash_u64(&mut hasher, "events", verdict.total_events_replayed);
    hash_u64(
        &mut hasher,
        "faults_survived",
        verdict.total_injected_faults_survived,
    );
    hash_u64(&mut hasher, "worst_p99", verdict.worst_p99_latency_us);
    hash_u64(&mut hasher, "worst_err", verdict.worst_error_rate_ppm);
    hash_u64(
        &mut hasher,
        "min_avail",
        verdict.min_observed_availability_ppm,
    );
    hash_u64(&mut hasher, "admitted", u64::from(verdict.canary_admitted));
    hash_str(&mut hasher, "report", &verdict.replay_report_digest);
    hasher.finalize().to_hex().to_string()
}

fn hash_str(hasher: &mut blake3::Hasher, label: &str, value: &str) {
    hasher.update(&(u64::try_from(label.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(label.as_bytes());
    hasher.update(&(u64::try_from(value.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_u64(hasher: &mut blake3::Hasher, label: &str, value: u64) {
    hasher.update(&(u64::try_from(label.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(label.as_bytes());
    hasher.update(&value.to_le_bytes());
}

fn validate_hex64(field: &str, value: &str) -> Result<(), MoltenWorldReplayGateError> {
    if kiln_types::is_hex64(value) {
        Ok(())
    } else {
        Err(MoltenWorldReplayGateError::InvalidDigest {
            field: field.to_owned(),
        })
    }
}

fn validate_id(field: &str, value: &str) -> Result<(), MoltenWorldReplayGateError> {
    if value.is_empty()
        || value.len() > MAX_REPLAY_ID_BYTES
        || !value.is_ascii()
        || value.trim() != value
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(MoltenWorldReplayGateError::InvalidField {
            field: field.to_owned(),
            reason: "must be non-empty bounded trimmed ASCII".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::silicon_to_world::{
        ProllyEarlyCutoffEvidence, ShadowLiveUpgradeEvidence, SiliconToWorldPromotionRequest,
        UkiThresholdAttestationEvidence, UkiThresholdGateStatus, WitnessedWorldCommitEvidence,
        evaluate_silicon_to_world_promotion,
    };

    fn hash(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn node_trace(node_id: &str) -> MultinodeReplayNodeTrace {
        let root = hash(&format!("world-root-{node_id}"));
        MultinodeReplayNodeTrace {
            node_id: node_id.to_owned(),
            events_replayed: 2_500,
            expected_world_root_blake3: root.clone(),
            observed_world_root_blake3: root,
            p99_latency_us: 8_400,
            error_rate_ppm: 25,
            availability_ppm: 999_980,
            injected_faults_survived: 4,
            unrecovered_faults: 0,
        }
    }

    fn valid_replay_request() -> MoltenWorldReplayCanaryRequest {
        MoltenWorldReplayCanaryRequest {
            target_canary_host: "aspen2".to_owned(),
            canary_wave: 0,
            candidate_generation: 42,
            trace_corpus_digest_blake3: hash("fleet-5-node-recorded-trace-v42"),
            fabric_time: FabricTimeWindow {
                epoch: 7,
                start_tick: 1_000,
                end_tick: 6_000,
                monotonic_clock_verified: true,
            },
            node_traces: vec![
                node_trace("britton-desktop"),
                node_trace("aspen1"),
                node_trace("aspen2"),
                node_trace("aspen3"),
                node_trace("britton-mac-pro"),
            ],
            linearizability_violations: 0,
            slo_policy: ClusterReplaySloPolicy {
                max_p99_latency_us: 25_000,
                max_error_rate_ppm: 1_000,
                min_required_availability_ppm: 999_000,
            },
            uki_threshold_status_line: UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED.to_owned(),
        }
    }

    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn whole_cluster_molten_world_replay_admits_wave0_canary_and_bridges_silicon_to_world() {
        let req_a = valid_replay_request();
        let mut req_b = valid_replay_request();
        req_b.node_traces.reverse();

        let verdict_a = evaluate_molten_world_replay_canary_gate(&req_a)
            .unwrap_or_else(|e| unreachable!("{e}"));
        let verdict_b = evaluate_molten_world_replay_canary_gate(&req_b)
            .unwrap_or_else(|e| unreachable!("{e}"));

        // Permutation-invariant replay report & verdict digests!
        assert_eq!(verdict_a, verdict_b);
        assert!(verdict_a.canary_admitted);
        assert_eq!(verdict_a.target_canary_host, "aspen2");
        assert_eq!(verdict_a.cluster_nodes_replayed, 5);
        assert_eq!(verdict_a.total_events_replayed, 12_500);
        assert_eq!(verdict_a.total_injected_faults_survived, 20);
        assert_eq!(verdict_a.fabric_time_ticks_elapsed, 5_000);
        assert!(verify_molten_world_replay_canary_verdict(&verdict_a).is_ok());

        // Feeds cleanly into Wave 9 SiliconToWorldPromotionRequest.
        let promotion = evaluate_silicon_to_world_promotion(&SiliconToWorldPromotionRequest {
            target_canary_host: "aspen2".to_owned(),
            candidate_generation: 42,
            uki_threshold: UkiThresholdAttestationEvidence {
                status: UkiThresholdGateStatus::UnsealedAttested,
                status_line: UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED.to_owned(),
                machine_id: "aspen2".to_owned(),
                uki_generation_id: 42,
                measured_uki_blake3: hash("uki-aspen2-42"),
                threshold_k: 3,
                shares_presented: 3,
                kek_commitment_blake3: hash("kek-42"),
                mantle_ed25519_bound: true,
                noble_lms_hss_bound: true,
                lattice_ucan_bound: true,
                receipt_digest: hash("uki-receipt-42"),
            },
            world_commit: WitnessedWorldCommitEvidence {
                world_commit_digest: hash("world-42"),
                derivation_id: hash("drv-42"),
                branch_id: "prod/aspen-world-main".to_owned(),
                witness_policy_digest: hash("policy-42"),
                authority_digest: hash("auth-42"),
                rechecked_independently: true,
                promotion_digest: hash("promo-42"),
            },
            prolly_cutoff: ProllyEarlyCutoffEvidence {
                prior_root_digest: hash("prolly-41"),
                next_root_digest: hash("prolly-42"),
                total_next_blocks: 64,
                shared_unchanged_blocks: 60,
                changed_blocks_to_sync: 4,
                subtrees_skipped: 12,
                history_independent_verified: true,
                cutoff_receipt_digest: hash("prolly-cutoff-42"),
            },
            cell_migration: None,
            shadow_upgrade: ShadowLiveUpgradeEvidence {
                executable_extent_digest: hash("extent-42"),
                spacewasm_module_digest: hash("spacewasm-42"),
                wasm_policy_digest: hash("wasm-policy-42"),
                catalog_upgrade_digest: hash("catalog-42"),
                shadow_verification_passed: true,
            },
            cluster_replay: verdict_a.to_cluster_pre_canary_replay_evidence(),
        });
        assert!(promotion.is_ok());

        // Tampering with sealed verdict digest fails closed.
        let mut tampered = verdict_a;
        tampered.total_events_replayed = tampered.total_events_replayed.saturating_add(1);
        assert_eq!(
            verify_molten_world_replay_canary_verdict(&tampered),
            Err(MoltenWorldReplayGateError::VerdictDigestMismatch)
        );
    }

    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn node_divergence_unrecovered_fault_clock_violation_slo_breach_and_bad_uki_fail_closed() {
        // 1. State-root divergence on aspen3 fails closed with exact node_id.
        let mut diverged = valid_replay_request();
        if let Some(node) = diverged.node_traces.get_mut(3) {
            node.observed_world_root_blake3 = hash("corrupted-aspen3-root");
        }
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&diverged),
            Err(MoltenWorldReplayGateError::NodeWorldRootDiverged { ref node_id, .. })
                if node_id == "aspen3"
        ));

        // 2. Unrecovered injected cluster fault fails closed.
        let mut unrecovered = valid_replay_request();
        if let Some(node) = unrecovered.node_traces.get_mut(2) {
            node.unrecovered_faults = 1;
        }
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&unrecovered),
            Err(MoltenWorldReplayGateError::UnrecoveredClusterFault {
                ref node_id,
                unrecovered_faults: 1
            }) if node_id == "aspen2"
        ));

        // 3. Non-monotonic or empty molten-fabric-time window fails closed.
        let mut bad_clock = valid_replay_request();
        bad_clock.fabric_time.monotonic_clock_verified = false;
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&bad_clock),
            Err(MoltenWorldReplayGateError::InvalidFabricTimeWindow { .. })
        ));
        let mut reversed_ticks = valid_replay_request();
        reversed_ticks.fabric_time.end_tick = reversed_ticks.fabric_time.start_tick;
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&reversed_ticks),
            Err(MoltenWorldReplayGateError::InvalidFabricTimeWindow { .. })
        ));

        // 4. Fewer than 5 nodes or duplicate node ID fails closed.
        let mut too_few = valid_replay_request();
        too_few.node_traces.pop();
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&too_few),
            Err(MoltenWorldReplayGateError::InsufficientClusterNodes {
                observed: 4,
                required: 5
            })
        ));
        let mut duplicate_node = valid_replay_request();
        if let Some(node) = duplicate_node.node_traces.get_mut(4) {
            node.node_id = "aspen1".to_owned();
        }
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&duplicate_node),
            Err(MoltenWorldReplayGateError::DuplicateReplayNode { ref node_id })
                if node_id == "aspen1"
        ));

        // 5. Linearizability violation & SLO breach fail closed.
        let mut non_linearizable = valid_replay_request();
        non_linearizable.linearizability_violations = 2;
        assert_eq!(
            evaluate_molten_world_replay_canary_gate(&non_linearizable),
            Err(MoltenWorldReplayGateError::LinearizabilityViolation { count: 2 })
        );
        let mut slow_node = valid_replay_request();
        if let Some(node) = slow_node.node_traces.get_mut(1) {
            node.p99_latency_us = 99_000;
        }
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&slow_node),
            Err(MoltenWorldReplayGateError::SloBudgetExceeded { ref node_id, .. })
                if node_id == "aspen1"
        ));

        // 6. Unattested UKI status fails closed.
        let mut unattested_uki = valid_replay_request();
        unattested_uki.uki_threshold_status_line =
            "UKI_THRESHOLD_STATUS=UNAPPROVED_UKI_REJECTED".to_owned();
        assert!(matches!(
            evaluate_molten_world_replay_canary_gate(&unattested_uki),
            Err(MoltenWorldReplayGateError::UnattestedUkiStatus { .. })
        ));
    }
}
