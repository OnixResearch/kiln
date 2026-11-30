//! Deterministic snapshot identity framing.

const DOMAIN: &[u8] = b"onix.revocation-view.snapshot.v1";
const COMPLETE_TAG: u8 = 1;
const PARTIAL_TAG: u8 = 2;
const VERIFIED_TAG: u8 = 1;
const UNVERIFIED_TAG: u8 = 2;
const REJECTED_TAG: u8 = 3;

pub(super) struct Fields<'a> {
    pub(super) source: crate::SourceDigest,
    pub(super) generation: crate::SourceGeneration,
    pub(super) observed_at: crate::UnixTime,
    pub(super) effective_from: crate::UnixTime,
    pub(super) expires_at: crate::UnixTime,
    pub(super) completeness: crate::CompletenessObservation,
    pub(super) authenticity: crate::AuthenticityObservation,
    pub(super) entries: &'a [crate::RevocationEntryDigest],
}

#[allow(
    unknown_lints,
    concrete_construction_in_core,
    reason = "the local BLAKE3 state is a pure identity computation, not an external resource"
)]
pub(super) fn derive(
    fields: &Fields<'_>,
) -> Result<crate::SnapshotIdentity, crate::AdmissionError> {
    debug_assert!(fields.effective_from <= fields.expires_at);
    debug_assert!(fields.entries.windows(2).all(|pair| pair[0] < pair[1]));
    let count = u64::try_from(fields.entries.len())
        .map_err(|_| crate::AdmissionError::InventoryTooLarge)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(DOMAIN);
    hasher.update(fields.source.as_bytes());
    hasher.update(&fields.generation.get().to_le_bytes());
    hasher.update(&fields.observed_at.as_seconds().to_le_bytes());
    hasher.update(&fields.effective_from.as_seconds().to_le_bytes());
    hasher.update(&fields.expires_at.as_seconds().to_le_bytes());
    hasher.update(&[completeness_tag(fields.completeness)]);
    hasher.update(&[authenticity_tag(fields.authenticity)]);
    hasher.update(&count.to_le_bytes());
    for entry in fields.entries {
        hasher.update(entry.as_bytes());
    }
    Ok(crate::SnapshotIdentity::from_hash(
        *hasher.finalize().as_bytes(),
    ))
}

const fn completeness_tag(value: crate::CompletenessObservation) -> u8 {
    match value {
        crate::CompletenessObservation::Complete => COMPLETE_TAG,
        crate::CompletenessObservation::Partial => PARTIAL_TAG,
    }
}

const fn authenticity_tag(value: crate::AuthenticityObservation) -> u8 {
    match value {
        crate::AuthenticityObservation::Verified => VERIFIED_TAG,
        crate::AuthenticityObservation::Unverified => UNVERIFIED_TAG,
        crate::AuthenticityObservation::Rejected => REJECTED_TAG,
    }
}
