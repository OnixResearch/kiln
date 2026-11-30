//! Unified pure validating admission pipeline for Fleet mutations (`no_std + alloc`).
//!
//! Every mutating Fleet operation passes [`admit_mutation`] synchronously before
//! state transitions or shell effects are permitted. Rejections are structured,
//! deterministic, and emit zero side effects.

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use replay_ledger_core::{
    ActorDigest, AttemptIdentity, AuthorityGeneration, CompareAndSwapCommand, ConsumptionDecision,
    EffectObservation, LedgerNamespaceDigest, NonceDigest, OperationProfileDigest, OutcomeDigest,
    ReplayRecord, ReplayScope, ReplayScopeInput, RequestDigest, SlotObservation, TenantDigest,
    TransitionError, plan_consumption, plan_recovery,
};
use revocation_view_core::{
    AuthenticityObservation, CompareAndSwapCommand as RevocationCasCommand,
    CompletenessObservation, CurrentnessDecision, CurrentnessRequirement, EntryLimit,
    LookupDecision, RevocationEntryDigest, RevocationSnapshot, SnapshotInput, SnapshotObservation,
    SourceDigest, SourceGeneration, UnixTime, UpdateDecision, lookup as lookup_revocation,
    plan_update as plan_revocation_update,
};
use serde::{Deserialize, Serialize};

use super::bounded_line;
use super::scheduling::{FleetDisruptionBudget, admit_disruption, can_uncordon};

/// Maximum UTF-8 bytes allowed for an admission actor label.
pub const MAX_ADMISSION_ACTOR_BYTES: usize = 128;

/// Category of mutating Fleet command entering validating admission.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdmissionMutationKind {
    ClaimAcquire,
    ClaimRenew,
    ClaimRelease,
    MachineSpecUpdate,
    MachineStatusReport,
    MachineCordon,
    MachineUncordon,
    MachineTaintUpdate,
    DisruptionBudgetUpdate,
    FinalizerConfirm,
    FinalizerForceClear,
    AttemptCancel,
    DecisionAnswer,
}

/// Pure admission request evaluated before mutating fleet state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRequest {
    pub kind: AdmissionMutationKind,
    pub actor: String,
    #[serde(default)]
    pub expected_resource_version: Option<u64>,
    #[serde(default)]
    pub require_operator: bool,
    #[serde(default)]
    pub actor_is_operator: bool,
    /// Host that would become unavailable if this mutation commits (e.g., cordon
    /// or whole-machine `system` claim).
    #[serde(default)]
    pub disruption_candidate: Option<String>,
    /// Whether the target machine is currently classified `Degraded`.
    #[serde(default)]
    pub target_machine_degraded: bool,
}

/// Read-only state snapshot supplied to [`admit_mutation`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AdmissionContext {
    pub head_rv: u64,
    pub budgets: Vec<FleetDisruptionBudget>,
    pub unavailable_hosts: BTreeSet<String>,
}

/// Pure verdict returned when a mutation passes all validating admission checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdmissionVerdict {
    pub admitted_at_rv: u64,
    pub next_rv: u64,
}

/// Structured, zero-effect rejection returned by [`admit_mutation`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmissionRejection {
    pub code: String,
    pub http_status: u16,
    pub message: String,
    pub current_resource_version: u64,
}

impl fmt::Display for AdmissionRejection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (HTTP {}): {}",
            self.code, self.http_status, self.message
        )
    }
}

impl core::error::Error for AdmissionRejection {}

// r[impl kiln.fleet.admission.pipeline]
// r[impl kiln.fleet.admission.deny]
/// Synchronously validate one Fleet mutation before mutating state or emitting
/// any shell effects.
///
/// Enforces:
/// 1. Actor identity bounds (`400`)
/// 2. Operator authorization boundary (`403`)
/// 3. Optimistic `expected_resource_version` CAS (`409`)
/// 4. Fleet Disruption Budget quorum guardrails (`409`)
/// 5. Degraded-machine uncordon guard (`409`)
///
/// # Errors
/// Returns [`AdmissionRejection`] without mutating any state or requesting effects.
pub fn admit_mutation(
    request: &AdmissionRequest,
    context: &AdmissionContext,
) -> Result<AdmissionVerdict, AdmissionRejection> {
    if !bounded_line(&request.actor, MAX_ADMISSION_ACTOR_BYTES) {
        return Err(AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: format!(
                "actor must be non-empty single-line text of at most {MAX_ADMISSION_ACTOR_BYTES} bytes"
            ),
            current_resource_version: context.head_rv,
        });
    }

    if request.require_operator && !request.actor_is_operator {
        return Err(AdmissionRejection {
            code: "fleet_operator_required".to_string(),
            http_status: 403,
            message: format!("actor {} is not an operator machine", request.actor),
            current_resource_version: context.head_rv,
        });
    }

    if let Some(expected_rv) = request.expected_resource_version
        && expected_rv != context.head_rv
    {
        return Err(AdmissionRejection {
            code: "fleet_resource_version_conflict".to_string(),
            http_status: 409,
            message: format!(
                "expected resourceVersion {expected_rv} does not match current head rv {}",
                context.head_rv
            ),
            current_resource_version: context.head_rv,
        });
    }

    if let Some(candidate_host) = request.disruption_candidate.as_deref()
        && let Err(violation) =
            admit_disruption(&context.budgets, &context.unavailable_hosts, candidate_host)
    {
        return Err(AdmissionRejection {
            code: "fleet_disruption_budget_exceeded".to_string(),
            http_status: 409,
            message: format!(
                "disrupting {} would breach budget {} (max_unavailable={}, already unavailable: {:?})",
                violation.candidate_host,
                violation.budget,
                violation.max_unavailable,
                violation.unavailable_hosts
            ),
            current_resource_version: context.head_rv,
        });
    }

    if request.kind == AdmissionMutationKind::MachineUncordon
        && let Err(reason) = can_uncordon(request.target_machine_degraded)
    {
        return Err(AdmissionRejection {
            code: "fleet_machine_degraded".to_string(),
            http_status: 409,
            message: format!("cannot uncordon machine: {reason}"),
            current_resource_version: context.head_rv,
        });
    }

    let next_rv = context
        .head_rv
        .checked_add(1)
        .ok_or_else(|| AdmissionRejection {
            code: "fleet_resource_version_overflow".to_string(),
            http_status: 409,
            message: "fleet resourceVersion exhausted".to_string(),
            current_resource_version: context.head_rv,
        })?;

    Ok(AdmissionVerdict {
        admitted_at_rv: context.head_rv,
        next_rv,
    })
}

const REPLAY_TENANT_DOMAIN: &[u8] = b"kiln.fleet.replay.tenant.v1";
const REPLAY_ACTOR_DOMAIN: &[u8] = b"kiln.fleet.replay.actor.v1";
const REPLAY_PROFILE_DOMAIN: &[u8] = b"kiln.fleet.replay.profile.v1";
const REPLAY_REQUEST_DOMAIN: &[u8] = b"kiln.fleet.replay.request.v1";
const REPLAY_NONCE_DOMAIN: &[u8] = b"kiln.fleet.replay.nonce.v1";
const REPLAY_NAMESPACE_DOMAIN: &[u8] = b"kiln.fleet.replay.namespace.v1";
const REPLAY_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.replay.attempt.v1";
const REPLAY_OUTCOME_DOMAIN: &[u8] = b"kiln.fleet.replay.outcome.v1";
const REVOCATION_SOURCE_DOMAIN: &[u8] = b"kiln.fleet.revocation.source.v1";
const REVOCATION_ENTRY_DOMAIN: &[u8] = b"kiln.fleet.revocation.entry.v1";
const MAX_REPLAY_FIELD_BYTES: usize = 256;

impl AdmissionMutationKind {
    const fn as_profile_tag(self) -> &'static str {
        match self {
            Self::ClaimAcquire => "claim_acquire",
            Self::ClaimRenew => "claim_renew",
            Self::ClaimRelease => "claim_release",
            Self::MachineSpecUpdate => "machine_spec_update",
            Self::MachineStatusReport => "machine_status_report",
            Self::MachineCordon => "machine_cordon",
            Self::MachineUncordon => "machine_uncordon",
            Self::MachineTaintUpdate => "machine_taint_update",
            Self::DisruptionBudgetUpdate => "disruption_budget_update",
            Self::FinalizerConfirm => "finalizer_confirm",
            Self::FinalizerForceClear => "finalizer_force_clear",
            Self::AttemptCancel => "attempt_cancel",
            Self::DecisionAnswer => "decision_answer",
        }
    }
}

fn framed_blake3_digest(
    domain: &[u8],
    parts: &[&[u8]],
    current_rv: u64,
) -> Result<[u8; 32], AdmissionRejection> {
    let mut hasher = blake3::Hasher::new();
    let domain_len = u64::try_from(domain.len()).map_err(|_| AdmissionRejection {
        code: "fleet_admission_encoding".to_string(),
        http_status: 400,
        message: "domain framing length overflow".to_string(),
        current_resource_version: current_rv,
    })?;
    hasher.update(&domain_len.to_le_bytes());
    hasher.update(domain);
    for part in parts {
        let part_len = u64::try_from(part.len()).map_err(|_| AdmissionRejection {
            code: "fleet_admission_encoding".to_string(),
            http_status: 400,
            message: "payload framing length overflow".to_string(),
            current_resource_version: current_rv,
        })?;
        hasher.update(&part_len.to_le_bytes());
        hasher.update(part);
    }
    Ok(*hasher.finalize().as_bytes())
}

fn reject_bad_input(field: &str, current_rv: u64) -> AdmissionRejection {
    AdmissionRejection {
        code: "fleet_admission_input".to_string(),
        http_status: 400,
        message: format!(
            "{field} must be non-empty single-line text of at most {MAX_REPLAY_FIELD_BYTES} bytes"
        ),
        current_resource_version: current_rv,
    }
}

fn map_replay_admission_error(
    err: replay_ledger_core::AdmissionError,
    current_rv: u64,
) -> AdmissionRejection {
    AdmissionRejection {
        code: "fleet_replay_identity_invalid".to_string(),
        http_status: 400,
        message: format!("invalid replay admission identity: {err:?}"),
        current_resource_version: current_rv,
    }
}

fn map_revocation_admission_error(
    err: revocation_view_core::AdmissionError,
    current_rv: u64,
) -> AdmissionRejection {
    AdmissionRejection {
        code: "fleet_revocation_snapshot_invalid".to_string(),
        http_status: 400,
        message: format!("invalid revocation snapshot input: {err:?}"),
        current_resource_version: current_rv,
    }
}

/// Derive a canonical [`ReplayScope`] and [`AttemptIdentity`] for one Fleet mutation.
///
/// # Errors
/// Returns [`AdmissionRejection`] (`400`) when bounded text fields are empty/invalid
/// or `authority_generation == 0`.
#[allow(clippy::too_many_arguments)]
pub fn derive_mutation_replay_scope(
    tenant: &str,
    actor: &str,
    kind: AdmissionMutationKind,
    payload_canonical: &[u8],
    nonce: &str,
    authority_generation: u64,
    ledger_namespace: &str,
    attempt_id: &str,
    current_rv: u64,
) -> Result<(ReplayScope, AttemptIdentity), AdmissionRejection> {
    if !bounded_line(tenant, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("tenant", current_rv));
    }
    if !bounded_line(actor, MAX_ADMISSION_ACTOR_BYTES) {
        return Err(AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: format!(
                "actor must be non-empty single-line text of at most {MAX_ADMISSION_ACTOR_BYTES} bytes"
            ),
            current_resource_version: current_rv,
        });
    }
    if !bounded_line(nonce, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("nonce", current_rv));
    }
    if !bounded_line(ledger_namespace, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("ledger_namespace", current_rv));
    }
    if !bounded_line(attempt_id, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("attempt_id", current_rv));
    }

    let tenant_digest = TenantDigest::new(framed_blake3_digest(
        REPLAY_TENANT_DOMAIN,
        &[tenant.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let actor_digest = ActorDigest::new(framed_blake3_digest(
        REPLAY_ACTOR_DOMAIN,
        &[actor.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let operation_profile = OperationProfileDigest::new(framed_blake3_digest(
        REPLAY_PROFILE_DOMAIN,
        &[kind.as_profile_tag().as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let request_digest = RequestDigest::new(framed_blake3_digest(
        REPLAY_REQUEST_DOMAIN,
        &[payload_canonical],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let nonce_digest = NonceDigest::new(framed_blake3_digest(
        REPLAY_NONCE_DOMAIN,
        &[nonce.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let generation = AuthorityGeneration::new(authority_generation)
        .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let namespace = LedgerNamespaceDigest::new(framed_blake3_digest(
        REPLAY_NAMESPACE_DOMAIN,
        &[ledger_namespace.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;
    let attempt = AttemptIdentity::new(framed_blake3_digest(
        REPLAY_ATTEMPT_DOMAIN,
        &[attempt_id.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;

    let scope = ReplayScope::new(ReplayScopeInput {
        tenant: tenant_digest,
        actor: actor_digest,
        operation_profile,
        request: request_digest,
        nonce: nonce_digest,
        generation,
        namespace,
    });
    Ok((scope, attempt))
}

/// Derive a canonical [`OutcomeDigest`] from bounded terminal mutation outcome bytes.
///
/// # Errors
/// Returns [`AdmissionRejection`] if framing overflows or digest validation fails.
pub fn derive_mutation_outcome_digest(
    outcome_bytes: &[u8],
    current_rv: u64,
) -> Result<OutcomeDigest, AdmissionRejection> {
    let bytes = framed_blake3_digest(REPLAY_OUTCOME_DOMAIN, &[outcome_bytes], current_rv)?;
    OutcomeDigest::new(bytes).map_err(|err| map_replay_admission_error(err, current_rv))
}

/// Input evaluated by [`evaluate_mutation_replay`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MutationReplayInput {
    pub tenant: String,
    pub actor: String,
    pub kind: AdmissionMutationKind,
    pub payload_canonical: Vec<u8>,
    pub nonce: String,
    pub authority_generation: u64,
    pub ledger_namespace: String,
    pub attempt_id: String,
    pub slot_observation: SlotObservation,
}

/// Pure consume-once classification returned by [`evaluate_mutation_replay`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MutationReplayDecision {
    /// First observed invocation for this `(scope, nonce)`: reserve slot via CAS before effects.
    FirstSeen {
        scope: ReplayScope,
        attempt: AttemptIdentity,
        reserve_command: CompareAndSwapCommand,
    },
    /// Exact duplicate of an already-committed invocation: return prior outcome without re-running.
    ExactReplay {
        scope: ReplayScope,
        outcome: OutcomeDigest,
    },
}

// r[impl kiln.eco.core.authority.replay]
/// Classify one Fleet mutation's consume-once replay state via `replay_ledger_core`.
///
/// Distinguishes first-seen requests (emitting a reserve-before-effect CAS plan) and
/// exact committed replays (returning the recorded [`OutcomeDigest`]), while failing
/// closed on nonce/payload conflicts (`409`), in-flight/cancelled/uncertain slots (`409`),
/// or unavailable replay storage (`503`).
///
/// # Errors
/// Returns [`AdmissionRejection`] without mutating any state or emitting shell effects.
pub fn evaluate_mutation_replay(
    input: &MutationReplayInput,
    current_rv: u64,
) -> Result<MutationReplayDecision, AdmissionRejection> {
    let (scope, attempt) = derive_mutation_replay_scope(
        &input.tenant,
        &input.actor,
        input.kind,
        &input.payload_canonical,
        &input.nonce,
        input.authority_generation,
        &input.ledger_namespace,
        &input.attempt_id,
        current_rv,
    )?;

    match plan_consumption(scope, attempt, input.slot_observation) {
        ConsumptionDecision::First { command } => Ok(MutationReplayDecision::FirstSeen {
            scope,
            attempt,
            reserve_command: command,
        }),
        ConsumptionDecision::ExactDuplicate { outcome } => {
            Ok(MutationReplayDecision::ExactReplay { scope, outcome })
        }
        ConsumptionDecision::Conflict => Err(AdmissionRejection {
            code: "fleet_mutation_nonce_conflict".to_string(),
            http_status: 409,
            message: format!(
                "replay nonce {} already bound to a different mutation payload or operation",
                input.nonce
            ),
            current_resource_version: current_rv,
        }),
        ConsumptionDecision::Reserved { .. } => Err(AdmissionRejection {
            code: "fleet_mutation_in_flight".to_string(),
            http_status: 409,
            message: format!(
                "replay nonce {} already has an in-flight reservation",
                input.nonce
            ),
            current_resource_version: current_rv,
        }),
        ConsumptionDecision::Cancelled => Err(AdmissionRejection {
            code: "fleet_mutation_cancelled".to_string(),
            http_status: 409,
            message: format!(
                "replay nonce {} was cancelled in generation {}",
                input.nonce, input.authority_generation
            ),
            current_resource_version: current_rv,
        }),
        ConsumptionDecision::Uncertain => Err(AdmissionRejection {
            code: "fleet_mutation_uncertain".to_string(),
            http_status: 409,
            message: format!(
                "replay nonce {} has an uncertain prior outcome and cannot auto-retry",
                input.nonce
            ),
            current_resource_version: current_rv,
        }),
        ConsumptionDecision::StateUnavailable => Err(AdmissionRejection {
            code: "fleet_replay_state_unavailable".to_string(),
            http_status: 503,
            message: "replay ledger observation unavailable".to_string(),
            current_resource_version: current_rv,
        }),
    }
}

/// Derive a canonical [`SourceDigest`] from a revocation feed identifier.
///
/// # Errors
/// Returns [`AdmissionRejection`] (`400`) when `source_id` is invalid.
pub fn derive_revocation_source(
    source_id: &str,
    current_rv: u64,
) -> Result<SourceDigest, AdmissionRejection> {
    if !bounded_line(source_id, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("source_id", current_rv));
    }
    let bytes = framed_blake3_digest(
        REVOCATION_SOURCE_DOMAIN,
        &[source_id.as_bytes()],
        current_rv,
    )?;
    SourceDigest::new(bytes).map_err(|err| map_revocation_admission_error(err, current_rv))
}

/// Derive a canonical [`RevocationEntryDigest`] from an operator or actor identifier.
///
/// # Errors
/// Returns [`AdmissionRejection`] (`400`) when `actor` is invalid.
pub fn derive_revocation_entry(
    actor: &str,
    current_rv: u64,
) -> Result<RevocationEntryDigest, AdmissionRejection> {
    if !bounded_line(actor, MAX_ADMISSION_ACTOR_BYTES) {
        return Err(AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: format!(
                "actor must be non-empty single-line text of at most {MAX_ADMISSION_ACTOR_BYTES} bytes"
            ),
            current_resource_version: current_rv,
        });
    }
    let bytes = framed_blake3_digest(REVOCATION_ENTRY_DOMAIN, &[actor.as_bytes()], current_rv)?;
    RevocationEntryDigest::new(bytes).map_err(|err| map_revocation_admission_error(err, current_rv))
}

/// Admit and canonicalize a source-bound [`RevocationSnapshot`] from operator identifiers.
///
/// # Errors
/// Returns [`AdmissionRejection`] (`400`) when fields fail bounded validation or
/// `RevocationSnapshot::admit` rejects the snapshot envelope.
#[allow(clippy::too_many_arguments)]
pub fn admit_revocation_snapshot(
    source_id: &str,
    generation: u64,
    observed_at_secs: u64,
    effective_from_secs: u64,
    expires_at_secs: u64,
    completeness: CompletenessObservation,
    authenticity: AuthenticityObservation,
    revoked_actors: &[&str],
    max_entries: u32,
    current_rv: u64,
) -> Result<RevocationSnapshot, AdmissionRejection> {
    let source = derive_revocation_source(source_id, current_rv)?;
    let source_generation = SourceGeneration::new(generation)
        .map_err(|err| map_revocation_admission_error(err, current_rv))?;
    let entry_limit = EntryLimit::new(max_entries)
        .map_err(|err| map_revocation_admission_error(err, current_rv))?;
    let mut entries = Vec::with_capacity(revoked_actors.len());
    for actor in revoked_actors {
        entries.push(derive_revocation_entry(actor, current_rv)?);
    }
    RevocationSnapshot::admit(SnapshotInput {
        source: Some(source),
        generation: Some(source_generation),
        observed_at: UnixTime::from_seconds(observed_at_secs),
        effective_from: UnixTime::from_seconds(effective_from_secs),
        expires_at: UnixTime::from_seconds(expires_at_secs),
        completeness,
        authenticity,
        entries,
        entry_limit,
    })
    .map_err(|err| map_revocation_admission_error(err, current_rv))
}

/// Input evaluated by [`evaluate_operator_revocation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperatorRevocationInput {
    pub actor: String,
    pub source_id: String,
    pub minimum_generation: u64,
    pub current_time_secs: u64,
    pub snapshot: Option<RevocationSnapshot>,
}

// r[impl kiln.eco.core.authority.revocation]
/// Enforce source-bound revocation currentness and deny revoked or untrusted operators
/// via `revocation_view_core`.
///
/// Fails closed if the snapshot is absent (`503`), revoked (`403`), unauthenticated/wrong-source
/// (`403`), or stale/expired/incomplete (`503`).
///
/// # Errors
/// Returns [`AdmissionRejection`] without mutating any state or emitting shell effects.
pub fn evaluate_operator_revocation(
    input: &OperatorRevocationInput,
    current_rv: u64,
) -> Result<(), AdmissionRejection> {
    let actor_entry = derive_revocation_entry(&input.actor, current_rv)?;
    let source = derive_revocation_source(&input.source_id, current_rv)?;
    let minimum_generation = SourceGeneration::new(input.minimum_generation)
        .map_err(|err| map_revocation_admission_error(err, current_rv))?;
    let Some(snapshot) = input.snapshot.as_ref() else {
        return Err(AdmissionRejection {
            code: "fleet_revocation_unavailable".to_string(),
            http_status: 503,
            message: format!(
                "no revocation snapshot available for source {}",
                input.source_id
            ),
            current_resource_version: current_rv,
        });
    };

    let requirement = CurrentnessRequirement {
        source,
        minimum_generation,
        current_time: UnixTime::from_seconds(input.current_time_secs),
    };
    match lookup_revocation(snapshot, requirement, actor_entry) {
        LookupDecision::NotRevoked => Ok(()),
        LookupDecision::Revoked => Err(AdmissionRejection {
            code: "fleet_operator_revoked".to_string(),
            http_status: 403,
            message: format!(
                "operator {} is revoked by authority source {}",
                input.actor, input.source_id
            ),
            current_resource_version: current_rv,
        }),
        LookupDecision::Unknown(reason) => {
            let http_status = match reason {
                CurrentnessDecision::WrongSource | CurrentnessDecision::Unauthenticated => 403,
                CurrentnessDecision::Admitted
                | CurrentnessDecision::GenerationTooOld
                | CurrentnessDecision::NotYetEffective
                | CurrentnessDecision::Expired
                | CurrentnessDecision::Incomplete => 503,
            };
            Err(AdmissionRejection {
                code: "fleet_revocation_view_untrusted".to_string(),
                http_status,
                message: format!(
                    "revocation view for source {} cannot certify operator {}: {reason:?}",
                    input.source_id, input.actor
                ),
                current_resource_version: current_rv,
            })
        }
    }
}

/// Pure monotonic revocation watermark update decision returned by
/// [`plan_revocation_watermark_update`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RevocationWatermarkDecision {
    /// No snapshot existed for this source yet; install via CAS.
    Install(RevocationCasCommand),
    /// Candidate carries a strictly newer generation; advance stored view via CAS.
    Advance(RevocationCasCommand),
    /// Candidate is byte-identical to the currently stored canonical snapshot.
    ExactDuplicate,
}

// r[impl kiln.eco.core.authority.revocation]
/// Enforce monotonic `revocation_generation` watermark advancement for a source-bound
/// [`RevocationSnapshot`] via `revocation_view_core::plan_update`.
///
/// Rejects stale generations (`409`), same-generation content conflicts (`409`),
/// exhausted snapshot versions (`409`), and unavailable storage (`503`) without
/// mutating stored state.
///
/// # Errors
/// Returns [`AdmissionRejection`] when the watermark cannot advance cleanly.
pub fn plan_revocation_watermark_update(
    candidate: RevocationSnapshot,
    observation: SnapshotObservation,
    current_rv: u64,
) -> Result<RevocationWatermarkDecision, AdmissionRejection> {
    match plan_revocation_update(candidate, observation) {
        UpdateDecision::Install(cmd) => Ok(RevocationWatermarkDecision::Install(cmd)),
        UpdateDecision::Advance(cmd) => Ok(RevocationWatermarkDecision::Advance(cmd)),
        UpdateDecision::ExactDuplicate => Ok(RevocationWatermarkDecision::ExactDuplicate),
        UpdateDecision::StaleGeneration => Err(AdmissionRejection {
            code: "fleet_revocation_watermark_stale".to_string(),
            http_status: 409,
            message: "candidate revocation generation regresses behind stored watermark"
                .to_string(),
            current_resource_version: current_rv,
        }),
        UpdateDecision::GenerationConflict => Err(AdmissionRejection {
            code: "fleet_revocation_generation_conflict".to_string(),
            http_status: 409,
            message:
                "candidate revocation snapshot conflicts with stored snapshot at equal generation"
                    .to_string(),
            current_resource_version: current_rv,
        }),
        UpdateDecision::StateUnavailable => Err(AdmissionRejection {
            code: "fleet_revocation_state_unavailable".to_string(),
            http_status: 503,
            message: "revocation snapshot storage observation unavailable".to_string(),
            current_resource_version: current_rv,
        }),
        UpdateDecision::VersionExhausted => Err(AdmissionRejection {
            code: "fleet_revocation_version_exhausted".to_string(),
            http_status: 409,
            message: "revocation snapshot version counter exhausted".to_string(),
            current_resource_version: current_rv,
        }),
    }
}

/// Restart recovery evidence for an in-flight replay reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MutationRecoveryOutcome {
    /// Shell proved the protected mutation never started.
    NotStarted,
    /// Shell observed the exact terminal outcome bytes.
    Completed { outcome_bytes: Vec<u8> },
    /// Shell cannot prove whether the mutation ran or completed.
    Unknown,
}

// r[impl kiln.eco.core.authority.replay]
/// Convert explicit restart evidence for a reserved replay slot into a terminal
/// compare-and-swap transition command via `replay_ledger_core::plan_recovery`.
///
/// # Errors
/// Returns [`AdmissionRejection`] if `attempt_id` is invalid (`400`), does not own
/// the reservation (`403`), the record is no longer reserved (`409`), or the version
/// counter is exhausted (`409`).
pub fn plan_mutation_replay_recovery(
    record: ReplayRecord,
    attempt_id: &str,
    outcome: &MutationRecoveryOutcome,
    current_rv: u64,
) -> Result<CompareAndSwapCommand, AdmissionRejection> {
    if !bounded_line(attempt_id, MAX_REPLAY_FIELD_BYTES) {
        return Err(reject_bad_input("attempt_id", current_rv));
    }
    let attempt = AttemptIdentity::new(framed_blake3_digest(
        REPLAY_ATTEMPT_DOMAIN,
        &[attempt_id.as_bytes()],
        current_rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, current_rv))?;

    let effect_obs = match outcome {
        MutationRecoveryOutcome::NotStarted => EffectObservation::NotStarted,
        MutationRecoveryOutcome::Completed { outcome_bytes } => {
            let digest = derive_mutation_outcome_digest(outcome_bytes, current_rv)?;
            EffectObservation::Completed(digest)
        }
        MutationRecoveryOutcome::Unknown => EffectObservation::Unknown,
    };

    plan_recovery(record, attempt, effect_obs).map_err(|err| match err {
        TransitionError::ForeignAttempt => AdmissionRejection {
            code: "fleet_replay_foreign_attempt".to_string(),
            http_status: 403,
            message: format!("attempt {attempt_id} does not own the replay reservation"),
            current_resource_version: current_rv,
        },
        TransitionError::NotReserved => AdmissionRejection {
            code: "fleet_replay_not_reserved".to_string(),
            http_status: 409,
            message: "replay record is no longer in Reserved state".to_string(),
            current_resource_version: current_rv,
        },
        TransitionError::VersionExhausted => AdmissionRejection {
            code: "fleet_replay_version_exhausted".to_string(),
            http_status: 409,
            message: "replay record version counter exhausted".to_string(),
            current_resource_version: current_rv,
        },
    })
}

/// Combined input for unified synchronous protected Fleet mutation admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtectedAdmissionInput {
    pub request: AdmissionRequest,
    pub revocation: Option<OperatorRevocationInput>,
    pub replay: MutationReplayInput,
}

/// Combined pure verdict returned by [`admit_protected_mutation`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProtectedAdmissionVerdict {
    pub verdict: AdmissionVerdict,
    pub replay: MutationReplayDecision,
}

// r[impl kiln.eco.core.admission_lifecycle.admit]
/// Synchronously enforce validating admission, optional operator revocation
/// currentness, and consume-once replay evaluation in one deterministic pass
/// with zero side effects on rejection.
///
/// # Errors
/// Returns [`AdmissionRejection`] on the first failed guardrail before any
/// lock acquisition or external effect is permitted.
pub fn admit_protected_mutation(
    input: &ProtectedAdmissionInput,
    context: &AdmissionContext,
) -> Result<ProtectedAdmissionVerdict, AdmissionRejection> {
    let verdict = admit_mutation(&input.request, context)?;
    if let Some(revocation) = input.revocation.as_ref() {
        evaluate_operator_revocation(revocation, context.head_rv)?;
    }
    let replay = evaluate_mutation_replay(&input.replay, context.head_rv)?;
    Ok(ProtectedAdmissionVerdict { verdict, replay })
}

#[cfg(test)]
#[path = "admission_tests.rs"]
mod admission_tests;

#[cfg(test)]
mod phase2_tests {
    use alloc::collections::BTreeSet;
    use alloc::string::String;
    use alloc::vec;

    use super::*;

    fn test_snapshot(
        generation: u64,
        revoked: &[&str],
    ) -> Result<RevocationSnapshot, AdmissionRejection> {
        admit_revocation_snapshot(
            "primary",
            generation,
            1_700_000_100,
            1_700_000_000,
            1_700_003_600,
            CompletenessObservation::Complete,
            AuthenticityObservation::Verified,
            revoked,
            64,
            42,
        )
    }

    // r[verify kiln.eco.core.authority.revocation]
    #[test]
    fn revocation_watermark_rejects_regression_and_conflicts_and_advances_monotonically()
    -> Result<(), AdmissionRejection> {
        let gen9 = test_snapshot(9, &["revoked-op"])?;
        let installed =
            plan_revocation_watermark_update(gen9.clone(), SnapshotObservation::Empty, 42)?;
        let stored_gen9 = match installed {
            RevocationWatermarkDecision::Install(cmd) => {
                assert_eq!(cmd.expected_version(), None);
                cmd.replacement().clone()
            }
            other => {
                assert_eq!(format!("{other:?}"), "Install");
                return Err(reject_bad_input("install", 42));
            }
        };

        // Exact duplicate is idempotent.
        assert_eq!(
            plan_revocation_watermark_update(
                gen9,
                SnapshotObservation::Present(stored_gen9.clone()),
                42
            )?,
            RevocationWatermarkDecision::ExactDuplicate
        );

        // Stale watermark (generation = 7 < 9) fails closed 409, preserving generation 9.
        let gen7 = test_snapshot(7, &[])?;
        let stale_err = plan_revocation_watermark_update(
            gen7,
            SnapshotObservation::Present(stored_gen9.clone()),
            42,
        );
        assert!(matches!(
            stale_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 409,
                ..
            }) if code == "fleet_revocation_watermark_stale"
        ));

        // Equal generation (9) with conflicting entries fails closed 409.
        let gen9_conflict = test_snapshot(9, &["other-op"])?;
        let conflict_err = plan_revocation_watermark_update(
            gen9_conflict,
            SnapshotObservation::Present(stored_gen9.clone()),
            42,
        );
        assert!(matches!(
            conflict_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 409,
                ..
            }) if code == "fleet_revocation_generation_conflict"
        ));

        // Unavailable observation fails closed 503.
        let gen10 = test_snapshot(10, &["revoked-op", "second-op"])?;
        let unavail_err =
            plan_revocation_watermark_update(gen10.clone(), SnapshotObservation::Unavailable, 42);
        assert!(matches!(
            unavail_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 503,
                ..
            }) if code == "fleet_revocation_state_unavailable"
        ));

        // Strictly newer generation (10 > 9) emits CAS Advance command.
        let advanced = plan_revocation_watermark_update(
            gen10,
            SnapshotObservation::Present(stored_gen9.clone()),
            42,
        )?;
        match advanced {
            RevocationWatermarkDecision::Advance(cmd) => {
                assert_eq!(cmd.expected_version(), Some(stored_gen9.version()));
                assert_eq!(
                    cmd.replacement().snapshot().generation(),
                    SourceGeneration::new(10).map_err(|e| map_revocation_admission_error(e, 42))?
                );
            }
            other => {
                assert_eq!(format!("{other:?}"), "Advance");
                return Err(reject_bad_input("advance", 42));
            }
        }
        Ok(())
    }

    // r[verify kiln.eco.core.authority.replay]
    #[test]
    fn replay_recovery_plans_cancel_commit_uncertain_and_rejects_foreign_owner()
    -> Result<(), AdmissionRejection> {
        let first_req = MutationReplayInput {
            tenant: String::from("onix-prod"),
            actor: String::from("britton-desktop"),
            kind: AdmissionMutationKind::MachineCordon,
            payload_canonical: br#"{"machine":"aspen1"}"#.to_vec(),
            nonce: String::from("nonce-recovery-1"),
            authority_generation: 3,
            ledger_namespace: String::from("fleet.mutations"),
            attempt_id: String::from("att-owner"),
            slot_observation: SlotObservation::Empty,
        };
        let reserved = match evaluate_mutation_replay(&first_req, 42)? {
            MutationReplayDecision::FirstSeen {
                reserve_command, ..
            } => reserve_command.replacement(),
            MutationReplayDecision::ExactReplay { .. } => {
                return Err(reject_bad_input("first_seen", 42));
            }
        };

        // Foreign owner is denied 403.
        let foreign_err = plan_mutation_replay_recovery(
            reserved,
            "att-intruder",
            &MutationRecoveryOutcome::NotStarted,
            42,
        );
        assert!(matches!(
            foreign_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 403,
                ..
            }) if code == "fleet_replay_foreign_attempt"
        ));

        // NotStarted -> Cancelled.
        let cancel_cmd = plan_mutation_replay_recovery(
            reserved,
            "att-owner",
            &MutationRecoveryOutcome::NotStarted,
            42,
        )?;
        assert!(matches!(
            cancel_cmd.replacement().state(),
            replay_ledger_core::ReplayState::Cancelled { .. }
        ));

        // Unknown -> Uncertain.
        let uncertain_cmd = plan_mutation_replay_recovery(
            reserved,
            "att-owner",
            &MutationRecoveryOutcome::Unknown,
            42,
        )?;
        assert!(matches!(
            uncertain_cmd.replacement().state(),
            replay_ledger_core::ReplayState::Uncertain { .. }
        ));

        // Completed -> Committed, and re-recovering committed record fails closed 409.
        let commit_cmd = plan_mutation_replay_recovery(
            reserved,
            "att-owner",
            &MutationRecoveryOutcome::Completed {
                outcome_bytes: br#"{"rv":43}"#.to_vec(),
            },
            42,
        )?;
        let committed = commit_cmd.replacement();
        assert!(matches!(
            committed.state(),
            replay_ledger_core::ReplayState::Committed { .. }
        ));
        let not_reserved_err = plan_mutation_replay_recovery(
            committed,
            "att-owner",
            &MutationRecoveryOutcome::NotStarted,
            43,
        );
        assert!(matches!(
            not_reserved_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 409,
                ..
            }) if code == "fleet_replay_not_reserved"
        ));
        Ok(())
    }

    // r[verify kiln.eco.core.admission_lifecycle.admit]
    #[test]
    fn protected_admission_enforces_cas_revocation_and_replay_synchronously()
    -> Result<(), AdmissionRejection> {
        let context = AdmissionContext {
            head_rv: 14,
            budgets: vec![FleetDisruptionBudget {
                name: String::from("aspen-pool"),
                hosts: vec![String::from("aspen1"), String::from("aspen3")],
                max_unavailable: 1,
            }],
            unavailable_hosts: BTreeSet::new(),
        };
        let snapshot = test_snapshot(9, &["revoked-operator"])?;

        let valid_input = ProtectedAdmissionInput {
            request: AdmissionRequest {
                kind: AdmissionMutationKind::MachineCordon,
                actor: String::from("britton-desktop"),
                expected_resource_version: Some(14),
                require_operator: true,
                actor_is_operator: true,
                disruption_candidate: Some(String::from("aspen1")),
                target_machine_degraded: false,
            },
            revocation: Some(OperatorRevocationInput {
                actor: String::from("britton-desktop"),
                source_id: String::from("primary"),
                minimum_generation: 9,
                current_time_secs: 1_700_001_000,
                snapshot: Some(snapshot.clone()),
            }),
            replay: MutationReplayInput {
                tenant: String::from("onix-prod"),
                actor: String::from("britton-desktop"),
                kind: AdmissionMutationKind::MachineCordon,
                payload_canonical: br#"{"machine":"aspen1"}"#.to_vec(),
                nonce: String::from("nonce-protected-1"),
                authority_generation: 9,
                ledger_namespace: String::from("fleet.mutations"),
                attempt_id: String::from("att-1"),
                slot_observation: SlotObservation::Empty,
            },
        };

        let admitted = admit_protected_mutation(&valid_input, &context)?;
        assert_eq!(admitted.verdict.admitted_at_rv, 14);
        assert_eq!(admitted.verdict.next_rv, 15);
        assert!(matches!(
            admitted.replay,
            MutationReplayDecision::FirstSeen { .. }
        ));

        // Stale resource version (expected 12 against head 14) fails before effects.
        let mut stale_rv = valid_input.clone();
        stale_rv.request.expected_resource_version = Some(12);
        let rv_err = admit_protected_mutation(&stale_rv, &context);
        assert!(matches!(
            rv_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 409,
                current_resource_version: 14,
                ..
            }) if code == "fleet_resource_version_conflict"
        ));

        // Revoked operator fails 403 before replay reservation.
        let mut revoked_op = valid_input;
        revoked_op.request.actor = String::from("revoked-operator");
        revoked_op.revocation = Some(OperatorRevocationInput {
            actor: String::from("revoked-operator"),
            source_id: String::from("primary"),
            minimum_generation: 9,
            current_time_secs: 1_700_001_000,
            snapshot: Some(snapshot),
        });
        let rev_err = admit_protected_mutation(&revoked_op, &context);
        assert!(matches!(
            rev_err,
            Err(AdmissionRejection {
                ref code,
                http_status: 403,
                ..
            }) if code == "fleet_operator_revoked"
        ));
        Ok(())
    }
}
