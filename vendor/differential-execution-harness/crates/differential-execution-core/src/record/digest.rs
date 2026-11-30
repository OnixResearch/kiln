//! Canonical identity for one admitted normalized record.

const RECORD_IDENTITY_DOMAIN: &[u8] = b"differential-execution.observation.v1";
const EVENT_IDENTITY_DOMAIN: &[u8] = b"differential-execution.event.v1";
const EVENTS_IDENTITY_DOMAIN: &[u8] = b"differential-execution.events.v1";
const METADATA_IDENTITY_DOMAIN: &[u8] = b"differential-execution.metadata.v1";
const OPTIONAL_IDENTITY_DOMAIN: &[u8] = b"differential-execution.optional-outcome.v1";
const ABSENT_OUTCOME_TAG: &[u8] = b"absent";
const PRESENT_OUTCOME_TAG: &[u8] = b"present";

pub(crate) fn derive(
    observation: &crate::record::NormalizedObservation,
) -> Result<crate::digest::Identity, crate::digest::IdentityError> {
    let mut event_identities = alloc::vec::Vec::with_capacity(observation.events.len());
    for event in &observation.events {
        event_identities.push(crate::digest::Identity::derive(
            EVENT_IDENTITY_DOMAIN,
            &[
                event.class.as_bytes(),
                event.operation.as_bytes(),
                event.payload.as_bytes(),
            ],
        )?);
    }
    let event_parts: alloc::vec::Vec<&[u8]> = event_identities
        .iter()
        .map(|identity| identity.as_bytes().as_slice())
        .collect();
    let events = crate::digest::Identity::derive(EVENTS_IDENTITY_DOMAIN, &event_parts)?;
    let metadata_parts: alloc::vec::Vec<&[u8]> = observation
        .set_metadata
        .iter()
        .map(|identity| identity.as_bytes().as_slice())
        .collect();
    let metadata = crate::digest::Identity::derive(METADATA_IDENTITY_DOMAIN, &metadata_parts)?;
    let trap = match observation.trap {
        crate::record::OptionalOutcome::Absent => {
            crate::digest::Identity::derive(OPTIONAL_IDENTITY_DOMAIN, &[ABSENT_OUTCOME_TAG])?
        }
        crate::record::OptionalOutcome::Present(identity) => crate::digest::Identity::derive(
            OPTIONAL_IDENTITY_DOMAIN,
            &[PRESENT_OUTCOME_TAG, identity.as_bytes()],
        )?,
    };
    let interrupt = match observation.interrupt {
        crate::record::OptionalOutcome::Absent => {
            crate::digest::Identity::derive(OPTIONAL_IDENTITY_DOMAIN, &[ABSENT_OUTCOME_TAG])?
        }
        crate::record::OptionalOutcome::Present(identity) => crate::digest::Identity::derive(
            OPTIONAL_IDENTITY_DOMAIN,
            &[PRESENT_OUTCOME_TAG, identity.as_bytes()],
        )?,
    };
    debug_assert_eq!(event_identities.len(), observation.events.len());
    crate::digest::Identity::derive(
        RECORD_IDENTITY_DOMAIN,
        &[
            observation.case.as_bytes(),
            observation.profiles.backend_cohort.as_bytes(),
            observation.profiles.runtime_cohort.as_bytes(),
            observation.profiles.resources.as_bytes(),
            observation.profiles.adapter_contract.as_bytes(),
            observation.profiles.normalization.as_bytes(),
            observation.backend_implementation.as_bytes(),
            observation.adapter_implementation.as_bytes(),
            observation.value.schema.as_bytes(),
            &observation.value.bytes,
            events.as_bytes(),
            trap.as_bytes(),
            interrupt.as_bytes(),
            observation.resource.class.as_bytes(),
            observation.resource.detail.as_bytes(),
            observation.final_state.as_bytes(),
            metadata.as_bytes(),
        ],
    )
}
