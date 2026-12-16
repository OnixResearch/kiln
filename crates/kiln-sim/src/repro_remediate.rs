//! Deterministic `REPRO_SEED` failure-trace capture, dual-run replay verifier,
//! and secret-screened `remediate-apply` repair derivation contract for Wave 8.
//!
//! Covers all three production control-plane anomaly classes:
//! 1. Failed verification checks (`ProductionAnomaly::FailedCheck`)
//! 2. Canary rollout aborts (`ProductionAnomaly::CanaryAbort` with
//!    [`kiln_fleet_core::canary_rollout::RolloutState::AbortedAndRolledBack`])
//! 3. Dual-host reproducibility equivocation (`ProductionAnomaly::EquivocationEvent`)
//!
//! Safety invariants:
//! - Every receipt, trace, failure report, and repair derivation prompt is
//!   screened against secret patterns fail-closed before emission (and never
//!   echoes the leaked secret value).
//! - Every captured anomaly is replayed twice through [`replay_failure_trace`]
//!   proving byte-for-byte deterministic `REPRO_SEED` reproduction before a
//!   `remediate-apply` repair derivation contract may be built.

use std::fmt;

use kiln_fleet_core::canary_rollout::RolloutState;
use kiln_fleet_core::remediation::{
    FailureSource, RemediationAttemptRecord, RemediationDecision, RemediationFailureReport,
    RemediationPolicy, RemediationWorkPlan, compute_failure_fingerprint, plan_remediation,
};
use serde::{Deserialize, Serialize};

use crate::failure_trace::{
    FAILURE_TRACE_SCHEMA_V1, FailureEvent, FailureEventKind, FailureReplayOutcome, FailureTrace,
    FailureTraceError, KickbackReason, derive_replay_seed, replay_failure_trace,
};
use crate::rng::{REPRO_SEED_ENV, ReproSeed};

/// Versioned schema identifier for `REPRO_SEED` remediation contracts.
pub const REPRO_REMEDIATE_SCHEMA_V1: &str = "kiln.sim.repro-remediate.v1";

const RECEIPT_DOMAIN: &[u8] = b"kiln.sim.repro-trace-receipt.v1\0";
const CONTRACT_DOMAIN: &[u8] = b"kiln.sim.remediate-apply-contract.v1\0";

/// Structured secret-screen finding (never contains the offending secret value).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SecretScreenFinding {
    pub field: String,
    pub rule: String,
}

/// Fail-closed error returned by `REPRO_SEED` capture, replay, or remediation planning.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReproRemediateError {
    /// A secret or credential pattern was detected in a trace, receipt, or prompt.
    SecretLeakDetected(SecretScreenFinding),
    /// Canary abort anomaly was not in `RolloutState::AbortedAndRolledBack`.
    NotAbortedAndRolledBack { observed_state: String },
    /// Underlying failure-trace validation or replay failure.
    Trace(FailureTraceError),
    /// Double-replay verification disagreed on seed or replay digest.
    NonDeterministicReplay {
        first_digest: String,
        second_digest: String,
    },
    /// Supplied captured trace was not verified or did not match its `REPRO_SEED`.
    UnverifiedReplay { detail: String },
    /// Remediation policy/planning rejected inputs.
    RemediationPlanning { detail: String },
}

impl fmt::Display for ReproRemediateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SecretLeakDetected(finding) => write!(
                f,
                "secret-screen refused field `{}` (rule `{}`)",
                finding.field, finding.rule
            ),
            Self::NotAbortedAndRolledBack { observed_state } => write!(
                f,
                "canary abort anomaly requires AbortedAndRolledBack state, got `{observed_state}`"
            ),
            Self::Trace(err) => write!(f, "failure trace error: {err}"),
            Self::NonDeterministicReplay {
                first_digest,
                second_digest,
            } => write!(
                f,
                "non-deterministic REPRO_SEED replay: `{first_digest}` != `{second_digest}`"
            ),
            Self::UnverifiedReplay { detail } => {
                write!(f, "captured replay is unverified: {detail}")
            }
            Self::RemediationPlanning { detail } => {
                write!(f, "remediation planning failed: {detail}")
            }
        }
    }
}

impl std::error::Error for ReproRemediateError {}

impl From<FailureTraceError> for ReproRemediateError {
    fn from(err: FailureTraceError) -> Self {
        Self::Trace(err)
    }
}

/// Production control-plane anomaly requiring deterministic `REPRO_SEED` replay
/// and secret-screened `remediate-apply` repair derivation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProductionAnomaly {
    FailedCheck {
        repository: String,
        branch: String,
        revision: String,
        candidate_id: String,
        host: String,
        gate_name: String,
        error_summary: String,
        log_tail: String,
        occurred_at_ms: u64,
    },
    CanaryAbort {
        repository: String,
        branch: String,
        revision: String,
        candidate_id: String,
        rollout_id: String,
        state: RolloutState,
        fence_epoch: u64,
        occurred_at_ms: u64,
    },
    EquivocationEvent {
        repository: String,
        branch: String,
        revision: String,
        candidate_id: String,
        derivation_id: String,
        outlier_host: String,
        peer_host: String,
        outlier_digest: String,
        expected_digest: String,
        fence_epoch: u64,
        occurred_at_ms: u64,
    },
}

/// Captured, secret-screened, and double-replayed deterministic `REPRO_SEED`
/// trace artifact.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapturedReproTrace {
    pub schema: String,
    pub repro_seed_env: String,
    pub repro_seed: ReproSeed,
    pub trace: FailureTrace,
    pub replay_outcome: FailureReplayOutcome,
    pub replay_verified: bool,
    pub receipt_digest_hex: String,
}

/// Secret-screened `remediate-apply` repair derivation contract emitted only
/// after deterministic `REPRO_SEED` replay succeeds.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemediationApplyContract {
    pub schema: String,
    pub repro_seed: u64,
    pub trace_digest_hex: String,
    pub replay_digest_hex: String,
    pub fingerprint: String,
    pub work_plan: RemediationWorkPlan,
    pub derivation_prompt: String,
    pub contract_digest_hex: String,
}

/// Outcome of `remediate-apply` contract generation under [`RemediationPolicy`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum RemediationApplyOutcome {
    Apply(Box<RemediationApplyContract>),
    Disabled,
    BranchNotEligible {
        branch: String,
    },
    SkipActiveDuplicate {
        fingerprint: String,
        active_candidate_id: String,
    },
    DeferCooldown {
        fingerprint: String,
        retry_after_ms: u64,
    },
    EscalateOperator {
        fingerprint: String,
        attempts_exhausted: u32,
        reason: String,
    },
}

/// Screen a single text field for disallowed secret/credential patterns.
///
/// # Errors
/// Returns [`SecretScreenFinding`] identifying the field and matched rule name
/// (never echoing the raw secret text).
pub fn screen_text_for_secrets(field: &str, text: &str) -> Result<(), SecretScreenFinding> {
    const LITERAL_RULES: [(&str, &str); 17] = [
        ("-----BEGIN ", "pem_header"),
        ("PRIVATE KEY-----", "pem_private_key"),
        ("ghp_", "github_pat_classic"),
        ("gho_", "github_oauth_token"),
        ("ghu_", "github_user_token"),
        ("ghs_", "github_server_token"),
        ("ghr_", "github_refresh_token"),
        ("github_pat_", "github_fine_grained_pat"),
        ("AKIA", "aws_access_key"),
        ("ASIA", "aws_sts_key"),
        ("sk-ant-", "anthropic_api_key"),
        ("sk-proj-", "openai_project_key"),
        ("xoxb-", "slack_bot_token"),
        ("xoxp-", "slack_user_token"),
        ("AIza", "google_api_key"),
        ("glpat-", "gitlab_pat"),
        ("Bearer ", "bearer_auth_token"),
    ];
    for (marker, rule) in LITERAL_RULES {
        if text.contains(marker) {
            return Err(SecretScreenFinding {
                field: field.to_string(),
                rule: rule.to_string(),
            });
        }
    }
    let lower = text.to_ascii_lowercase();
    const KEY_RULES: [(&str, &str); 10] = [
        ("password=", "inline_password"),
        ("passwd=", "inline_passwd"),
        ("secret=", "inline_secret"),
        ("api_key=", "inline_api_key"),
        ("apikey=", "inline_apikey"),
        ("access_token=", "inline_access_token"),
        ("auth_token=", "inline_auth_token"),
        ("private_key=", "inline_private_key"),
        ("authorization: basic ", "basic_auth_header"),
        ("authorization: bearer ", "bearer_auth_header"),
    ];
    for (marker, rule) in KEY_RULES {
        if lower.contains(marker) {
            return Err(SecretScreenFinding {
                field: field.to_string(),
                rule: rule.to_string(),
            });
        }
    }
    Ok(())
}

/// Capture a [`ProductionAnomaly`] into a bounded [`FailureTrace`], screen every
/// field for secrets fail-closed, derive its deterministic `REPRO_SEED`, and
/// verify deterministic reproduction via two independent `kiln-sim` replays.
///
/// # Errors
/// Returns [`ReproRemediateError`] if any secret pattern is present, the canary
/// state is not `AbortedAndRolledBack`, trace validation fails, or replay fails.
pub fn capture_and_verify_repro_trace(
    anomaly: &ProductionAnomaly,
    fleet_hosts: &[String],
) -> Result<CapturedReproTrace, ReproRemediateError> {
    screen_anomaly(anomaly)?;
    for host in fleet_hosts {
        screen_text_for_secrets("fleet_hosts[]", host)
            .map_err(ReproRemediateError::SecretLeakDetected)?;
    }

    let trace = build_failure_trace(anomaly, fleet_hosts)?;
    let first_outcome = replay_failure_trace(&trace)?;
    let second_outcome = replay_failure_trace(&trace)?;
    if first_outcome != second_outcome {
        return Err(ReproRemediateError::NonDeterministicReplay {
            first_digest: first_outcome.replay_digest_hex,
            second_digest: second_outcome.replay_digest_hex,
        });
    }

    let repro_seed = ReproSeed::new(first_outcome.seed);
    let receipt_digest_hex = compute_receipt_digest(
        &trace.trace_id,
        repro_seed.as_u64(),
        &first_outcome.trace_digest_hex,
        &first_outcome.replay_digest_hex,
    );

    Ok(CapturedReproTrace {
        schema: REPRO_REMEDIATE_SCHEMA_V1.to_string(),
        repro_seed_env: REPRO_SEED_ENV.to_string(),
        repro_seed,
        trace,
        replay_outcome: first_outcome,
        replay_verified: true,
        receipt_digest_hex,
    })
}

/// Build a secret-screened `remediate-apply` repair derivation contract from a
/// verified [`CapturedReproTrace`] and [`ProductionAnomaly`].
///
/// Fails closed if `captured` is unverified, its `REPRO_SEED` disagrees with
/// `captured.trace`, or any field in the anomaly, trace, work plan, or rendered
/// repair derivation prompt contains a secret pattern.
///
/// # Errors
/// Returns [`ReproRemediateError`] on secret leaks, replay mismatch, or
/// remediation planning refusal.
pub fn build_remediate_apply_contract(
    captured: &CapturedReproTrace,
    anomaly: &ProductionAnomaly,
    policy: &RemediationPolicy,
    history: &[RemediationAttemptRecord],
    now_ms: u64,
) -> Result<RemediationApplyOutcome, ReproRemediateError> {
    screen_anomaly(anomaly)?;
    screen_text_for_secrets("captured.trace.trace_id", &captured.trace.trace_id)
        .map_err(ReproRemediateError::SecretLeakDetected)?;

    if !captured.replay_verified {
        return Err(ReproRemediateError::UnverifiedReplay {
            detail: "replay_verified flag is false".to_string(),
        });
    }
    let expected_seed = derive_replay_seed(&captured.trace)?;
    if captured.repro_seed.as_u64() != expected_seed
        || captured.replay_outcome.seed != expected_seed
    {
        return Err(ReproRemediateError::UnverifiedReplay {
            detail: format!(
                "captured REPRO_SEED {:#018x} does not match derived trace seed {expected_seed:#018x}",
                captured.repro_seed.as_u64()
            ),
        });
    }

    let report = anomaly_to_remediation_report(anomaly, captured)?;
    let fingerprint = compute_failure_fingerprint(&report)
        .map_err(|diag| ReproRemediateError::RemediationPlanning { detail: diag.message })?;
    let decision = plan_remediation(policy, &report, history, now_ms)
        .map_err(|diag| ReproRemediateError::RemediationPlanning { detail: diag.message })?;

    match decision {
        RemediationDecision::Disabled => Ok(RemediationApplyOutcome::Disabled),
        RemediationDecision::BranchNotEligible { branch } => {
            Ok(RemediationApplyOutcome::BranchNotEligible { branch })
        }
        RemediationDecision::SkipActiveDuplicate {
            fingerprint,
            active_candidate_id,
        } => Ok(RemediationApplyOutcome::SkipActiveDuplicate {
            fingerprint,
            active_candidate_id,
        }),
        RemediationDecision::DeferCooldown {
            fingerprint,
            retry_after_ms,
        } => Ok(RemediationApplyOutcome::DeferCooldown {
            fingerprint,
            retry_after_ms,
        }),
        RemediationDecision::EscalateOperator {
            fingerprint,
            attempts_exhausted,
            reason,
        } => {
            screen_text_for_secrets("escalation.reason", &reason)
                .map_err(ReproRemediateError::SecretLeakDetected)?;
            Ok(RemediationApplyOutcome::EscalateOperator {
                fingerprint,
                attempts_exhausted,
                reason,
            })
        }
        RemediationDecision::EnqueueRepairWork(work_plan) => {
            screen_text_for_secrets("work_plan.prompt_summary", &work_plan.prompt_summary)
                .map_err(ReproRemediateError::SecretLeakDetected)?;

            let derivation_prompt = format!(
                "remediate-apply REPRO_SEED={:#018x} trace_digest={} replay_digest={} fingerprint={} attempt={} repo={} rev={} summary={}",
                captured.repro_seed.as_u64(),
                captured.replay_outcome.trace_digest_hex,
                captured.replay_outcome.replay_digest_hex,
                fingerprint,
                work_plan.attempt_number,
                work_plan.repository,
                work_plan.revision,
                work_plan.prompt_summary
            );
            screen_text_for_secrets("derivation_prompt", &derivation_prompt)
                .map_err(ReproRemediateError::SecretLeakDetected)?;

            let contract_digest_hex = compute_contract_digest(
                captured.repro_seed.as_u64(),
                &captured.replay_outcome.trace_digest_hex,
                &captured.replay_outcome.replay_digest_hex,
                &fingerprint,
                &derivation_prompt,
            );

            Ok(RemediationApplyOutcome::Apply(Box::new(
                RemediationApplyContract {
                    schema: REPRO_REMEDIATE_SCHEMA_V1.to_string(),
                    repro_seed: captured.repro_seed.as_u64(),
                    trace_digest_hex: captured.replay_outcome.trace_digest_hex.clone(),
                    replay_digest_hex: captured.replay_outcome.replay_digest_hex.clone(),
                    fingerprint,
                    work_plan,
                    derivation_prompt,
                    contract_digest_hex,
                },
            )))
        }
    }
}

fn screen_anomaly(anomaly: &ProductionAnomaly) -> Result<(), ReproRemediateError> {
    let check = |field: &str, value: &str| {
        screen_text_for_secrets(field, value).map_err(ReproRemediateError::SecretLeakDetected)
    };
    match anomaly {
        ProductionAnomaly::FailedCheck {
            repository,
            branch,
            revision,
            candidate_id,
            host,
            gate_name,
            error_summary,
            log_tail,
            occurred_at_ms: _,
        } => {
            check("repository", repository)?;
            check("branch", branch)?;
            check("revision", revision)?;
            check("candidate_id", candidate_id)?;
            check("host", host)?;
            check("gate_name", gate_name)?;
            check("error_summary", error_summary)?;
            check("log_tail", log_tail)?;
        }
        ProductionAnomaly::CanaryAbort {
            repository,
            branch,
            revision,
            candidate_id,
            rollout_id,
            state,
            fence_epoch: _,
            occurred_at_ms: _,
        } => {
            check("repository", repository)?;
            check("branch", branch)?;
            check("revision", revision)?;
            check("candidate_id", candidate_id)?;
            check("rollout_id", rollout_id)?;
            match state {
                RolloutState::AbortedAndRolledBack {
                    failed_host,
                    reason,
                    ..
                } => {
                    check("canary.failed_host", failed_host)?;
                    check("canary.reason", reason)?;
                }
                other => {
                    return Err(ReproRemediateError::NotAbortedAndRolledBack {
                        observed_state: format!("{other:?}"),
                    });
                }
            }
        }
        ProductionAnomaly::EquivocationEvent {
            repository,
            branch,
            revision,
            candidate_id,
            derivation_id,
            outlier_host,
            peer_host,
            outlier_digest,
            expected_digest,
            fence_epoch: _,
            occurred_at_ms: _,
        } => {
            check("repository", repository)?;
            check("branch", branch)?;
            check("revision", revision)?;
            check("candidate_id", candidate_id)?;
            check("derivation_id", derivation_id)?;
            check("outlier_host", outlier_host)?;
            check("peer_host", peer_host)?;
            check("outlier_digest", outlier_digest)?;
            check("expected_digest", expected_digest)?;
        }
    }
    Ok(())
}

fn build_failure_trace(
    anomaly: &ProductionAnomaly,
    fleet_hosts: &[String],
) -> Result<FailureTrace, ReproRemediateError> {
    let mut hosts: Vec<String> = fleet_hosts.to_vec();
    match anomaly {
        ProductionAnomaly::FailedCheck {
            repository,
            branch,
            candidate_id,
            host,
            gate_name,
            occurred_at_ms,
            ..
        } => {
            if !hosts.contains(host) {
                hosts.push(host.clone());
            }
            hosts.sort();
            hosts.dedup();
            Ok(FailureTrace {
                schema: FAILURE_TRACE_SCHEMA_V1.to_string(),
                trace_id: format!("check-{candidate_id}"),
                repository: repository.clone(),
                hosts,
                captured_at_ms: *occurred_at_ms,
                events: vec![FailureEvent {
                    seq: 1,
                    at_ms: *occurred_at_ms,
                    host: host.clone(),
                    kind: FailureEventKind::MergeTrainKickback {
                        candidate_id: candidate_id.clone(),
                        target_branch: branch.clone(),
                        reason: KickbackReason::BatchCiFailure,
                        conflicted_paths: vec![gate_name.clone()],
                    },
                }],
            })
        }
        ProductionAnomaly::CanaryAbort {
            repository,
            rollout_id,
            state,
            fence_epoch,
            occurred_at_ms,
            ..
        } => {
            let RolloutState::AbortedAndRolledBack {
                failed_host, ..
            } = state
            else {
                return Err(ReproRemediateError::NotAbortedAndRolledBack {
                    observed_state: format!("{state:?}"),
                });
            };
            if !hosts.contains(failed_host) {
                hosts.push(failed_host.clone());
            }
            hosts.sort();
            hosts.dedup();
            Ok(FailureTrace {
                schema: FAILURE_TRACE_SCHEMA_V1.to_string(),
                trace_id: format!("canary-abort-{rollout_id}"),
                repository: repository.clone(),
                hosts,
                captured_at_ms: *occurred_at_ms,
                events: vec![FailureEvent {
                    seq: 1,
                    at_ms: *occurred_at_ms,
                    host: failed_host.clone(),
                    kind: FailureEventKind::RaftLeaderStepdown {
                        term: (*fence_epoch).max(1),
                        previous_leader: failed_host.clone(),
                        next_leader: None,
                        lost_quorum: false,
                    },
                }],
            })
        }
        ProductionAnomaly::EquivocationEvent {
            repository,
            derivation_id,
            outlier_host,
            peer_host,
            fence_epoch,
            occurred_at_ms,
            ..
        } => {
            if !hosts.contains(outlier_host) {
                hosts.push(outlier_host.clone());
            }
            if !hosts.contains(peer_host) {
                hosts.push(peer_host.clone());
            }
            hosts.sort();
            hosts.dedup();
            Ok(FailureTrace {
                schema: FAILURE_TRACE_SCHEMA_V1.to_string(),
                trace_id: format!("equivocation-{derivation_id}"),
                repository: repository.clone(),
                hosts,
                captured_at_ms: *occurred_at_ms,
                events: vec![FailureEvent {
                    seq: 1,
                    at_ms: *occurred_at_ms,
                    host: outlier_host.clone(),
                    kind: FailureEventKind::ClaimConflictOrphanRace {
                        scope: derivation_id.clone(),
                        holder: outlier_host.clone(),
                        competing_holder: peer_host.clone(),
                        fence: (*fence_epoch).max(1),
                        orphaned: false,
                    },
                }],
            })
        }
    }
}

fn anomaly_to_remediation_report(
    anomaly: &ProductionAnomaly,
    captured: &CapturedReproTrace,
) -> Result<RemediationFailureReport, ReproRemediateError> {
    let seed_line = format!(
        "REPRO_SEED={:#018x} trace_digest={} replay_digest={}",
        captured.repro_seed.as_u64(),
        captured.replay_outcome.trace_digest_hex,
        captured.replay_outcome.replay_digest_hex
    );
    match anomaly {
        ProductionAnomaly::FailedCheck {
            repository,
            branch,
            revision,
            candidate_id,
            gate_name,
            error_summary,
            log_tail,
            occurred_at_ms,
            ..
        } => Ok(RemediationFailureReport {
            repository: repository.clone(),
            branch: branch.clone(),
            revision: revision.clone(),
            candidate_id: candidate_id.clone(),
            source: FailureSource::CheckGate {
                gate_name: gate_name.clone(),
            },
            error_summary: error_summary.clone(),
            log_tail: format!("{seed_line}\n{log_tail}"),
            eval_warnings: Vec::new(),
            reported_ms: *occurred_at_ms,
        }),
        ProductionAnomaly::CanaryAbort {
            repository,
            branch,
            revision,
            candidate_id,
            rollout_id,
            state,
            occurred_at_ms,
            ..
        } => {
            let RolloutState::AbortedAndRolledBack {
                failed_wave,
                failed_host,
                reason,
            } = state
            else {
                return Err(ReproRemediateError::NotAbortedAndRolledBack {
                    observed_state: format!("{state:?}"),
                });
            };
            Ok(RemediationFailureReport {
                repository: repository.clone(),
                branch: branch.clone(),
                revision: revision.clone(),
                candidate_id: candidate_id.clone(),
                source: FailureSource::DeployGuardDegraded {
                    host: failed_host.clone(),
                    failed_check: format!("canary_wave_{failed_wave}:{rollout_id}"),
                },
                error_summary: format!("canary aborted and rolled back on {failed_host}: {reason}"),
                log_tail: seed_line,
                eval_warnings: Vec::new(),
                reported_ms: *occurred_at_ms,
            })
        }
        ProductionAnomaly::EquivocationEvent {
            repository,
            branch,
            revision,
            candidate_id,
            derivation_id,
            outlier_host,
            outlier_digest,
            expected_digest,
            occurred_at_ms,
            ..
        } => Ok(RemediationFailureReport {
            repository: repository.clone(),
            branch: branch.clone(),
            revision: revision.clone(),
            candidate_id: candidate_id.clone(),
            source: FailureSource::CheckGate {
                gate_name: format!("reproducibility_equivocation:{derivation_id}"),
            },
            error_summary: format!(
                "builder {outlier_host} equivocated on {derivation_id}: {outlier_digest} != {expected_digest}"
            ),
            log_tail: seed_line,
            eval_warnings: Vec::new(),
            reported_ms: *occurred_at_ms,
        }),
    }
}

fn compute_receipt_digest(
    trace_id: &str,
    seed: u64,
    trace_digest_hex: &str,
    replay_digest_hex: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(RECEIPT_DOMAIN);
    hasher.update(trace_id.as_bytes());
    hasher.update(&[0]);
    hasher.update(&seed.to_be_bytes());
    hasher.update(trace_digest_hex.as_bytes());
    hasher.update(&[0]);
    hasher.update(replay_digest_hex.as_bytes());
    hasher.finalize().to_hex().to_string()
}

fn compute_contract_digest(
    seed: u64,
    trace_digest_hex: &str,
    replay_digest_hex: &str,
    fingerprint: &str,
    derivation_prompt: &str,
) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(CONTRACT_DOMAIN);
    hasher.update(&seed.to_be_bytes());
    hasher.update(trace_digest_hex.as_bytes());
    hasher.update(&[0]);
    hasher.update(replay_digest_hex.as_bytes());
    hasher.update(&[0]);
    hasher.update(fingerprint.as_bytes());
    hasher.update(&[0]);
    hasher.update(derivation_prompt.as_bytes());
    hasher.finalize().to_hex().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fleet_hosts() -> Vec<String> {
        vec![
            "aspen1".to_string(),
            "aspen2".to_string(),
            "aspen3".to_string(),
            "britton-mac-pro".to_string(),
        ]
    }

    #[test]
    fn canary_abort_repro_seed_replay_and_remediate_apply_are_deterministic() -> Result<(), String>
    {
        let anomaly = ProductionAnomaly::CanaryAbort {
            repository: "onixcomputer/onix-core".to_string(),
            branch: "main".to_string(),
            revision: "rev-w8-canary".to_string(),
            candidate_id: "cand-w8-canary".to_string(),
            rollout_id: "rollout-42".to_string(),
            state: RolloutState::AbortedAndRolledBack {
                failed_wave: 0,
                failed_host: "aspen2".to_string(),
                reason: "health gate onix-watchdog failed".to_string(),
            },
            fence_epoch: 12,
            occurred_at_ms: 1_750_000_000_000,
        };

        let captured_a =
            capture_and_verify_repro_trace(&anomaly, &fleet_hosts()).map_err(|e| e.to_string())?;
        let captured_b =
            capture_and_verify_repro_trace(&anomaly, &fleet_hosts()).map_err(|e| e.to_string())?;
        assert_eq!(captured_a, captured_b);
        assert!(captured_a.replay_verified);
        assert_eq!(captured_a.repro_seed_env, REPRO_SEED_ENV);

        let policy = RemediationPolicy::default();
        let outcome = build_remediate_apply_contract(
            &captured_a,
            &anomaly,
            &policy,
            &[],
            1_750_000_001_000,
        )
        .map_err(|e| e.to_string())?;

        match outcome {
            RemediationApplyOutcome::Apply(contract) => {
                assert_eq!(contract.schema, REPRO_REMEDIATE_SCHEMA_V1);
                assert_eq!(contract.repro_seed, captured_a.repro_seed.as_u64());
                assert!(contract.derivation_prompt.contains("REPRO_SEED=0x"));
                assert_eq!(contract.contract_digest_hex.len(), 64);
            }
            other => return Err(format!("expected Apply contract, got {other:?}")),
        }
        Ok(())
    }

    #[test]
    fn failed_check_and_equivocation_capture_and_remediate_cleanly() -> Result<(), String> {
        let policy = RemediationPolicy::default();

        let failed_check = ProductionAnomaly::FailedCheck {
            repository: "OnixResearch/kiln".to_string(),
            branch: "main".to_string(),
            revision: "rev-check-1".to_string(),
            candidate_id: "cand-check-1".to_string(),
            host: "aspen1".to_string(),
            gate_name: "octet-seams".to_string(),
            error_summary: "seam drift detected in kiln-fleet".to_string(),
            log_tail: "cargo-octet exited with code 1".to_string(),
            occurred_at_ms: 1_750_000_100_000,
        };
        let cap_check = capture_and_verify_repro_trace(&failed_check, &fleet_hosts())
            .map_err(|e| e.to_string())?;
        let out_check = build_remediate_apply_contract(
            &cap_check,
            &failed_check,
            &policy,
            &[],
            1_750_000_101_000,
        )
        .map_err(|e| e.to_string())?;
        assert!(matches!(out_check, RemediationApplyOutcome::Apply(_)));

        let equiv = ProductionAnomaly::EquivocationEvent {
            repository: "OnixResearch/kiln".to_string(),
            branch: "main".to_string(),
            revision: "rev-eq-1".to_string(),
            candidate_id: "cand-eq-1".to_string(),
            derivation_id: "drv-mantle-cache".to_string(),
            outlier_host: "aspen3".to_string(),
            peer_host: "aspen1".to_string(),
            outlier_digest: "b".repeat(64),
            expected_digest: "a".repeat(64),
            fence_epoch: 15,
            occurred_at_ms: 1_750_000_200_000,
        };
        let cap_eq =
            capture_and_verify_repro_trace(&equiv, &fleet_hosts()).map_err(|e| e.to_string())?;
        let out_eq = build_remediate_apply_contract(
            &cap_eq,
            &equiv,
            &policy,
            &[],
            1_750_000_201_000,
        )
        .map_err(|e| e.to_string())?;
        assert!(matches!(out_eq, RemediationApplyOutcome::Apply(_)));
        Ok(())
    }

    #[test]
    fn secret_leak_in_trace_or_prompt_and_non_aborted_canary_fail_closed() {
        let leaked = ProductionAnomaly::FailedCheck {
            repository: "OnixResearch/kiln".to_string(),
            branch: "main".to_string(),
            revision: "rev-leak".to_string(),
            candidate_id: "cand-leak".to_string(),
            host: "aspen1".to_string(),
            gate_name: "clippy".to_string(),
            error_summary: "auth failed".to_string(),
            log_tail: "export GITHUB_TOKEN=ghp_supersecret1234567890".to_string(),
            occurred_at_ms: 1_750_000_300_000,
        };
        let err = capture_and_verify_repro_trace(&leaked, &fleet_hosts())
            .err()
            .unwrap_or_else(|| unreachable!());
        assert!(matches!(
            err,
            ReproRemediateError::SecretLeakDetected(ref f)
                if f.field == "log_tail" && f.rule == "github_pat_classic"
        ));
        assert!(!err.to_string().contains("ghp_"));

        let non_aborted = ProductionAnomaly::CanaryAbort {
            repository: "onixcomputer/onix-core".to_string(),
            branch: "main".to_string(),
            revision: "rev-ok".to_string(),
            candidate_id: "cand-ok".to_string(),
            rollout_id: "rollout-43".to_string(),
            state: RolloutState::Completed,
            fence_epoch: 5,
            occurred_at_ms: 1_750_000_300_000,
        };
        assert!(matches!(
            capture_and_verify_repro_trace(&non_aborted, &fleet_hosts()),
            Err(ReproRemediateError::NotAbortedAndRolledBack { .. })
        ));
    }
}
