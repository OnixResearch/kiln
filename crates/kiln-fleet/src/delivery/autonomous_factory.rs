//! Wave 8 Autonomous Speculative, Equivocation-Cordoned, Canary-Rolled &
//! Multi-Forge Zero-Drift Factory coordinator for `kiln-fleet`.
//!
//! Unifies three operational planes fail-closed:
//! 1. **Speculative Multi-Arch Pre-Building**: bridges incoming `jj` commits
//!    and floating tips across `x86_64-linux` and `aarch64-linux`
//!    (`britton-mac-pro`) through [`kiln_fleet_core::speculative_build`] and
//!    [`crate::orchestrate::runner::cycle::rollout_loop::SpeculativeWorkAdmissionBridge`]
//!    (`SpeculativeAdmissionMode::AdmitToFleetWork`) to pre-warm FastCDC/Iroh
//!    CAS while automatically excluding cordoned/tainted builders.
//! 2. **Equivocation Auto-Cordon -> Canary-Gated Rollout**: enforces the
//!    fail-closed operational safety law that `SameHostRejected`,
//!    `SingleHostOnly`, `InvalidDigest`, and `EquivocationDetected` NEVER
//!    advance to `canary_rollout`. On `EquivocationDetected`, deterministically
//!    auto-cordons/taints outlier builder(s) and emits both a `repro_diff`
//!    diagnostic and a `remediate-plan` trigger. ONLY `VerifiedBitForBit`
//!    enters [`kiln_fleet_core::canary_rollout::CanaryRolloutMachine`]
//!    (`aspen2 -> 4-gate HealthGate -> aspen1 -> britton-mac-pro`), pruning
//!    per-host early-cutoff no-ops and enforcing monotonic `fence_epoch`.
//! 3. **Multi-Forge Zero-Drift Admission**: unifies GitHub, Radicle COBs,
//!    Tangled, and Patchgate behind one secret-screened zero-drift gate
//!    (`vein` + `octet` + `kamacite` + `cairn`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use kiln_fleet_core::GitRevision;
use kiln_fleet_core::canary_rollout::{
    CanaryRolloutMachine, HealthGate, RolloutCommand, RolloutError, RolloutEvent,
    RolloutHostTarget, RolloutPlan, RolloutState, RolloutWave, WatchdogGatePolicy,
    WatchdogHealthProbe,
};
use kiln_fleet_core::live_policy::SpeculativeAdmissionMode;
use kiln_fleet_core::remediation::{
    FailureSource, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, plan_remediation,
};
use kiln_fleet_core::speculative_build::{
    BuilderNode, CachedClosure, CommitEvent, SpeculativeBuildError, SpeculativeBuildPlan,
    TargetArch, plan_speculative_builds,
};
use serde::{Deserialize, Serialize};

use crate::orchestrate::runner::cycle::rollout_loop::{
    SpeculativeWorkAdmissionBridge, SpeculativeWorkTicket,
};

/// Schema identifier for autonomous factory receipts and plans.
pub const AUTONOMOUS_FACTORY_SCHEMA: &str = "kiln.fleet.autonomous-factory.v1";

/// Default watchdog timeout per canary wave (5 minutes).
pub const DEFAULT_CANARY_WATCHDOG_TIMEOUT_MS: u64 = 300_000;

/// Maximum attestations accepted in a single reproducibility evaluation.
pub const MAX_FACTORY_ATTESTATIONS: usize = 64;

const ZERO_DRIFT_RECEIPT_DOMAIN: &[u8] = b"kiln.fleet.zero-drift-admission.v1\0";
const REPRO_DIFF_DOMAIN: &[u8] = b"kiln.fleet.repro-diff.v1\0";

// ============================================================================
// 1. Speculative Multi-Arch Pre-Building (`admit_to_fleet_work`)
// ============================================================================

/// Incoming `jj` commit or floating tip observation triggering speculative
/// multi-arch pre-building to pre-warm FastCDC/Iroh CAS.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FloatingTipSpeculationRequest {
    pub commit_event: CommitEvent,
    /// Optional floating bookmark/tip label (e.g. `"main"`, `"jj/floating/w8"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_tip: Option<String>,
    /// FastCDC/Iroh CAS destination pre-warmed by scheduled speculative jobs.
    pub default_cas_publish_target: String,
    /// Admission mode (`AdmitToFleetWork` vs fail-closed `DryRunPlanOnly`).
    pub admission_mode: SpeculativeAdmissionMode,
}

/// Deterministic speculative pre-build receipt emitted for a `jj` commit / tip.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpeculativePrebuildReceipt {
    pub schema: String,
    pub repo: String,
    pub change_id: String,
    pub commit_sha: GitRevision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub floating_tip: Option<String>,
    pub admission_mode: SpeculativeAdmissionMode,
    pub plan: SpeculativeBuildPlan,
    pub tickets: Vec<SpeculativeWorkTicket>,
    pub excluded_cordoned_builders: Vec<String>,
    pub x86_64_scheduled: bool,
    pub aarch64_scheduled: bool,
    pub admitted_ticket_count: usize,
    pub dedup_skipped_count: usize,
}

/// Plan and admit multi-arch (`x86_64-linux` + `aarch64-linux`) speculative
/// pre-build tickets for an incoming `jj` commit or floating tip, pre-warming
/// FastCDC/Iroh CAS while excluding cordoned/tainted builders and deduplicating
/// already-admitted `(repo, commit_sha, arch)` keys.
///
/// # Errors
/// Returns [`SpeculativeBuildError`] if the underlying speculative planner
/// rejects malformed tokens or duplicate builders.
pub fn plan_and_admit_speculative_multiarch(
    request: &FloatingTipSpeculationRequest,
    builders: &[BuilderNode],
    cordoned_builders: &BTreeSet<String>,
    cached_closures: &[CachedClosure],
    admitted_ticket_keys: &mut BTreeSet<String>,
) -> Result<SpeculativePrebuildReceipt, SpeculativeBuildError> {
    let mut excluded_cordoned_builders = Vec::new();
    let effective_builders: Vec<BuilderNode> = builders
        .iter()
        .cloned()
        .map(|mut node| {
            if cordoned_builders.contains(&node.machine) {
                excluded_cordoned_builders.push(node.machine.clone());
                node.paused = true;
                node.healthy = false;
            }
            node
        })
        .collect();
    excluded_cordoned_builders.sort();
    excluded_cordoned_builders.dedup();

    let plan = plan_speculative_builds(
        &request.commit_event,
        &effective_builders,
        cached_closures,
        &request.default_cas_publish_target,
    )?;

    let bridge = SpeculativeWorkAdmissionBridge::new(request.admission_mode);
    let mut tickets = bridge.plan_tickets(&plan);
    let mut admitted_ticket_count = 0usize;
    let mut dedup_skipped_count = 0usize;

    for ticket in &mut tickets {
        if admitted_ticket_keys.contains(&ticket.ticket_key) {
            ticket.dedup_skipped = true;
            ticket.admitted = false;
            dedup_skipped_count = dedup_skipped_count.saturating_add(1);
            continue;
        }
        match request.admission_mode {
            SpeculativeAdmissionMode::DryRunPlanOnly => {
                ticket.dry_run = true;
                ticket.admitted = false;
            }
            SpeculativeAdmissionMode::AdmitToFleetWork => {
                ticket.dry_run = false;
                ticket.admitted = true;
                let work_id = derive_speculative_work_id(&ticket.ticket_key);
                ticket.work_id = Some(work_id);
                admitted_ticket_keys.insert(ticket.ticket_key.clone());
                admitted_ticket_count = admitted_ticket_count.saturating_add(1);
            }
        }
    }

    let x86_64_scheduled = plan
        .jobs
        .iter()
        .any(|job| job.target_arch == TargetArch::X86_64Linux);
    let aarch64_scheduled = plan
        .jobs
        .iter()
        .any(|job| job.target_arch == TargetArch::Aarch64Linux);

    Ok(SpeculativePrebuildReceipt {
        schema: AUTONOMOUS_FACTORY_SCHEMA.to_string(),
        repo: request.commit_event.repo.clone(),
        change_id: request.commit_event.change_id.clone(),
        commit_sha: request.commit_event.commit_sha.clone(),
        floating_tip: request.floating_tip.clone(),
        admission_mode: request.admission_mode,
        plan,
        tickets,
        excluded_cordoned_builders,
        x86_64_scheduled,
        aarch64_scheduled,
        admitted_ticket_count,
        dedup_skipped_count,
    })
}

fn derive_speculative_work_id(ticket_key: &str) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"kiln.fleet.speculative-work-id.v1\0");
    hasher.update(ticket_key.as_bytes());
    let hex = hasher.finalize().to_hex().to_string();
    format!("spec-{}", hex.get(..16).unwrap_or(&hex))
}

// ============================================================================
// 2. Equivocation Auto-Cordon -> Canary-Gated Rollout
// ============================================================================

/// Closed-world dual-host reproducibility verdict mirroring
/// `kiln-adapter-mantle::reproducibility::ReproducibilityVerdict`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactoryReproducibilityVerdict {
    VerifiedBitForBit,
    EquivocationDetected,
    SingleHostOnly,
    SameHostRejected,
    InvalidDigest,
}

impl FactoryReproducibilityVerdict {
    /// Operational safety law: ONLY `VerifiedBitForBit` may enter `canary_rollout`.
    #[must_use]
    pub const fn permits_canary_rollout(self) -> bool {
        matches!(self, Self::VerifiedBitForBit)
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::VerifiedBitForBit => "verified_bit_for_bit",
            Self::EquivocationDetected => "equivocation_detected",
            Self::SingleHostOnly => "single_host_only",
            Self::SameHostRejected => "same_host_rejected",
            Self::InvalidDigest => "invalid_digest",
        }
    }
}

/// Single builder's reproducibility attestation evaluated before canary rollout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderAttestationEvidence {
    pub host_id: String,
    pub arch: TargetArch,
    pub derivation_id: String,
    /// Canonical 64-char lowercase hex BLAKE3 digest of realized output.
    pub output_blake3: String,
    /// Canonical 64-char lowercase hex SHA-256 digest of output NAR.
    pub nar_sha256: String,
    pub receipt_id: String,
}

/// Auto-cordon / taint directive emitted for an outlier builder on equivocation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BuilderCordonAction {
    pub host_id: String,
    pub taint_reason: String,
    pub fence_epoch: u64,
    pub cordoned: bool,
    pub observed_output_blake3: String,
    pub expected_output_blake3: Option<String>,
}

/// Structured `repro_diff` artifact emitted when dual-host builders equivocate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReproDiffDiagnostic {
    pub derivation_id: String,
    pub diff_digest_blake3: String,
    pub majority_output_blake3: Option<String>,
    pub divergent_hosts: BTreeMap<String, String>,
    pub repro_diff_ref: String,
}

/// Per-host early-cutoff comparison determining whether a host already runs
/// the exact target closure digest and can be pruned as a no-op.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EarlyCutoffHostStatus {
    pub host: String,
    pub previous_generation: String,
    pub active_closure_digest: String,
    pub target_closure_digest: String,
}

impl EarlyCutoffHostStatus {
    /// Returns `true` when the host is already converged on `target_closure_digest`.
    #[must_use]
    pub fn is_early_cutoff_noop(&self) -> bool {
        !self.active_closure_digest.is_empty()
            && self.active_closure_digest == self.target_closure_digest
    }
}

/// Ordered fleet rollout wave definition before early-cutoff pruning.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanaryWaveInput {
    pub name: String,
    pub hosts: Vec<EarlyCutoffHostStatus>,
    #[serde(default = "default_watchdog_timeout_ms")]
    pub watchdog_timeout_ms: u64,
}

const fn default_watchdog_timeout_ms() -> u64 {
    DEFAULT_CANARY_WATCHDOG_TIMEOUT_MS
}

/// Complete canary admission request evaluated against dual-host attestations.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CanaryGateRequest {
    pub rollout_id: String,
    pub repository: String,
    pub branch: String,
    pub commit_sha: GitRevision,
    pub candidate_id: String,
    pub derivation_id: String,
    pub fence_epoch: u64,
    pub now_ms: u64,
    pub waves: Vec<CanaryWaveInput>,
}

/// Fail-closed decision connecting dual-host reproducibility to builder
/// auto-cordon, `repro_diff` + `remediate-plan`, and `CanaryRolloutMachine`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CanaryGateDecision {
    /// ONLY `VerifiedBitForBit` reaches this arm with a ready `CanaryRolloutMachine`.
    AdmittedToCanary {
        verdict: FactoryReproducibilityVerdict,
        agreed_output_blake3: String,
        agreed_nar_sha256: String,
        machine: CanaryRolloutMachine,
        pruned_noop_hosts: Vec<String>,
    },
    /// All target hosts were pruned as early-cutoff no-ops after `VerifiedBitForBit`.
    AllHostsEarlyCutoffNoop {
        verdict: FactoryReproducibilityVerdict,
        agreed_output_blake3: String,
        pruned_noop_hosts: Vec<String>,
    },
    /// `EquivocationDetected`: auto-cordons outlier builder(s), emits `repro_diff`
    /// and `remediate-plan`, and NEVER enters `canary_rollout`.
    EquivocationCordoned {
        verdict: FactoryReproducibilityVerdict,
        cordoned_builders: Vec<BuilderCordonAction>,
        repro_diff: ReproDiffDiagnostic,
        remediation_decision: RemediationDecision,
    },
    /// `SameHostRejected`, `SingleHostOnly`, or `InvalidDigest`: refused fail-closed
    /// without entering `canary_rollout`.
    BlockedFailClosed {
        verdict: FactoryReproducibilityVerdict,
        reason: String,
    },
}

/// Error returned when canary admission inputs or FSM construction are malformed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AutonomousFactoryError {
    TooManyAttestations { count: usize, max: usize },
    Rollout(RolloutError),
    Remediation(String),
}

impl fmt::Display for AutonomousFactoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyAttestations { count, max } => {
                write!(f, "attestation count {count} exceeds bound {max}")
            }
            Self::Rollout(err) => write!(f, "canary rollout error: {err}"),
            Self::Remediation(detail) => write!(f, "remediation planning error: {detail}"),
        }
    }
}

impl std::error::Error for AutonomousFactoryError {}

impl From<RolloutError> for AutonomousFactoryError {
    fn from(err: RolloutError) -> Self {
        Self::Rollout(err)
    }
}

/// Evaluate dual-host reproducibility attestations and enforce the Wave 8
/// fail-closed operational safety law:
/// - `SameHostRejected`, `SingleHostOnly`, `InvalidDigest`, and
///   `EquivocationDetected` NEVER construct or advance `CanaryRolloutMachine`.
/// - `EquivocationDetected` auto-cordons outlier builder(s) into
///   `cordoned_builders`, emits `ReproDiffDiagnostic`, and computes a
///   `remediate-plan` via [`plan_remediation`].
/// - ONLY `VerifiedBitForBit` prunes early-cutoff no-op hosts and enters
///   [`CanaryRolloutMachine`] with the standard 4-gate [`HealthGate`] set and
///   monotonic `fence_epoch`.
///
/// # Errors
/// Returns [`AutonomousFactoryError`] if attestation bounds, rollout plan
/// validation, or remediation planning fail.
pub fn evaluate_reproducibility_and_admit_canary(
    request: &CanaryGateRequest,
    attestations: &[BuilderAttestationEvidence],
    cordoned_builders: &mut BTreeSet<String>,
    remediation_policy: &RemediationPolicy,
    remediation_history: &[RemediationAttemptRecord],
) -> Result<CanaryGateDecision, AutonomousFactoryError> {
    if attestations.len() > MAX_FACTORY_ATTESTATIONS {
        return Err(AutonomousFactoryError::TooManyAttestations {
            count: attestations.len(),
            max: MAX_FACTORY_ATTESTATIONS,
        });
    }

    let eval = evaluate_attestations(&request.derivation_id, attestations);
    match eval {
        AttestationEval::Verified {
            output_blake3,
            nar_sha256,
        } => {
            let (pruned_waves, pruned_noop_hosts) = build_pruned_waves(&request.waves);
            if pruned_waves.is_empty() {
                return Ok(CanaryGateDecision::AllHostsEarlyCutoffNoop {
                    verdict: FactoryReproducibilityVerdict::VerifiedBitForBit,
                    agreed_output_blake3: output_blake3,
                    pruned_noop_hosts,
                });
            }
            let plan = RolloutPlan {
                rollout_id: request.rollout_id.clone(),
                commit_sha: request.commit_sha.clone(),
                waves: pruned_waves,
                fence_epoch: request.fence_epoch,
            };
            let machine = CanaryRolloutMachine::new(plan)?;
            Ok(CanaryGateDecision::AdmittedToCanary {
                verdict: FactoryReproducibilityVerdict::VerifiedBitForBit,
                agreed_output_blake3: output_blake3,
                agreed_nar_sha256: nar_sha256,
                machine,
                pruned_noop_hosts,
            })
        }
        AttestationEval::Equivocation {
            majority_digest,
            host_digests,
            outliers,
        } => {
            let mut cordon_actions = Vec::with_capacity(outliers.len());
            for outlier in &outliers {
                cordoned_builders.insert(outlier.clone());
                let observed = host_digests.get(outlier).cloned().unwrap_or_default();
                cordon_actions.push(BuilderCordonAction {
                    host_id: outlier.clone(),
                    taint_reason: format!(
                        "reproducibility_equivocation:derivation={}",
                        request.derivation_id
                    ),
                    fence_epoch: request.fence_epoch,
                    cordoned: true,
                    observed_output_blake3: observed,
                    expected_output_blake3: majority_digest.clone(),
                });
            }

            let repro_diff = build_repro_diff(
                &request.derivation_id,
                majority_digest.clone(),
                &host_digests,
            );

            let report = RemediationFailureReport {
                repository: request.repository.clone(),
                branch: request.branch.clone(),
                revision: request.commit_sha.as_str().to_owned(),
                candidate_id: request.candidate_id.clone(),
                source: FailureSource::CheckGate {
                    gate_name: format!("reproducibility_equivocation:{}", request.derivation_id),
                },
                error_summary: format!(
                    "equivocation detected across {} builders; cordoned {:?}",
                    host_digests.len(),
                    outliers
                ),
                log_tail: format!(
                    "repro_diff={} digest={}",
                    repro_diff.repro_diff_ref, repro_diff.diff_digest_blake3
                ),
                eval_warnings: Vec::new(),
                reported_ms: request.now_ms,
            };
            let remediation_decision = plan_remediation(
                remediation_policy,
                &report,
                remediation_history,
                request.now_ms,
            )
            .map_err(|diag| AutonomousFactoryError::Remediation(diag.message))?;

            Ok(CanaryGateDecision::EquivocationCordoned {
                verdict: FactoryReproducibilityVerdict::EquivocationDetected,
                cordoned_builders: cordon_actions,
                repro_diff,
                remediation_decision,
            })
        }
        AttestationEval::Blocked { verdict, reason } => {
            Ok(CanaryGateDecision::BlockedFailClosed { verdict, reason })
        }
    }
}

/// Drive a running [`CanaryRolloutMachine`] with an `onix-watchdog` probe under
/// monotonic `fence_epoch`, returning the emitted [`RolloutCommand`]s and
/// updated [`RolloutState`].
///
/// # Errors
/// Returns [`RolloutError`] if the fence is stale or transition is invalid.
pub fn advance_canary_with_watchdog_probe(
    machine: &mut CanaryRolloutMachine,
    event_fence: u64,
    wave_idx: usize,
    probe: WatchdogHealthProbe,
    policy: Option<WatchdogGatePolicy>,
) -> Result<(Vec<RolloutCommand>, RolloutState), RolloutError> {
    let commands = machine.handle_event(RolloutEvent::WatchdogProbeReported {
        event_fence,
        wave_idx,
        probe,
        policy,
    })?;
    Ok((commands, machine.state().clone()))
}

enum AttestationEval {
    Verified {
        output_blake3: String,
        nar_sha256: String,
    },
    Equivocation {
        majority_digest: Option<String>,
        host_digests: BTreeMap<String, String>,
        outliers: Vec<String>,
    },
    Blocked {
        verdict: FactoryReproducibilityVerdict,
        reason: String,
    },
}

fn evaluate_attestations(
    expected_derivation_id: &str,
    attestations: &[BuilderAttestationEvidence],
) -> AttestationEval {
    if expected_derivation_id.trim().is_empty() {
        return AttestationEval::Blocked {
            verdict: FactoryReproducibilityVerdict::InvalidDigest,
            reason: "expected derivation_id is empty".to_string(),
        };
    }

    for att in attestations {
        if att.host_id.trim().is_empty() || att.host_id != att.host_id.trim() {
            return AttestationEval::Blocked {
                verdict: FactoryReproducibilityVerdict::InvalidDigest,
                reason: "attestation has empty or untrimmed host_id".to_string(),
            };
        }
        if att.derivation_id != expected_derivation_id {
            return AttestationEval::Blocked {
                verdict: FactoryReproducibilityVerdict::InvalidDigest,
                reason: format!(
                    "host `{}` attested derivation `{}` instead of `{expected_derivation_id}`",
                    att.host_id, att.derivation_id
                ),
            };
        }
        if !kiln_types::is_hex64(&att.output_blake3) || !kiln_types::is_hex64(&att.nar_sha256) {
            return AttestationEval::Blocked {
                verdict: FactoryReproducibilityVerdict::InvalidDigest,
                reason: format!("host `{}` reported malformed digest", att.host_id),
            };
        }
        if att.receipt_id.trim().is_empty() {
            return AttestationEval::Blocked {
                verdict: FactoryReproducibilityVerdict::InvalidDigest,
                reason: format!("host `{}` reported empty receipt_id", att.host_id),
            };
        }
    }

    let Some(first) = attestations.first() else {
        return AttestationEval::Blocked {
            verdict: FactoryReproducibilityVerdict::SingleHostOnly,
            reason: "no host build attestations provided".to_string(),
        };
    };
    if attestations.len() == 1 {
        return AttestationEval::Blocked {
            verdict: FactoryReproducibilityVerdict::SingleHostOnly,
            reason: format!(
                "only one attestation from host `{}` is available",
                first.host_id
            ),
        };
    }

    let mut host_digests: BTreeMap<String, String> = BTreeMap::new();
    let mut distinct_pairs: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut digest_hosts: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for att in attestations {
        distinct_pairs.insert((att.output_blake3.as_str(), att.nar_sha256.as_str()));
        host_digests.insert(att.host_id.clone(), att.output_blake3.clone());
    }

    if host_digests.len() < 2 {
        return AttestationEval::Blocked {
            verdict: FactoryReproducibilityVerdict::SameHostRejected,
            reason: format!(
                "all {} attestations originated from the same host `{}`",
                attestations.len(),
                first.host_id
            ),
        };
    }

    if distinct_pairs.len() > 1 {
        for (host, digest) in &host_digests {
            digest_hosts
                .entry(digest.clone())
                .or_default()
                .push(host.clone());
        }
        let max_count = digest_hosts.values().map(Vec::len).max().unwrap_or(0);
        let majority_candidates: Vec<&String> = digest_hosts
            .iter()
            .filter(|(_, hosts)| hosts.len() == max_count && hosts.len() > 1)
            .map(|(digest, _)| digest)
            .collect();

        let (majority_digest, mut outliers) = if majority_candidates.len() == 1 {
            let maj = majority_candidates.first().map(|d| (*d).clone());
            let outlier_hosts: Vec<String> = host_digests
                .iter()
                .filter(|(_, d)| Some(*d) != maj.as_ref())
                .map(|(h, _)| h.clone())
                .collect();
            (maj, outlier_hosts)
        } else {
            // No strict majority (e.g., 1-vs-1 split): cordon all disagreeing hosts fail-closed.
            let all_hosts: Vec<String> = host_digests.keys().cloned().collect();
            (None, all_hosts)
        };
        outliers.sort();
        return AttestationEval::Equivocation {
            majority_digest,
            host_digests,
            outliers,
        };
    }

    AttestationEval::Verified {
        output_blake3: first.output_blake3.clone(),
        nar_sha256: first.nar_sha256.clone(),
    }
}

fn build_pruned_waves(waves: &[CanaryWaveInput]) -> (Vec<RolloutWave>, Vec<String>) {
    let mut kept_waves = Vec::new();
    let mut pruned_hosts = Vec::new();
    for wave in waves {
        let mut active_targets = Vec::new();
        for host_status in &wave.hosts {
            if host_status.is_early_cutoff_noop() {
                pruned_hosts.push(host_status.host.clone());
            } else {
                active_targets.push(RolloutHostTarget {
                    host: host_status.host.clone(),
                    previous_generation: host_status.previous_generation.clone(),
                });
            }
        }
        if !active_targets.is_empty() {
            kept_waves.push(RolloutWave {
                name: wave.name.clone(),
                hosts: active_targets,
                required_health_gates: HealthGate::standard_fleet_gates(),
                watchdog_timeout_ms: wave.watchdog_timeout_ms,
            });
        }
    }
    (kept_waves, pruned_hosts)
}

fn build_repro_diff(
    derivation_id: &str,
    majority_output_blake3: Option<String>,
    host_digests: &BTreeMap<String, String>,
) -> ReproDiffDiagnostic {
    let mut hasher = blake3::Hasher::new();
    hasher.update(REPRO_DIFF_DOMAIN);
    hasher.update(derivation_id.as_bytes());
    hasher.update(&[0]);
    for (host, digest) in host_digests {
        hasher.update(host.as_bytes());
        hasher.update(b"=");
        hasher.update(digest.as_bytes());
        hasher.update(&[0]);
    }
    let diff_digest_blake3 = hasher.finalize().to_hex().to_string();
    let short = diff_digest_blake3.get(..16).unwrap_or(&diff_digest_blake3);
    let repro_diff_ref = format!("repro-diff://{derivation_id}/{short}");
    ReproDiffDiagnostic {
        derivation_id: derivation_id.to_string(),
        diff_digest_blake3,
        majority_output_blake3,
        divergent_hosts: host_digests.clone(),
        repro_diff_ref,
    }
}

// ============================================================================
// 3. Multi-Forge Zero-Drift Admission (GitHub / Radicle / Tangled / Patchgate)
// ============================================================================

/// Source forge unified behind the autonomous factory zero-drift admission gate.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    GitHub,
    RadicleCob,
    Tangled,
    Patchgate,
}

impl ForgeKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GitHub => "github",
            Self::RadicleCob => "radicle_cob",
            Self::Tangled => "tangled",
            Self::Patchgate => "patchgate",
        }
    }
}

/// Incoming patch/change metadata from any forge for zero-drift screening.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MultiForgeSubmission {
    pub forge: ForgeKind,
    pub repository: String,
    pub change_ref: String,
    pub commit_sha: GitRevision,
    pub author: String,
    pub summary: String,
    pub vein_equiv_passed: bool,
    pub octet_seams_passed: bool,
    pub kamacite_valid: bool,
    pub cairn_drift_clean: bool,
}

/// Sealed admission receipt proving secret-screen compliance and zero drift
/// across `vein`, `octet`, `kamacite`, and `cairn`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ZeroDriftAdmissionReceipt {
    pub schema: String,
    pub forge: ForgeKind,
    pub repository: String,
    pub change_ref: String,
    pub commit_sha: GitRevision,
    pub receipt_digest_blake3: String,
}

/// Fail-closed rejection from the unified multi-forge zero-drift gate.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum MultiForgeGateRejection {
    InvalidField { field: &'static str },
    SecretLeakDetected { field: &'static str },
    DriftGateFailed { gate: &'static str },
}

/// Admit a multi-forge submission through secret screening and all four
/// zero-drift checks (`vein` + `octet` + `kamacite` + `cairn`).
///
/// # Errors
/// Returns [`MultiForgeGateRejection`] on malformed fields, secret leaks, or
/// any failing zero-drift check.
pub fn admit_multiforge_zero_drift(
    submission: &MultiForgeSubmission,
) -> Result<ZeroDriftAdmissionReceipt, MultiForgeGateRejection> {
    for (field, value) in [
        ("repository", submission.repository.as_str()),
        ("change_ref", submission.change_ref.as_str()),
        ("commit_sha", submission.commit_sha.as_str()),
        ("author", submission.author.as_str()),
        ("summary", submission.summary.as_str()),
    ] {
        if value.trim().is_empty() || value.chars().any(|c| c.is_control() && c != '\n') {
            return Err(MultiForgeGateRejection::InvalidField { field });
        }
        if contains_secret_pattern(value) {
            return Err(MultiForgeGateRejection::SecretLeakDetected { field });
        }
    }

    if !submission.vein_equiv_passed {
        return Err(MultiForgeGateRejection::DriftGateFailed { gate: "vein_equiv" });
    }
    if !submission.octet_seams_passed {
        return Err(MultiForgeGateRejection::DriftGateFailed {
            gate: "octet_seams",
        });
    }
    if !submission.kamacite_valid {
        return Err(MultiForgeGateRejection::DriftGateFailed { gate: "kamacite" });
    }
    if !submission.cairn_drift_clean {
        return Err(MultiForgeGateRejection::DriftGateFailed {
            gate: "cairn_drift",
        });
    }

    let mut hasher = blake3::Hasher::new();
    hasher.update(ZERO_DRIFT_RECEIPT_DOMAIN);
    for part in [
        AUTONOMOUS_FACTORY_SCHEMA,
        submission.forge.as_str(),
        submission.repository.as_str(),
        submission.change_ref.as_str(),
        submission.commit_sha.as_str(),
        submission.author.as_str(),
    ] {
        hasher.update(&(part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let receipt_digest_blake3 = hasher.finalize().to_hex().to_string();

    Ok(ZeroDriftAdmissionReceipt {
        schema: AUTONOMOUS_FACTORY_SCHEMA.to_string(),
        forge: submission.forge,
        repository: submission.repository.clone(),
        change_ref: submission.change_ref.clone(),
        commit_sha: submission.commit_sha.clone(),
        receipt_digest_blake3,
    })
}

/// Fail-closed detector for secret/credential patterns in submissions and logs.
#[must_use]
pub fn contains_secret_pattern(text: &str) -> bool {
    const MARKERS: [&str; 17] = [
        "-----BEGIN ",
        "PRIVATE KEY-----",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "AKIA",
        "ASIA",
        "sk-ant-",
        "sk-proj-",
        "xoxb-",
        "xoxp-",
        "AIza",
        "glpat-",
        "Bearer ",
    ];
    if MARKERS.iter().any(|marker| text.contains(marker)) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    for key in [
        "password=",
        "passwd=",
        "secret=",
        "api_key=",
        "apikey=",
        "access_token=",
        "auth_token=",
        "private_key=",
        "authorization: basic ",
        "authorization: bearer ",
    ] {
        if lower.contains(key) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_fleet_core::speculative_build::AffectedHost;

    fn hex64(ch: char) -> String {
        ch.to_string().repeat(64)
    }

    fn fleet_builders() -> Vec<BuilderNode> {
        vec![
            BuilderNode {
                machine: "aspen1".to_string(),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 4,
                iroh_endpoint_id: "iroh-aspen1".to_string(),
            },
            BuilderNode {
                machine: "aspen2".to_string(),
                arch: TargetArch::X86_64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 4,
                iroh_endpoint_id: "iroh-aspen2".to_string(),
            },
            BuilderNode {
                machine: "britton-mac-pro".to_string(),
                arch: TargetArch::Aarch64Linux,
                healthy: true,
                paused: false,
                active_slots: 0,
                max_slots: 2,
                iroh_endpoint_id: "iroh-mac-pro".to_string(),
            },
        ]
    }

    fn test_rev(value: &str) -> GitRevision {
        GitRevision::parse(value).unwrap_or_else(|err| unreachable!("{err}"))
    }

    fn sample_canary_request() -> CanaryGateRequest {
        CanaryGateRequest {
            rollout_id: "rollout-w8-001".to_string(),
            repository: "onixcomputer/onix-core".to_string(),
            branch: "main".to_string(),
            commit_sha: test_rev("abc123def456"),
            candidate_id: "cand-w8-1".to_string(),
            derivation_id: "drv-kiln-fleet".to_string(),
            fence_epoch: 10,
            now_ms: 1_000_000,
            waves: vec![
                CanaryWaveInput {
                    name: "wave-0-canary".to_string(),
                    hosts: vec![EarlyCutoffHostStatus {
                        host: "aspen2".to_string(),
                        previous_generation: "gen-41".to_string(),
                        active_closure_digest: hex64('1'),
                        target_closure_digest: hex64('2'),
                    }],
                    watchdog_timeout_ms: 120_000,
                },
                CanaryWaveInput {
                    name: "wave-1-core".to_string(),
                    hosts: vec![EarlyCutoffHostStatus {
                        host: "aspen1".to_string(),
                        previous_generation: "gen-41".to_string(),
                        // Early-cutoff no-op: already at target closure!
                        active_closure_digest: hex64('2'),
                        target_closure_digest: hex64('2'),
                    }],
                    watchdog_timeout_ms: 120_000,
                },
                CanaryWaveInput {
                    name: "wave-2-arm".to_string(),
                    hosts: vec![EarlyCutoffHostStatus {
                        host: "britton-mac-pro".to_string(),
                        previous_generation: "gen-19".to_string(),
                        active_closure_digest: hex64('3'),
                        target_closure_digest: hex64('4'),
                    }],
                    watchdog_timeout_ms: 120_000,
                },
            ],
        }
    }

    #[test]
    fn speculative_multiarch_admits_x86_and_aarch64_and_excludes_cordoned_builders()
    -> Result<(), String> {
        let request = FloatingTipSpeculationRequest {
            commit_event: CommitEvent {
                repo: "onixcomputer/onix-core".to_string(),
                change_id: "kvwllrqv".to_string(),
                commit_sha: test_rev("deadbeef01234567"),
                affected_hosts: vec![
                    AffectedHost {
                        host: "aspen2".to_string(),
                        target_arch: TargetArch::X86_64Linux,
                        priority: 100,
                        cas_publish_target: None,
                    },
                    AffectedHost {
                        host: "britton-mac-pro".to_string(),
                        target_arch: TargetArch::Aarch64Linux,
                        priority: 90,
                        cas_publish_target: None,
                    },
                ],
            },
            floating_tip: Some("jj/floating/main".to_string()),
            default_cas_publish_target: "iroh-cas://fleet-fastcdc".to_string(),
            admission_mode: SpeculativeAdmissionMode::AdmitToFleetWork,
        };

        let mut cordoned = BTreeSet::from(["aspen2".to_string()]);
        let mut admitted_keys = BTreeSet::new();
        let receipt = plan_and_admit_speculative_multiarch(
            &request,
            &fleet_builders(),
            &cordoned,
            &[],
            &mut admitted_keys,
        )
        .map_err(|e| e.to_string())?;

        assert!(receipt.x86_64_scheduled);
        assert!(receipt.aarch64_scheduled);
        assert_eq!(receipt.admitted_ticket_count, 2);
        assert_eq!(receipt.dedup_skipped_count, 0);
        assert_eq!(receipt.excluded_cordoned_builders, vec!["aspen2"]);
        // x86_64 work routed to healthy aspen1 instead of cordoned aspen2!
        assert!(
            receipt
                .plan
                .jobs
                .iter()
                .all(|job| job.assigned_builder != "aspen2")
        );

        // Second tick on identical floating tip deduplicates cleanly.
        let repeat = plan_and_admit_speculative_multiarch(
            &request,
            &fleet_builders(),
            &cordoned,
            &[],
            &mut admitted_keys,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(repeat.admitted_ticket_count, 0);
        assert_eq!(repeat.dedup_skipped_count, 2);
        cordoned.clear();
        Ok(())
    }

    #[test]
    fn equivocation_auto_cordons_outlier_and_never_enters_canary_rollout() -> Result<(), String> {
        let req = sample_canary_request();
        let policy = RemediationPolicy::default();
        let mut cordoned = BTreeSet::new();

        // 2 hosts agree on 'a', 1 outlier host 'aspen3' reports 'b'.
        let equivocating = vec![
            BuilderAttestationEvidence {
                host_id: "aspen1".to_string(),
                arch: TargetArch::X86_64Linux,
                derivation_id: req.derivation_id.clone(),
                output_blake3: hex64('a'),
                nar_sha256: hex64('1'),
                receipt_id: "rcpt-1".to_string(),
            },
            BuilderAttestationEvidence {
                host_id: "aspen2".to_string(),
                arch: TargetArch::X86_64Linux,
                derivation_id: req.derivation_id.clone(),
                output_blake3: hex64('a'),
                nar_sha256: hex64('1'),
                receipt_id: "rcpt-2".to_string(),
            },
            BuilderAttestationEvidence {
                host_id: "aspen3".to_string(),
                arch: TargetArch::X86_64Linux,
                derivation_id: req.derivation_id.clone(),
                output_blake3: hex64('b'),
                nar_sha256: hex64('2'),
                receipt_id: "rcpt-3".to_string(),
            },
        ];

        let decision = evaluate_reproducibility_and_admit_canary(
            &req,
            &equivocating,
            &mut cordoned,
            &policy,
            &[],
        )
        .map_err(|e| e.to_string())?;

        match decision {
            CanaryGateDecision::EquivocationCordoned {
                verdict,
                cordoned_builders,
                repro_diff,
                remediation_decision,
            } => {
                assert_eq!(verdict, FactoryReproducibilityVerdict::EquivocationDetected);
                assert!(!verdict.permits_canary_rollout());
                assert_eq!(cordoned_builders.len(), 1);
                assert_eq!(
                    cordoned_builders.first().map(|c| c.host_id.as_str()),
                    Some("aspen3")
                );
                assert!(cordoned.contains("aspen3"));
                assert_eq!(repro_diff.majority_output_blake3, Some(hex64('a')));
                assert!(matches!(
                    remediation_decision,
                    RemediationDecision::EnqueueRepairWork(_)
                ));
            }
            other => return Err(format!("expected EquivocationCordoned, got {other:?}")),
        }

        // SingleHostOnly, SameHostRejected, and InvalidDigest all fail closed.
        let single_host = equivocating
            .first()
            .cloned()
            .into_iter()
            .collect::<Vec<_>>();
        let dec_single = evaluate_reproducibility_and_admit_canary(
            &req,
            &single_host,
            &mut cordoned,
            &policy,
            &[],
        )
        .map_err(|e| e.to_string())?;
        assert!(matches!(
            dec_single,
            CanaryGateDecision::BlockedFailClosed {
                verdict: FactoryReproducibilityVerdict::SingleHostOnly,
                ..
            }
        ));

        let same_host = vec![
            equivocating
                .first()
                .cloned()
                .unwrap_or_else(|| unreachable!()),
            equivocating
                .first()
                .cloned()
                .unwrap_or_else(|| unreachable!()),
        ];
        let dec_same = evaluate_reproducibility_and_admit_canary(
            &req,
            &same_host,
            &mut cordoned,
            &policy,
            &[],
        )
        .map_err(|e| e.to_string())?;
        assert!(matches!(
            dec_same,
            CanaryGateDecision::BlockedFailClosed {
                verdict: FactoryReproducibilityVerdict::SameHostRejected,
                ..
            }
        ));

        let mut bad_digest = equivocating;
        if let Some(first) = bad_digest.first_mut() {
            first.output_blake3 = "not-hex".to_string();
        }
        let dec_invalid = evaluate_reproducibility_and_admit_canary(
            &req,
            &bad_digest,
            &mut cordoned,
            &policy,
            &[],
        )
        .map_err(|e| e.to_string())?;
        assert!(matches!(
            dec_invalid,
            CanaryGateDecision::BlockedFailClosed {
                verdict: FactoryReproducibilityVerdict::InvalidDigest,
                ..
            }
        ));
        Ok(())
    }

    #[test]
    fn verified_bit_for_bit_prunes_early_cutoff_and_drives_4_gate_canary_rollout()
    -> Result<(), String> {
        let req = sample_canary_request();
        let policy = RemediationPolicy::default();
        let mut cordoned = BTreeSet::new();

        let verified = vec![
            BuilderAttestationEvidence {
                host_id: "aspen1".to_string(),
                arch: TargetArch::X86_64Linux,
                derivation_id: req.derivation_id.clone(),
                output_blake3: hex64('a'),
                nar_sha256: hex64('9'),
                receipt_id: "rcpt-1".to_string(),
            },
            BuilderAttestationEvidence {
                host_id: "aspen2".to_string(),
                arch: TargetArch::X86_64Linux,
                derivation_id: req.derivation_id.clone(),
                output_blake3: hex64('a'),
                nar_sha256: hex64('9'),
                receipt_id: "rcpt-2".to_string(),
            },
        ];

        let decision =
            evaluate_reproducibility_and_admit_canary(&req, &verified, &mut cordoned, &policy, &[])
                .map_err(|e| e.to_string())?;

        let (mut machine, pruned) = match decision {
            CanaryGateDecision::AdmittedToCanary {
                verdict,
                machine,
                pruned_noop_hosts,
                ..
            } => {
                assert_eq!(verdict, FactoryReproducibilityVerdict::VerifiedBitForBit);
                (machine, pruned_noop_hosts)
            }
            other => return Err(format!("expected AdmittedToCanary, got {other:?}")),
        };

        // aspen1 was pruned as an early-cutoff no-op; wave-0 (aspen2) and wave-2 (britton-mac-pro) remain.
        assert_eq!(pruned, vec!["aspen1"]);
        assert_eq!(machine.plan.waves.len(), 2);
        assert_eq!(
            machine
                .plan
                .waves
                .first()
                .map(|w| w.required_health_gates.len()),
            Some(4)
        );

        // Start -> FenceAcquired -> Deploy aspen2 -> Watchdog healthy probe -> Advance!
        machine
            .handle_event(RolloutEvent::Start { event_fence: 10 })
            .map_err(|e| e.to_string())?;
        machine
            .handle_event(RolloutEvent::FenceAcquired { event_fence: 10 })
            .map_err(|e| e.to_string())?;
        machine
            .handle_event(RolloutEvent::HostDeploySucceeded {
                event_fence: 11,
                wave_idx: 0,
                host: "aspen2".to_string(),
            })
            .map_err(|e| e.to_string())?;

        let probe = WatchdogHealthProbe {
            host: "aspen2".to_string(),
            systemd_units_active: true,
            failed_units: Vec::new(),
            creds_agent_healthy: true,
            vault_unsealed: true,
            tailscale_reachable: true,
            generation_digest: Some(hex64('2')),
            expected_generation_digest: Some(hex64('2')),
            probe_age_secs: 5,
            max_probe_age_secs: Some(60),
            retry_attempt: 0,
        };
        let (_cmds, state) = advance_canary_with_watchdog_probe(&mut machine, 11, 0, probe, None)
            .map_err(|e| e.to_string())?;
        assert_eq!(state, RolloutState::Advancing { completed_wave: 0 });

        // Stale fence is rejected fail-closed.
        assert!(matches!(
            machine.handle_event(RolloutEvent::AdvanceWave { event_fence: 10 }),
            Err(RolloutError::StaleFence {
                expected_min: 11,
                observed: 10,
            })
        ));
        Ok(())
    }

    #[test]
    fn multiforge_zero_drift_gate_unifies_all_forges_and_blocks_secrets_and_drift() {
        for forge in [
            ForgeKind::GitHub,
            ForgeKind::RadicleCob,
            ForgeKind::Tangled,
            ForgeKind::Patchgate,
        ] {
            let clean = MultiForgeSubmission {
                forge,
                repository: "OnixResearch/kiln".to_string(),
                change_ref: "chg-1".to_string(),
                commit_sha: test_rev("deadbeef"),
                author: "brittonr".to_string(),
                summary: "clean zero-drift submission".to_string(),
                vein_equiv_passed: true,
                octet_seams_passed: true,
                kamacite_valid: true,
                cairn_drift_clean: true,
            };
            let receipt =
                admit_multiforge_zero_drift(&clean).unwrap_or_else(|e| unreachable!("{e:?}"));
            assert_eq!(receipt.forge, forge);
            assert_eq!(receipt.receipt_digest_blake3.len(), 64);
        }

        let leaked = MultiForgeSubmission {
            forge: ForgeKind::RadicleCob,
            repository: "OnixResearch/kiln".to_string(),
            change_ref: "chg-2".to_string(),
            commit_sha: test_rev("deadbeef"),
            author: "brittonr".to_string(),
            summary: "debug api_key=supersecret".to_string(),
            vein_equiv_passed: true,
            octet_seams_passed: true,
            kamacite_valid: true,
            cairn_drift_clean: true,
        };
        assert_eq!(
            admit_multiforge_zero_drift(&leaked),
            Err(MultiForgeGateRejection::SecretLeakDetected { field: "summary" })
        );

        let drifted = MultiForgeSubmission {
            forge: ForgeKind::Tangled,
            repository: "OnixResearch/kiln".to_string(),
            change_ref: "chg-3".to_string(),
            commit_sha: test_rev("deadbeef"),
            author: "brittonr".to_string(),
            summary: "weaker seam drift".to_string(),
            vein_equiv_passed: true,
            octet_seams_passed: false,
            kamacite_valid: true,
            cairn_drift_clean: true,
        };
        assert_eq!(
            admit_multiforge_zero_drift(&drifted),
            Err(MultiForgeGateRejection::DriftGateFailed {
                gate: "octet_seams"
            })
        );
    }
}
