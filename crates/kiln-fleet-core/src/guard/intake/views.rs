use alloc::string::ToString;

const REVOCATION_SOURCE_DOMAIN: &[u8] = b"kiln.fleet.revocation.source.v1";
const REVOCATION_ENTRY_DOMAIN: &[u8] = b"kiln.fleet.revocation.entry.v1";

pub(super) fn map_revocation_admission_error(
    err: revocation_view_core::AdmissionError,
    current_rv: u64,
) -> super::AdmissionRejection {
    super::AdmissionRejection {
        code: "fleet_revocation_snapshot_invalid".to_string(),
        http_status: 400,
        message: alloc::format!("invalid revocation snapshot input: {err:?}"),
        current_resource_version: current_rv,
    }
}

/// Derive a canonical [`revocation_view_core::SourceDigest`] from a revocation feed identifier.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] (`400`) when `source_id` is invalid.
pub fn derive_revocation_source(
    source_id: &str,
    current_rv: u64,
) -> Result<revocation_view_core::SourceDigest, super::AdmissionRejection> {
    if !crate::support::bounded_line(source_id, super::MAX_REPLAY_FIELD_BYTES) {
        return Err(super::reject_bad_input("source_id", current_rv));
    }
    let bytes = super::framed_blake3_digest(
        REVOCATION_SOURCE_DOMAIN,
        &[source_id.as_bytes()],
        current_rv,
    )?;
    revocation_view_core::SourceDigest::new(bytes)
        .map_err(|err| map_revocation_admission_error(err, current_rv))
}

/// Derive a canonical [`revocation_view_core::RevocationEntryDigest`] from an operator or actor identifier.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] (`400`) when `actor` is invalid.
pub fn derive_revocation_entry(
    actor: &str,
    current_rv: u64,
) -> Result<revocation_view_core::RevocationEntryDigest, super::AdmissionRejection> {
    if !crate::support::bounded_line(actor, super::MAX_ADMISSION_ACTOR_BYTES) {
        return Err(super::AdmissionRejection {
            code: "fleet_admission_actor".to_string(),
            http_status: 400,
            message: alloc::format!(
                "actor must be non-empty single-line text of at most {} bytes",
                super::MAX_ADMISSION_ACTOR_BYTES
            ),
            current_resource_version: current_rv,
        });
    }
    let bytes =
        super::framed_blake3_digest(REVOCATION_ENTRY_DOMAIN, &[actor.as_bytes()], current_rv)?;
    revocation_view_core::RevocationEntryDigest::new(bytes)
        .map_err(|err| map_revocation_admission_error(err, current_rv))
}

/// Typed input for [`admit_revocation_snapshot`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RevocationSnapshotInput<'a> {
    pub source_id: &'a str,
    pub generation: u64,
    pub observed_at_secs: u64,
    pub effective_from_secs: u64,
    pub expires_at_secs: u64,
    pub completeness: revocation_view_core::CompletenessObservation,
    pub authenticity: revocation_view_core::AuthenticityObservation,
    pub revoked_actors: &'a [&'a str],
    pub max_entries: u32,
    pub current_rv: u64,
}

/// Admit and canonicalize a source-bound [`revocation_view_core::RevocationSnapshot`]
/// from operator identifiers.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] (`400`) when fields fail bounded validation or
/// `RevocationSnapshot::admit` rejects the snapshot envelope.
pub fn admit_revocation_snapshot(
    input: &RevocationSnapshotInput<'_>,
) -> Result<revocation_view_core::RevocationSnapshot, super::AdmissionRejection> {
    let source = derive_revocation_source(input.source_id, input.current_rv)?;
    let source_generation = revocation_view_core::SourceGeneration::new(input.generation)
        .map_err(|err| map_revocation_admission_error(err, input.current_rv))?;
    let entry_limit = revocation_view_core::EntryLimit::new(input.max_entries)
        .map_err(|err| map_revocation_admission_error(err, input.current_rv))?;
    let mut entries = alloc::vec::Vec::with_capacity(input.revoked_actors.len());
    for actor in input.revoked_actors {
        entries.push(derive_revocation_entry(actor, input.current_rv)?);
    }
    revocation_view_core::RevocationSnapshot::admit(revocation_view_core::SnapshotInput {
        source: Some(source),
        generation: Some(source_generation),
        observed_at: revocation_view_core::UnixTime::from_seconds(input.observed_at_secs),
        effective_from: revocation_view_core::UnixTime::from_seconds(input.effective_from_secs),
        expires_at: revocation_view_core::UnixTime::from_seconds(input.expires_at_secs),
        completeness: input.completeness,
        authenticity: input.authenticity,
        entries,
        entry_limit,
    })
    .map_err(|err| map_revocation_admission_error(err, input.current_rv))
}

/// Input evaluated by [`evaluate_operator_revocation`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperatorRevocationInput {
    pub actor: alloc::string::String,
    pub source_id: alloc::string::String,
    pub minimum_generation: u64,
    pub current_time_secs: u64,
    pub snapshot: Option<revocation_view_core::RevocationSnapshot>,
}

// r[impl kiln.eco.core.authority.revocation]
/// Enforce source-bound revocation currentness and deny revoked or untrusted operators
/// via `revocation_view_core`.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] without mutating any state or emitting shell effects.
pub fn evaluate_operator_revocation(
    input: &OperatorRevocationInput,
    current_rv: u64,
) -> Result<(), super::AdmissionRejection> {
    let actor_entry = derive_revocation_entry(&input.actor, current_rv)?;
    let source = derive_revocation_source(&input.source_id, current_rv)?;
    let minimum_generation = revocation_view_core::SourceGeneration::new(input.minimum_generation)
        .map_err(|err| map_revocation_admission_error(err, current_rv))?;
    let Some(snapshot) = input.snapshot.as_ref() else {
        return Err(super::AdmissionRejection {
            code: "fleet_revocation_unavailable".to_string(),
            http_status: 503,
            message: alloc::format!(
                "no revocation snapshot available for source {}",
                input.source_id
            ),
            current_resource_version: current_rv,
        });
    };

    let requirement = revocation_view_core::CurrentnessRequirement {
        source,
        minimum_generation,
        current_time: revocation_view_core::UnixTime::from_seconds(input.current_time_secs),
    };
    match revocation_view_core::lookup(snapshot, requirement, actor_entry) {
        revocation_view_core::LookupDecision::NotRevoked => Ok(()),
        revocation_view_core::LookupDecision::Revoked => Err(super::AdmissionRejection {
            code: "fleet_operator_revoked".to_string(),
            http_status: 403,
            message: alloc::format!(
                "operator {} is revoked by authority source {}",
                input.actor,
                input.source_id
            ),
            current_resource_version: current_rv,
        }),
        revocation_view_core::LookupDecision::Unknown(reason) => {
            let http_status = match reason {
                revocation_view_core::CurrentnessDecision::WrongSource
                | revocation_view_core::CurrentnessDecision::Unauthenticated => 403,
                revocation_view_core::CurrentnessDecision::Admitted
                | revocation_view_core::CurrentnessDecision::GenerationTooOld
                | revocation_view_core::CurrentnessDecision::NotYetEffective
                | revocation_view_core::CurrentnessDecision::Expired
                | revocation_view_core::CurrentnessDecision::Incomplete => 503,
            };
            Err(super::AdmissionRejection {
                code: "fleet_revocation_view_untrusted".to_string(),
                http_status,
                message: alloc::format!(
                    "revocation view for source {} cannot certify operator {}: {reason:?}",
                    input.source_id,
                    input.actor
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
    Install(revocation_view_core::CompareAndSwapCommand),
    /// Candidate carries a strictly newer generation; advance stored view via CAS.
    Advance(revocation_view_core::CompareAndSwapCommand),
    /// Candidate is byte-identical to the currently stored canonical snapshot.
    ExactDuplicate,
}

// r[impl kiln.eco.core.authority.revocation]
/// Enforce monotonic `revocation_generation` watermark advancement for a source-bound
/// [`revocation_view_core::RevocationSnapshot`] via `revocation_view_core::plan_update`.
///
/// # Errors
/// Returns [`super::AdmissionRejection`] when the watermark cannot advance cleanly.
pub fn plan_revocation_watermark_update(
    candidate: revocation_view_core::RevocationSnapshot,
    observation: revocation_view_core::SnapshotObservation,
    current_rv: u64,
) -> Result<RevocationWatermarkDecision, super::AdmissionRejection> {
    match revocation_view_core::plan_update(candidate, observation) {
        revocation_view_core::UpdateDecision::Install(cmd) => {
            Ok(RevocationWatermarkDecision::Install(cmd))
        }
        revocation_view_core::UpdateDecision::Advance(cmd) => {
            Ok(RevocationWatermarkDecision::Advance(cmd))
        }
        revocation_view_core::UpdateDecision::ExactDuplicate => {
            Ok(RevocationWatermarkDecision::ExactDuplicate)
        }
        revocation_view_core::UpdateDecision::StaleGeneration => Err(super::AdmissionRejection {
            code: "fleet_revocation_watermark_stale".to_string(),
            http_status: 409,
            message: "candidate revocation generation regresses behind stored watermark"
                .to_string(),
            current_resource_version: current_rv,
        }),
        revocation_view_core::UpdateDecision::GenerationConflict => Err(super::AdmissionRejection {
            code: "fleet_revocation_generation_conflict".to_string(),
            http_status: 409,
            message:
                "candidate revocation snapshot conflicts with stored snapshot at equal generation"
                    .to_string(),
            current_resource_version: current_rv,
        }),
        revocation_view_core::UpdateDecision::StateUnavailable => Err(super::AdmissionRejection {
            code: "fleet_revocation_state_unavailable".to_string(),
            http_status: 503,
            message: "revocation snapshot storage observation unavailable".to_string(),
            current_resource_version: current_rv,
        }),
        revocation_view_core::UpdateDecision::VersionExhausted => Err(super::AdmissionRejection {
            code: "fleet_revocation_version_exhausted".to_string(),
            http_status: 409,
            message: "revocation snapshot version counter exhausted".to_string(),
            current_resource_version: current_rv,
        }),
    }
}
