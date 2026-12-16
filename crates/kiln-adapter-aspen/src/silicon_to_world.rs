//! Wave 9 Silicon-to-World promotion gate for Kiln's Aspen runtime adapter.
//!
//! Pure FCIS adapter boundary requiring all Wave 9 hardware, state, migration, and cluster replay
//! proofs prior to advancing `canary_rollout`:
//! 1. Hardware-rooted `aspen-vault` UKI + GF(256) Shamir `k`-of-`n` unseal
//!    (`UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED`) covering Mantle Ed25519 quorum, Noble LMS/HSS,
//!    and Lattice UCAN signers.
//! 2. Witnessed `FreshAdmission` functional world commit binding `mantle-vcs` code/policy
//!    derivations.
//! 3. History-independent `molten-prolly-map` subtree BLAKE3 early-cutoff receipt.
//! 4. Optional floating reversible `molten-cells` `storage-migration-recipe-v1` shadow-rollback
//!    proof.
//! 5. Shadow live upgrade verification (`molten-executable-extent` + `molten-spacewasm` +
//!    `molten-wasm-policy-core` + `molten-catalog-upgrades-core`).
//! 6. Whole-cluster pre-canary recorded-trace replay (`>= 5` nodes + SLO invariants).

use std::fmt;

use serde::{Deserialize, Serialize};

/// Canonical schema identifier for [`SiliconToWorldGateDecision`].
pub const SILICON_TO_WORLD_GATE_SCHEMA_V1: &str = "kiln.aspen.silicon-to-world-gate.v1";

/// Required hardware-rooted UKI + GF(256) threshold status verdict line.
pub const UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED: &str = "UKI_THRESHOLD_STATUS=UNSEALED_ATTESTED";

/// Minimum number of cluster nodes required in pre-canary recorded-trace replay.
pub const MIN_PRE_CANARY_CLUSTER_NODES: usize = 5;

/// Minimum GF(256) Shamir threshold `k`.
pub const MIN_SHAMIR_THRESHOLD_K: u8 = 2;

const BLAKE3_HEX_LEN: usize = 64;
const MAX_IDENTIFIER_BYTES: usize = 128;
const SILICON_TO_WORLD_GATE_DOMAIN_V1: &str = "kiln.aspen.silicon-to-world-gate.v1";

/// Wire-compatible UKI + GF(256) threshold unseal verdict mirroring `molten-vault-core`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum UkiThresholdGateStatus {
    UnsealedAttested,
    UnapprovedUkiRejected,
    InsufficientThresholdShares,
}

impl UkiThresholdGateStatus {
    /// Stable uppercase status token.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UnsealedAttested => "UNSEALED_ATTESTED",
            Self::UnapprovedUkiRejected => "UNAPPROVED_UKI_REJECTED",
            Self::InsufficientThresholdShares => "INSUFFICIENT_THRESHOLD_SHARES",
        }
    }

    /// Canonical `KEY=VALUE` status line.
    #[must_use]
    pub const fn status_line(self) -> &'static str {
        match self {
            Self::UnsealedAttested => UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED,
            Self::UnapprovedUkiRejected => "UKI_THRESHOLD_STATUS=UNAPPROVED_UKI_REJECTED",
            Self::InsufficientThresholdShares => {
                "UKI_THRESHOLD_STATUS=INSUFFICIENT_THRESHOLD_SHARES"
            }
        }
    }
}

/// Hardware-rooted UKI + GF(256) Shamir unseal evidence presented to Kiln.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UkiThresholdAttestationEvidence {
    pub status: UkiThresholdGateStatus,
    pub status_line: String,
    pub machine_id: String,
    pub uki_generation_id: u64,
    pub measured_uki_blake3: String,
    pub threshold_k: u8,
    pub shares_presented: usize,
    pub kek_commitment_blake3: String,
    pub mantle_ed25519_bound: bool,
    pub noble_lms_hss_bound: bool,
    pub lattice_ucan_bound: bool,
    pub receipt_digest: String,
}

/// Witnessed `FreshAdmission` functional world commit evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WitnessedWorldCommitEvidence {
    pub world_commit_digest: String,
    pub derivation_id: String,
    pub branch_id: String,
    pub witness_policy_digest: String,
    pub authority_digest: String,
    pub rechecked_independently: bool,
    pub promotion_digest: String,
}

/// History-independent `molten-prolly-map` subtree early-cutoff evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProllyEarlyCutoffEvidence {
    pub prior_root_digest: String,
    pub next_root_digest: String,
    pub total_next_blocks: u64,
    pub shared_unchanged_blocks: u64,
    pub changed_blocks_to_sync: u64,
    pub subtrees_skipped: u64,
    pub history_independent_verified: bool,
    pub cutoff_receipt_digest: String,
}

/// Reversible floating `molten-cells` `storage-migration-recipe-v1` shadow-rollback proof evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingCellMigrationEvidence {
    pub forward_recipe_digest: String,
    pub rollback_recipe_digest: String,
    pub original_value_digest: String,
    pub restored_value_digest: String,
    pub rollback_verified: bool,
    pub proof_digest: String,
}

/// Shadow live-upgrade runtime verification evidence (`executable-extent` + `spacewasm` + policy).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShadowLiveUpgradeEvidence {
    pub executable_extent_digest: String,
    pub spacewasm_module_digest: String,
    pub wasm_policy_digest: String,
    pub catalog_upgrade_digest: String,
    pub shadow_verification_passed: bool,
}

/// Whole-cluster pre-canary recorded-trace replay evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClusterPreCanaryReplayEvidence {
    pub cluster_nodes_replayed: usize,
    pub total_events_replayed: u64,
    pub worst_p99_latency_us: u64,
    pub max_p99_latency_us: u64,
    pub worst_error_rate_ppm: u64,
    pub max_error_rate_ppm: u64,
    pub min_observed_availability_ppm: u64,
    pub min_required_availability_ppm: u64,
    pub linearizability_violations: u64,
    pub all_nodes_matched: bool,
    pub replay_report_digest: String,
}

/// Full Wave 9 Silicon-to-World promotion request evaluated before advancing `canary_rollout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiliconToWorldPromotionRequest {
    pub target_canary_host: String,
    pub candidate_generation: u64,
    pub uki_threshold: UkiThresholdAttestationEvidence,
    pub world_commit: WitnessedWorldCommitEvidence,
    pub prolly_cutoff: ProllyEarlyCutoffEvidence,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_migration: Option<FloatingCellMigrationEvidence>,
    pub shadow_upgrade: ShadowLiveUpgradeEvidence,
    pub cluster_replay: ClusterPreCanaryReplayEvidence,
}

/// Fail-closed refusal reasons emitted by the Wave 9 Silicon-to-World promotion gate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SiliconToWorldGateError {
    UnapprovedUkiRejected {
        machine_id: String,
        status_line: String,
    },
    InsufficientThresholdShares {
        required_k: u8,
        presented: usize,
    },
    IncompleteSignerTriad {
        missing: String,
    },
    FreshAdmissionNotVerified,
    ProllyEarlyCutoffInvalid {
        reason: String,
    },
    CellMigrationRollbackUnverified,
    ShadowLiveUpgradeUnverified,
    ClusterPreCanaryReplayFailed {
        reason: String,
    },
    InvalidDigest {
        field: String,
    },
    InvalidField {
        field: String,
        reason: String,
    },
    DecisionDigestMismatch,
}

impl fmt::Display for SiliconToWorldGateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnapprovedUkiRejected {
                machine_id,
                status_line,
            } => write!(
                f,
                "unapproved UKI rejected for machine '{machine_id}' ({status_line})"
            ),
            Self::InsufficientThresholdShares {
                required_k,
                presented,
            } => write!(
                f,
                "GF(256) Shamir threshold unseal requires >= {required_k} shares, got {presented}"
            ),
            Self::IncompleteSignerTriad { missing } => {
                write!(f, "hardware-rooted signer triad incomplete: missing {missing}")
            }
            Self::FreshAdmissionNotVerified => {
                f.write_str("witnessed world commit requires independent FreshAdmission recheck")
            }
            Self::ProllyEarlyCutoffInvalid { reason } => {
                write!(f, "Prolly early-cutoff receipt rejected: {reason}")
            }
            Self::CellMigrationRollbackUnverified => {
                f.write_str("floating cell migration rollback proof failed verification")
            }
            Self::ShadowLiveUpgradeUnverified => {
                f.write_str("shadow executable-extent/spacewasm live upgrade verification failed")
            }
            Self::ClusterPreCanaryReplayFailed { reason } => {
                write!(f, "whole-cluster pre-canary replay gate failed: {reason}")
            }
            Self::InvalidDigest { field } => {
                write!(f, "invalid 64-char lowercase BLAKE3 digest for '{field}'")
            }
            Self::InvalidField { field, reason } => {
                write!(f, "invalid field '{field}': {reason}")
            }
            Self::DecisionDigestMismatch => {
                f.write_str("silicon-to-world gate decision_digest verification failed")
            }
        }
    }
}

impl std::error::Error for SiliconToWorldGateError {}

/// Sealed Kiln Wave 9 promotion gate decision authorizing `canary_rollout`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiliconToWorldGateDecision {
    pub schema_version: String,
    pub target_canary_host: String,
    pub candidate_generation: u64,
    pub uki_status_line: String,
    pub measured_uki_blake3: String,
    pub world_commit_digest: String,
    pub prolly_next_root_digest: String,
    pub prolly_shared_unchanged_blocks: u64,
    pub cell_migration_verified: bool,
    pub cluster_nodes_replayed: usize,
    pub canary_rollout_allowed: bool,
    pub decision_digest: String,
}

/// Evaluate all Wave 9 Silicon-to-World preconditions fail-closed before advancing `canary_rollout`.
///
/// # Errors
/// Fails closed on unapproved UKI, `< k` GF(256) Shamir shares, incomplete Mantle/Noble/UCAN signer
/// triad, unverified `FreshAdmission`, invalid Prolly early cutoff, unverified cell migration
/// rollback, unverified shadow live upgrade, or failed 5-node cluster pre-canary replay.
// r[impl derive.w9.uki_threshold]
// r[impl derive.w9.world_prolly_cells]
// r[impl derive.w9.dag_shadow_upgrade]
// r[impl derive.w9.cluster_replay_gate]
pub fn evaluate_silicon_to_world_promotion(
    request: &SiliconToWorldPromotionRequest,
) -> Result<SiliconToWorldGateDecision, SiliconToWorldGateError> {
    validate_identifier("target_canary_host", &request.target_canary_host)?;
    if request.candidate_generation == 0 {
        return Err(SiliconToWorldGateError::InvalidField {
            field: "candidate_generation".to_owned(),
            reason: "must be >= 1".to_owned(),
        });
    }

    // 1. Hardware-rooted UKI + GF(256) k-of-n threshold vault gate.
    validate_uki_threshold(&request.uki_threshold)?;

    // 2. Witnessed FreshAdmission functional world commit gate.
    validate_world_commit(&request.world_commit)?;

    // 3. History-independent Prolly subtree early-cutoff receipt gate.
    validate_prolly_cutoff(&request.prolly_cutoff)?;

    // 4. Optional floating reversible cell migration proof gate.
    let cell_migration_verified = match &request.cell_migration {
        Some(migration) => {
            validate_cell_migration(migration)?;
            true
        }
        None => false,
    };

    // 5. Shadow live upgrade (`executable-extent` + `spacewasm` + `wasm-policy` + `catalog-upgrades`).
    validate_shadow_upgrade(&request.shadow_upgrade)?;

    // 6. Whole-cluster recorded-trace pre-canary replay gate (>= 5 nodes + SLOs).
    validate_cluster_replay(&request.cluster_replay)?;

    let mut decision = SiliconToWorldGateDecision {
        schema_version: SILICON_TO_WORLD_GATE_SCHEMA_V1.to_owned(),
        target_canary_host: request.target_canary_host.clone(),
        candidate_generation: request.candidate_generation,
        uki_status_line: request.uki_threshold.status_line.clone(),
        measured_uki_blake3: request.uki_threshold.measured_uki_blake3.clone(),
        world_commit_digest: request.world_commit.world_commit_digest.clone(),
        prolly_next_root_digest: request.prolly_cutoff.next_root_digest.clone(),
        prolly_shared_unchanged_blocks: request.prolly_cutoff.shared_unchanged_blocks,
        cell_migration_verified,
        cluster_nodes_replayed: request.cluster_replay.cluster_nodes_replayed,
        canary_rollout_allowed: true,
        decision_digest: String::new(),
    };
    decision.decision_digest = compute_decision_digest(&decision);
    Ok(decision)
}

/// Verify a sealed [`SiliconToWorldGateDecision`] fail-closed before executing `canary_rollout`.
///
/// # Errors
/// Fails closed if schema, UKI status line, node count, or `decision_digest` is invalid or tampered.
pub fn verify_silicon_to_world_decision(
    decision: &SiliconToWorldGateDecision,
) -> Result<(), SiliconToWorldGateError> {
    if decision.schema_version != SILICON_TO_WORLD_GATE_SCHEMA_V1 {
        return Err(SiliconToWorldGateError::InvalidField {
            field: "schema_version".to_owned(),
            reason: format!("unsupported schema '{}'", decision.schema_version),
        });
    }
    validate_identifier("target_canary_host", &decision.target_canary_host)?;
    if decision.uki_status_line != UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED {
        return Err(SiliconToWorldGateError::UnapprovedUkiRejected {
            machine_id: decision.target_canary_host.clone(),
            status_line: decision.uki_status_line.clone(),
        });
    }
    validate_hex_64("measured_uki_blake3", &decision.measured_uki_blake3)?;
    validate_hex_64("world_commit_digest", &decision.world_commit_digest)?;
    validate_hex_64("prolly_next_root_digest", &decision.prolly_next_root_digest)?;
    validate_hex_64("decision_digest", &decision.decision_digest)?;
    if decision.cluster_nodes_replayed < MIN_PRE_CANARY_CLUSTER_NODES {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "requires >= {MIN_PRE_CANARY_CLUSTER_NODES} replayed nodes, got {}",
                decision.cluster_nodes_replayed
            ),
        });
    }
    if !decision.canary_rollout_allowed {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: "decision did not admit canary_rollout".to_owned(),
        });
    }
    let expected = compute_decision_digest(decision);
    if decision.decision_digest != expected {
        return Err(SiliconToWorldGateError::DecisionDigestMismatch);
    }
    Ok(())
}

fn validate_uki_threshold(
    uki: &UkiThresholdAttestationEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_identifier("uki_threshold.machine_id", &uki.machine_id)?;
    match uki.status {
        UkiThresholdGateStatus::UnapprovedUkiRejected => {
            return Err(SiliconToWorldGateError::UnapprovedUkiRejected {
                machine_id: uki.machine_id.clone(),
                status_line: uki.status_line.clone(),
            });
        }
        UkiThresholdGateStatus::InsufficientThresholdShares => {
            return Err(SiliconToWorldGateError::InsufficientThresholdShares {
                required_k: uki.threshold_k.max(MIN_SHAMIR_THRESHOLD_K),
                presented: uki.shares_presented,
            });
        }
        UkiThresholdGateStatus::UnsealedAttested => {}
    }
    if uki.status_line != UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED {
        return Err(SiliconToWorldGateError::UnapprovedUkiRejected {
            machine_id: uki.machine_id.clone(),
            status_line: uki.status_line.clone(),
        });
    }
    if uki.threshold_k < MIN_SHAMIR_THRESHOLD_K
        || uki.shares_presented < usize::from(uki.threshold_k)
    {
        return Err(SiliconToWorldGateError::InsufficientThresholdShares {
            required_k: uki.threshold_k.max(MIN_SHAMIR_THRESHOLD_K),
            presented: uki.shares_presented,
        });
    }
    validate_hex_64("uki_threshold.measured_uki_blake3", &uki.measured_uki_blake3)?;
    validate_hex_64(
        "uki_threshold.kek_commitment_blake3",
        &uki.kek_commitment_blake3,
    )?;
    validate_hex_64("uki_threshold.receipt_digest", &uki.receipt_digest)?;
    if !uki.mantle_ed25519_bound {
        return Err(SiliconToWorldGateError::IncompleteSignerTriad {
            missing: "mantle_ed25519_quorum".to_owned(),
        });
    }
    if !uki.noble_lms_hss_bound {
        return Err(SiliconToWorldGateError::IncompleteSignerTriad {
            missing: "noble_lms_hss".to_owned(),
        });
    }
    if !uki.lattice_ucan_bound {
        return Err(SiliconToWorldGateError::IncompleteSignerTriad {
            missing: "lattice_ucan".to_owned(),
        });
    }
    Ok(())
}

fn validate_world_commit(
    commit: &WitnessedWorldCommitEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_identifier("world_commit.branch_id", &commit.branch_id)?;
    if !commit.rechecked_independently {
        return Err(SiliconToWorldGateError::FreshAdmissionNotVerified);
    }
    validate_hex_64("world_commit.world_commit_digest", &commit.world_commit_digest)?;
    validate_hex_64("world_commit.derivation_id", &commit.derivation_id)?;
    validate_hex_64("world_commit.witness_policy_digest", &commit.witness_policy_digest)?;
    validate_hex_64("world_commit.authority_digest", &commit.authority_digest)?;
    validate_hex_64("world_commit.promotion_digest", &commit.promotion_digest)?;
    Ok(())
}

fn validate_prolly_cutoff(
    prolly: &ProllyEarlyCutoffEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_hex_64("prolly_cutoff.prior_root_digest", &prolly.prior_root_digest)?;
    validate_hex_64("prolly_cutoff.next_root_digest", &prolly.next_root_digest)?;
    validate_hex_64(
        "prolly_cutoff.cutoff_receipt_digest",
        &prolly.cutoff_receipt_digest,
    )?;
    if !prolly.history_independent_verified {
        return Err(SiliconToWorldGateError::ProllyEarlyCutoffInvalid {
            reason: "history_independent_verified must be true".to_owned(),
        });
    }
    if prolly.total_next_blocks == 0 {
        return Err(SiliconToWorldGateError::ProllyEarlyCutoffInvalid {
            reason: "total_next_blocks must be > 0".to_owned(),
        });
    }
    if prolly
        .shared_unchanged_blocks
        .saturating_add(prolly.changed_blocks_to_sync)
        != prolly.total_next_blocks
    {
        return Err(SiliconToWorldGateError::ProllyEarlyCutoffInvalid {
            reason: "shared_unchanged_blocks + changed_blocks_to_sync != total_next_blocks"
                .to_owned(),
        });
    }
    Ok(())
}

fn validate_cell_migration(
    migration: &FloatingCellMigrationEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_hex_64(
        "cell_migration.forward_recipe_digest",
        &migration.forward_recipe_digest,
    )?;
    validate_hex_64(
        "cell_migration.rollback_recipe_digest",
        &migration.rollback_recipe_digest,
    )?;
    validate_hex_64(
        "cell_migration.original_value_digest",
        &migration.original_value_digest,
    )?;
    validate_hex_64(
        "cell_migration.restored_value_digest",
        &migration.restored_value_digest,
    )?;
    validate_hex_64("cell_migration.proof_digest", &migration.proof_digest)?;
    if !migration.rollback_verified
        || migration.original_value_digest != migration.restored_value_digest
    {
        return Err(SiliconToWorldGateError::CellMigrationRollbackUnverified);
    }
    Ok(())
}

fn validate_shadow_upgrade(
    shadow: &ShadowLiveUpgradeEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_hex_64(
        "shadow_upgrade.executable_extent_digest",
        &shadow.executable_extent_digest,
    )?;
    validate_hex_64(
        "shadow_upgrade.spacewasm_module_digest",
        &shadow.spacewasm_module_digest,
    )?;
    validate_hex_64("shadow_upgrade.wasm_policy_digest", &shadow.wasm_policy_digest)?;
    validate_hex_64(
        "shadow_upgrade.catalog_upgrade_digest",
        &shadow.catalog_upgrade_digest,
    )?;
    if !shadow.shadow_verification_passed {
        return Err(SiliconToWorldGateError::ShadowLiveUpgradeUnverified);
    }
    Ok(())
}

fn validate_cluster_replay(
    replay: &ClusterPreCanaryReplayEvidence,
) -> Result<(), SiliconToWorldGateError> {
    validate_hex_64("cluster_replay.replay_report_digest", &replay.replay_report_digest)?;
    if replay.cluster_nodes_replayed < MIN_PRE_CANARY_CLUSTER_NODES {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "cluster replay requires >= {MIN_PRE_CANARY_CLUSTER_NODES} nodes, got {}",
                replay.cluster_nodes_replayed
            ),
        });
    }
    if replay.total_events_replayed == 0 {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: "total_events_replayed must be > 0".to_owned(),
        });
    }
    if !replay.all_nodes_matched {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: "one or more cluster nodes diverged during shadow trace replay".to_owned(),
        });
    }
    if replay.linearizability_violations > 0 {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "detected {} linearizability violation(s)",
                replay.linearizability_violations
            ),
        });
    }
    if replay.worst_p99_latency_us > replay.max_p99_latency_us {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "p99 latency {}us exceeds SLO {}us",
                replay.worst_p99_latency_us, replay.max_p99_latency_us
            ),
        });
    }
    if replay.worst_error_rate_ppm > replay.max_error_rate_ppm {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "error rate {}ppm exceeds SLO {}ppm",
                replay.worst_error_rate_ppm, replay.max_error_rate_ppm
            ),
        });
    }
    if replay.min_observed_availability_ppm < replay.min_required_availability_ppm {
        return Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed {
            reason: format!(
                "availability {}ppm below SLO {}ppm",
                replay.min_observed_availability_ppm, replay.min_required_availability_ppm
            ),
        });
    }
    Ok(())
}

fn compute_decision_digest(decision: &SiliconToWorldGateDecision) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(SILICON_TO_WORLD_GATE_DOMAIN_V1.as_bytes());
    update_text(&mut hasher, "schema_version", &decision.schema_version);
    update_text(&mut hasher, "target_canary_host", &decision.target_canary_host);
    update_u64(&mut hasher, "candidate_generation", decision.candidate_generation);
    update_text(&mut hasher, "uki_status_line", &decision.uki_status_line);
    update_text(&mut hasher, "measured_uki_blake3", &decision.measured_uki_blake3);
    update_text(&mut hasher, "world_commit_digest", &decision.world_commit_digest);
    update_text(
        &mut hasher,
        "prolly_next_root_digest",
        &decision.prolly_next_root_digest,
    );
    update_u64(
        &mut hasher,
        "prolly_shared_unchanged_blocks",
        decision.prolly_shared_unchanged_blocks,
    );
    update_u64(
        &mut hasher,
        "cell_migration_verified",
        u64::from(decision.cell_migration_verified),
    );
    update_u64(
        &mut hasher,
        "cluster_nodes_replayed",
        u64::try_from(decision.cluster_nodes_replayed).unwrap_or(u64::MAX),
    );
    update_u64(
        &mut hasher,
        "canary_rollout_allowed",
        u64::from(decision.canary_rollout_allowed),
    );
    hasher.finalize().to_hex().to_string()
}

fn update_text(hasher: &mut blake3::Hasher, label: &str, value: &str) {
    hasher.update(&(u64::try_from(label.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(label.as_bytes());
    hasher.update(&(u64::try_from(value.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(value.as_bytes());
}

fn update_u64(hasher: &mut blake3::Hasher, label: &str, value: u64) {
    hasher.update(&(u64::try_from(label.len()).unwrap_or(u64::MAX)).to_le_bytes());
    hasher.update(label.as_bytes());
    hasher.update(&value.to_le_bytes());
}

fn validate_hex_64(field: &str, value: &str) -> Result<(), SiliconToWorldGateError> {
    let valid = value.len() == BLAKE3_HEX_LEN
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if valid {
        Ok(())
    } else {
        Err(SiliconToWorldGateError::InvalidDigest {
            field: field.to_owned(),
        })
    }
}

fn validate_identifier(field: &str, value: &str) -> Result<(), SiliconToWorldGateError> {
    if value.is_empty()
        || value.len() > MAX_IDENTIFIER_BYTES
        || !value.is_ascii()
        || value.trim() != value
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(SiliconToWorldGateError::InvalidField {
            field: field.to_owned(),
            reason: "must be non-empty bounded trimmed ASCII".to_owned(),
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(label: &str) -> String {
        blake3::hash(label.as_bytes()).to_hex().to_string()
    }

    fn valid_request() -> SiliconToWorldPromotionRequest {
        SiliconToWorldPromotionRequest {
            target_canary_host: "aspen2".to_owned(),
            candidate_generation: 42,
            uki_threshold: UkiThresholdAttestationEvidence {
                status: UkiThresholdGateStatus::UnsealedAttested,
                status_line: UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED.to_owned(),
                machine_id: "aspen3".to_owned(),
                uki_generation_id: 42,
                measured_uki_blake3: hash("onixos-aspen3-uki-gen-42"),
                threshold_k: 3,
                shares_presented: 3,
                kek_commitment_blake3: hash("cluster-kek-commitment"),
                mantle_ed25519_bound: true,
                noble_lms_hss_bound: true,
                lattice_ucan_bound: true,
                receipt_digest: hash("silicon-to-commit-receipt"),
            },
            world_commit: WitnessedWorldCommitEvidence {
                world_commit_digest: hash("world-commit-gen-42"),
                derivation_id: hash("mantle-derivation-42"),
                branch_id: "prod/aspen-world-main".to_owned(),
                witness_policy_digest: hash("basalt-policy-42"),
                authority_digest: hash("ucan-authority-42"),
                rechecked_independently: true,
                promotion_digest: hash("witnessed-promotion-42"),
            },
            prolly_cutoff: ProllyEarlyCutoffEvidence {
                prior_root_digest: hash("prolly-root-41"),
                next_root_digest: hash("prolly-root-42"),
                total_next_blocks: 120,
                shared_unchanged_blocks: 112,
                changed_blocks_to_sync: 8,
                subtrees_skipped: 18,
                history_independent_verified: true,
                cutoff_receipt_digest: hash("prolly-cutoff-receipt-42"),
            },
            cell_migration: Some(FloatingCellMigrationEvidence {
                forward_recipe_digest: hash("cell-fwd-recipe-42"),
                rollback_recipe_digest: hash("cell-rev-recipe-42"),
                original_value_digest: hash("cell-value-v1"),
                restored_value_digest: hash("cell-value-v1"),
                rollback_verified: true,
                proof_digest: hash("cell-rollback-proof-42"),
            }),
            shadow_upgrade: ShadowLiveUpgradeEvidence {
                executable_extent_digest: hash("executable-extent-42"),
                spacewasm_module_digest: hash("spacewasm-42"),
                wasm_policy_digest: hash("wasm-policy-42"),
                catalog_upgrade_digest: hash("catalog-upgrade-42"),
                shadow_verification_passed: true,
            },
            cluster_replay: ClusterPreCanaryReplayEvidence {
                cluster_nodes_replayed: 5,
                total_events_replayed: 10_000,
                worst_p99_latency_us: 9_200,
                max_p99_latency_us: 25_000,
                worst_error_rate_ppm: 50,
                max_error_rate_ppm: 1_000,
                min_observed_availability_ppm: 999_950,
                min_required_availability_ppm: 999_000,
                linearizability_violations: 0,
                all_nodes_matched: true,
                replay_report_digest: hash("cluster-replay-report-42"),
            },
        }
    }

    // r[verify derive.w9.uki_threshold]
    // r[verify derive.w9.world_prolly_cells]
    // r[verify derive.w9.dag_shadow_upgrade]
    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn wave9_silicon_to_world_promotion_gate_admits_complete_verified_bundle()
    -> Result<(), SiliconToWorldGateError> {
        let request = valid_request();
        let decision = evaluate_silicon_to_world_promotion(&request)?;
        assert!(decision.canary_rollout_allowed);
        assert!(decision.cell_migration_verified);
        assert_eq!(decision.target_canary_host, "aspen2");
        assert_eq!(decision.cluster_nodes_replayed, 5);
        assert_eq!(
            decision.uki_status_line,
            UKI_THRESHOLD_STATUS_UNSEALED_ATTESTED
        );
        verify_silicon_to_world_decision(&decision)?;

        // Tampered decision fails verification.
        let mut tampered = decision;
        tampered.prolly_shared_unchanged_blocks += 1;
        assert_eq!(
            verify_silicon_to_world_decision(&tampered),
            Err(SiliconToWorldGateError::DecisionDigestMismatch)
        );
        Ok(())
    }

    // r[verify derive.w9.uki_threshold]
    #[test]
    fn unapproved_uki_or_insufficient_shares_or_missing_signer_fails_closed() {
        let mut bad_uki = valid_request();
        bad_uki.uki_threshold.status = UkiThresholdGateStatus::UnapprovedUkiRejected;
        bad_uki.uki_threshold.status_line =
            UkiThresholdGateStatus::UnapprovedUkiRejected.status_line().to_owned();
        assert!(matches!(
            evaluate_silicon_to_world_promotion(&bad_uki),
            Err(SiliconToWorldGateError::UnapprovedUkiRejected { .. })
        ));

        let mut few_shares = valid_request();
        few_shares.uki_threshold.shares_presented = 2; // threshold_k is 3
        assert!(matches!(
            evaluate_silicon_to_world_promotion(&few_shares),
            Err(SiliconToWorldGateError::InsufficientThresholdShares {
                required_k: 3,
                presented: 2
            })
        ));

        let mut missing_noble = valid_request();
        missing_noble.uki_threshold.noble_lms_hss_bound = false;
        assert!(matches!(
            evaluate_silicon_to_world_promotion(&missing_noble),
            Err(SiliconToWorldGateError::IncompleteSignerTriad { .. })
        ));
    }

    // r[verify derive.w9.world_prolly_cells]
    // r[verify derive.w9.dag_shadow_upgrade]
    // r[verify derive.w9.cluster_replay_gate]
    #[test]
    fn unverified_witness_cell_rollback_shadow_upgrade_or_cluster_replay_fails_closed() {
        let mut bad_witness = valid_request();
        bad_witness.world_commit.rechecked_independently = false;
        assert_eq!(
            evaluate_silicon_to_world_promotion(&bad_witness),
            Err(SiliconToWorldGateError::FreshAdmissionNotVerified)
        );

        let mut bad_cell = valid_request();
        if let Some(ref mut migration) = bad_cell.cell_migration {
            migration.restored_value_digest = hash("diverged-rollback-value");
        }
        assert_eq!(
            evaluate_silicon_to_world_promotion(&bad_cell),
            Err(SiliconToWorldGateError::CellMigrationRollbackUnverified)
        );

        let mut bad_shadow = valid_request();
        bad_shadow.shadow_upgrade.shadow_verification_passed = false;
        assert_eq!(
            evaluate_silicon_to_world_promotion(&bad_shadow),
            Err(SiliconToWorldGateError::ShadowLiveUpgradeUnverified)
        );

        let mut bad_cluster_nodes = valid_request();
        bad_cluster_nodes.cluster_replay.cluster_nodes_replayed = 4;
        assert!(matches!(
            evaluate_silicon_to_world_promotion(&bad_cluster_nodes),
            Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed { .. })
        ));

        let mut bad_cluster_slo = valid_request();
        bad_cluster_slo.cluster_replay.linearizability_violations = 1;
        assert!(matches!(
            evaluate_silicon_to_world_promotion(&bad_cluster_slo),
            Err(SiliconToWorldGateError::ClusterPreCanaryReplayFailed { .. })
        ));
    }
}
