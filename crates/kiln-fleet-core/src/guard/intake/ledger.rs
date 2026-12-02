use alloc::string::ToString;

const REPLAY_TENANT_DOMAIN: &[u8] = b"kiln.fleet.replay.tenant.v1";
const REPLAY_ACTOR_DOMAIN: &[u8] = b"kiln.fleet.replay.actor.v1";
const REPLAY_PROFILE_DOMAIN: &[u8] = b"kiln.fleet.replay.profile.v1";
const REPLAY_REQUEST_DOMAIN: &[u8] = b"kiln.fleet.replay.request.v1";
const REPLAY_NONCE_DOMAIN: &[u8] = b"kiln.fleet.replay.nonce.v1";
const REPLAY_NAMESPACE_DOMAIN: &[u8] = b"kiln.fleet.replay.namespace.v1";
const REPLAY_ATTEMPT_DOMAIN: &[u8] = b"kiln.fleet.replay.attempt.v1";
const REPLAY_OUTCOME_DOMAIN: &[u8] = b"kiln.fleet.replay.outcome.v1";

/// Typed input for [`derive_mutation_replay_scope`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MutationReplayScopeInput<'a> {
    pub tenant: &'a str,
    pub actor: &'a str,
    pub kind: super::AdmissionMutationKind,
    pub payload_canonical: &'a [u8],
    pub nonce: &'a str,
    pub authority_generation: u64,
    pub ledger_namespace: &'a str,
    pub attempt_id: &'a str,
    pub current_rv: u64,
}

pub(super) fn map_replay_admission_error(
    err: replay_ledger_core::AdmissionError,
    current_rv: u64,
) -> super::AdmissionRejection {
    super::AdmissionRejection {
        code: "fleet_replay_identity_invalid".to_string(),
        http_status: 400,
        message: alloc::format!("invalid replay admission identity: {err:?}"),
        current_resource_version: current_rv,
    }
}

fn validate_scope_fields(
    input: &MutationReplayScopeInput<'_>,
) -> Result<(), super::AdmissionRejection> {
    if !crate::support::bounded_line(input.tenant, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input("tenant", input.current_rv));
    }
    if !crate::support::bounded_line(input.actor, super::MAX_ADMISSION_ACTOR_BYTES) {
        return Err(super::AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: alloc::format!(
                "actor must be non-empty single-line text of at most {} bytes",
                super::MAX_ADMISSION_ACTOR_BYTES
            ),
            current_resource_version: input.current_rv,
        });
    }
    if !crate::support::bounded_line(input.nonce, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input("nonce", input.current_rv));
    }
    if !crate::support::bounded_line(input.ledger_namespace, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input(
            "ledger_namespace",
            input.current_rv,
        ));
    }
    if !crate::support::bounded_line(input.attempt_id, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input("attempt_id", input.current_rv));
    }
    Ok(())
}

/// Derive a canonical [`replay_ledger_core::ReplayScope`] and
/// [`replay_ledger_core::AttemptIdentity`] for one Fleet mutation.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] (`400`) when bounded text fields are empty/invalid
/// or `authority_generation == 0`.
pub fn derive_mutation_replay_scope(
    input: &MutationReplayScopeInput<'_>,
) -> Result<
    (
        replay_ledger_core::ReplayScope,
        replay_ledger_core::AttemptIdentity,
    ),
    super::AdmissionRejection,
> {
    validate_scope_fields(input)?;
    let rv = input.current_rv;

    let tenant = replay_ledger_core::TenantDigest::new(super::framed_blake3_digest(
        REPLAY_TENANT_DOMAIN,
        &[input.tenant.as_bytes()],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;
    let actor = replay_ledger_core::ActorDigest::new(super::framed_blake3_digest(
        REPLAY_ACTOR_DOMAIN,
        &[input.actor.as_bytes()],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;
    let operation_profile =
        replay_ledger_core::OperationProfileDigest::new(super::framed_blake3_digest(
            REPLAY_PROFILE_DOMAIN,
            &[input.kind.as_profile_tag().as_bytes()],
            rv,
        )?)
        .map_err(|err| map_replay_admission_error(err, rv))?;
    let request = replay_ledger_core::RequestDigest::new(super::framed_blake3_digest(
        REPLAY_REQUEST_DOMAIN,
        &[input.payload_canonical],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;
    let nonce = replay_ledger_core::NonceDigest::new(super::framed_blake3_digest(
        REPLAY_NONCE_DOMAIN,
        &[input.nonce.as_bytes()],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;
    let generation = replay_ledger_core::AuthorityGeneration::new(input.authority_generation)
        .map_err(|err| map_replay_admission_error(err, rv))?;
    let namespace = replay_ledger_core::LedgerNamespaceDigest::new(super::framed_blake3_digest(
        REPLAY_NAMESPACE_DOMAIN,
        &[input.ledger_namespace.as_bytes()],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;
    let attempt = replay_ledger_core::AttemptIdentity::new(super::framed_blake3_digest(
        REPLAY_ATTEMPT_DOMAIN,
        &[input.attempt_id.as_bytes()],
        rv,
    )?)
    .map_err(|err| map_replay_admission_error(err, rv))?;

    let scope = replay_ledger_core::ReplayScope::new(replay_ledger_core::ReplayScopeInput {
        tenant,
        actor,
        operation_profile,
        request,
        nonce,
        generation,
        namespace,
    });
    Ok((scope, attempt))
}

/// Derive a canonical [`replay_ledger_core::OutcomeDigest`] from bounded terminal mutation outcome bytes.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] if framing overflows or digest validation fails.
pub fn derive_mutation_outcome_digest(
    outcome_bytes: &[u8],
    current_rv: u64,
) -> Result<replay_ledger_core::OutcomeDigest, super::AdmissionRejection> {
    let bytes = super::framed_blake3_digest(REPLAY_OUTCOME_DOMAIN, &[outcome_bytes], current_rv)?;
    replay_ledger_core::OutcomeDigest::new(bytes)
        .map_err(|err| map_replay_admission_error(err, current_rv))
}

/// Input evaluated by [`evaluate_mutation_replay`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MutationReplayInput {
    pub tenant: alloc::string::String,
    pub actor: alloc::string::String,
    pub kind: super::AdmissionMutationKind,
    pub payload_canonical: alloc::vec::Vec<u8>,
    pub nonce: alloc::string::String,
    pub authority_generation: u64,
    pub ledger_namespace: alloc::string::String,
    pub attempt_id: alloc::string::String,
    pub slot_observation: replay_ledger_core::SlotObservation,
}

/// Pure consume-once classification returned by [`evaluate_mutation_replay`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MutationReplayDecision {
    /// First observed invocation for this `(scope, nonce)`: reserve slot via CAS before effects.
    FirstSeen {
        scope: replay_ledger_core::ReplayScope,
        attempt: replay_ledger_core::AttemptIdentity,
        reserve_command: replay_ledger_core::CompareAndSwapCommand,
    },
    /// Exact duplicate of an already-committed invocation: return prior outcome without re-running.
    ExactReplay {
        scope: replay_ledger_core::ReplayScope,
        outcome: replay_ledger_core::OutcomeDigest,
    },
}

// r[impl kiln.eco.core.authority.replay]
fn map_consumption_decision(
    decision: replay_ledger_core::ConsumptionDecision,
    scope: replay_ledger_core::ReplayScope,
    attempt: replay_ledger_core::AttemptIdentity,
    input: &MutationReplayInput,
    current_rv: u64,
) -> Result<MutationReplayDecision, super::AdmissionRejection> {
    match decision {
        replay_ledger_core::ConsumptionDecision::First { command } => {
            Ok(MutationReplayDecision::FirstSeen {
                scope,
                attempt,
                reserve_command: command,
            })
        }
        replay_ledger_core::ConsumptionDecision::ExactDuplicate { outcome } => {
            Ok(MutationReplayDecision::ExactReplay { scope, outcome })
        }
        replay_ledger_core::ConsumptionDecision::Conflict => Err(super::AdmissionRejection {
            code: "fleet_mutation_nonce_conflict".to_string(),
            http_status: 409,
            message: alloc::format!(
                "replay nonce {} already bound to a different mutation payload or operation",
                input.nonce
            ),
            current_resource_version: current_rv,
        }),
        replay_ledger_core::ConsumptionDecision::Reserved { .. } => {
            Err(super::AdmissionRejection {
                code: "fleet_mutation_in_flight".to_string(),
                http_status: 409,
                message: alloc::format!(
                    "replay nonce {} already has an in-flight reservation",
                    input.nonce
                ),
                current_resource_version: current_rv,
            })
        }
        replay_ledger_core::ConsumptionDecision::Cancelled => Err(super::AdmissionRejection {
            code: "fleet_mutation_cancelled".to_string(),
            http_status: 409,
            message: alloc::format!(
                "replay nonce {} was cancelled in generation {}",
                input.nonce,
                input.authority_generation
            ),
            current_resource_version: current_rv,
        }),
        replay_ledger_core::ConsumptionDecision::Uncertain => Err(super::AdmissionRejection {
            code: "fleet_mutation_uncertain".to_string(),
            http_status: 409,
            message: alloc::format!(
                "replay nonce {} has an uncertain prior outcome and cannot auto-retry",
                input.nonce
            ),
            current_resource_version: current_rv,
        }),
        replay_ledger_core::ConsumptionDecision::StateUnavailable => {
            Err(super::AdmissionRejection {
                code: "fleet_replay_state_unavailable".to_string(),
                http_status: 503,
                message: "replay ledger observation unavailable".to_string(),
                current_resource_version: current_rv,
            })
        }
    }
}

/// Classify one Fleet mutation's consume-once replay state via `replay_ledger_core`.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] without mutating any state or emitting shell effects.
pub fn evaluate_mutation_replay(
    input: &MutationReplayInput,
    current_rv: u64,
) -> Result<MutationReplayDecision, super::AdmissionRejection> {
    let (scope, attempt) = derive_mutation_replay_scope(&MutationReplayScopeInput {
        tenant: &input.tenant,
        actor: &input.actor,
        kind: input.kind,
        payload_canonical: &input.payload_canonical,
        nonce: &input.nonce,
        authority_generation: input.authority_generation,
        ledger_namespace: &input.ledger_namespace,
        attempt_id: &input.attempt_id,
        current_rv,
    })?;
    let decision = replay_ledger_core::plan_consumption(scope, attempt, input.slot_observation);
    map_consumption_decision(decision, scope, attempt, input, current_rv)
}
