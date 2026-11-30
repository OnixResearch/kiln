//! Metadata-only receipt projections and claim validation.

const ADMISSION_RECEIPT_DOMAIN: &str = "bounded-observability.admission-receipt.v1";
const DELIVERY_RECEIPT_DOMAIN: &str = "bounded-observability.delivery-receipt.v1";

/// Admission disposition recorded without field values.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionDisposition {
    /// Envelope was admitted.
    Admitted,
    /// Envelope was admitted through the overflow series.
    Coalesced,
    /// Envelope was sampled out.
    SampledOut,
}

/// Allowed and forbidden external receipt claims.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptClaim {
    /// Shape and profile admission occurred.
    ProfileAdmission,
    /// A bounded exporter observation occurred.
    AdapterObservation,
    /// Forbidden product-health claim.
    ProductHealthy,
    /// Forbidden behavioral-correctness claim.
    BehavioralCorrectness,
    /// Forbidden release-readiness claim.
    ReleaseReady,
    /// Forbidden remote-retention claim.
    RemoteRetention,
}

/// External receipt draft before claim-boundary validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReceiptDraft {
    /// Declared claims.
    pub claims: alloc::vec::Vec<ReceiptClaim>,
    /// True when raw payload material is present.
    pub has_raw_payload: bool,
    /// True when secret material is present.
    pub has_secret: bool,
}

/// Receipt validation failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReceiptError {
    /// Raw payload material is present.
    RawPayload,
    /// Secret material is present.
    Secret,
    /// Claim exceeds the component boundary.
    Overclaim,
    /// Count arithmetic overflowed.
    ArithmeticOverflow,
    /// Identity framing failed.
    Identity(bounded_observability_identity::IdentityError),
}

impl From<bounded_observability_identity::IdentityError> for ReceiptError {
    fn from(error: bounded_observability_identity::IdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Metadata-only admission receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AdmissionReceipt {
    /// Receipt identity.
    pub receipt_identity: bounded_observability_identity::Identity,
    /// Profile identity.
    pub profile_identity: bounded_observability_identity::Identity,
    /// Envelope identity.
    pub envelope_identity: bounded_observability_identity::Identity,
    /// Selected series identity.
    pub series_identity: bounded_observability_identity::Identity,
    /// Sampling decision identity.
    pub sampling_identity: bounded_observability_identity::Identity,
    /// Admission disposition.
    pub disposition: AdmissionDisposition,
    /// Source field count.
    pub field_count: u32,
    /// Removed or projected field count.
    pub redacted_field_count: u32,
    /// Bounded safe-envelope bytes.
    pub safe_bytes: u64,
}

/// Parts for an admission receipt projection.
#[derive(Clone, Copy)]
pub(crate) struct AdmissionReceiptParts {
    pub profile_identity: bounded_observability_identity::Identity,
    pub envelope_identity: bounded_observability_identity::Identity,
    pub series_identity: bounded_observability_identity::Identity,
    pub sampling_identity: bounded_observability_identity::Identity,
    pub disposition: AdmissionDisposition,
    pub field_count: u32,
    pub redacted_field_count: u32,
    pub safe_bytes: u64,
}

/// Metadata-only delivery receipt.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeliveryReceipt {
    /// Receipt identity.
    pub receipt_identity: bounded_observability_identity::Identity,
    /// Batch identity.
    pub batch_identity: bounded_observability_identity::Identity,
    /// Exporter identity.
    pub exporter_identity: bounded_observability_identity::Identity,
    /// Exported member count.
    pub delivered_count: u32,
    /// Failed member count.
    pub failed_count: u32,
    /// Unknown-delivery member count.
    pub unknown_count: u32,
    /// True when mandatory completion is blocked.
    pub blocks_completion: bool,
}

/// Validates an external receipt draft against metadata-only claims.
///
/// # Errors
///
/// Returns [`ReceiptError`] when the draft contains raw material, secrets, or
/// an authority claim that this component does not own.
pub fn validate_draft(draft: &ReceiptDraft) -> Result<(), ReceiptError> {
    if draft.has_raw_payload {
        return Err(ReceiptError::RawPayload);
    }
    if draft.has_secret {
        return Err(ReceiptError::Secret);
    }
    if draft.claims.iter().copied().any(claim_is_forbidden) {
        return Err(ReceiptError::Overclaim);
    }
    Ok(())
}

pub(crate) fn admission_receipt(
    parts: AdmissionReceiptParts,
) -> Result<AdmissionReceipt, ReceiptError> {
    debug_assert!(parts.redacted_field_count <= parts.field_count);
    debug_assert!(parts.safe_bytes > 0);
    let field_count = parts.field_count.to_le_bytes();
    let redacted_count = parts.redacted_field_count.to_le_bytes();
    let safe_bytes = parts.safe_bytes.to_le_bytes();
    let disposition = admission_label(parts.disposition);
    let receipt_identity = bounded_observability_identity::Identity::derive(
        ADMISSION_RECEIPT_DOMAIN,
        &[
            parts.profile_identity.as_bytes(),
            parts.envelope_identity.as_bytes(),
            parts.series_identity.as_bytes(),
            parts.sampling_identity.as_bytes(),
            disposition,
            &field_count,
            &redacted_count,
            &safe_bytes,
        ],
    )?;
    Ok(AdmissionReceipt {
        receipt_identity,
        profile_identity: parts.profile_identity,
        envelope_identity: parts.envelope_identity,
        series_identity: parts.series_identity,
        sampling_identity: parts.sampling_identity,
        disposition: parts.disposition,
        field_count: parts.field_count,
        redacted_field_count: parts.redacted_field_count,
        safe_bytes: parts.safe_bytes,
    })
}

pub(crate) fn delivery_receipt(
    batch_identity: bounded_observability_identity::Identity,
    exporter_identity: bounded_observability_identity::Identity,
    counts: DeliveryCounts,
    blocks_completion: bool,
) -> Result<DeliveryReceipt, ReceiptError> {
    let undelivered_member_count = counts
        .failed
        .checked_add(counts.unknown)
        .ok_or(ReceiptError::ArithmeticOverflow)?;
    let classified_member_count = counts
        .delivered
        .checked_add(undelivered_member_count)
        .ok_or(ReceiptError::ArithmeticOverflow)?;
    if blocks_completion {
        debug_assert!(undelivered_member_count > 0);
    }
    debug_assert!(classified_member_count >= undelivered_member_count);
    let delivered_count = counts.delivered.to_le_bytes();
    let failed_count = counts.failed.to_le_bytes();
    let unknown_count = counts.unknown.to_le_bytes();
    let blocking = [u8::from(blocks_completion)];
    let receipt_identity = bounded_observability_identity::Identity::derive(
        DELIVERY_RECEIPT_DOMAIN,
        &[
            batch_identity.as_bytes(),
            exporter_identity.as_bytes(),
            &delivered_count,
            &failed_count,
            &unknown_count,
            &blocking,
        ],
    )?;
    Ok(DeliveryReceipt {
        receipt_identity,
        batch_identity,
        exporter_identity,
        delivered_count: counts.delivered,
        failed_count: counts.failed,
        unknown_count: counts.unknown,
        blocks_completion,
    })
}

/// Internal delivery counts.
#[derive(Clone, Copy)]
pub(crate) struct DeliveryCounts {
    pub delivered: u32,
    pub failed: u32,
    pub unknown: u32,
}

const fn claim_is_forbidden(claim: ReceiptClaim) -> bool {
    match claim {
        ReceiptClaim::ProfileAdmission | ReceiptClaim::AdapterObservation => false,
        ReceiptClaim::ProductHealthy
        | ReceiptClaim::BehavioralCorrectness
        | ReceiptClaim::ReleaseReady
        | ReceiptClaim::RemoteRetention => true,
    }
}

const fn admission_label(disposition: AdmissionDisposition) -> &'static [u8] {
    match disposition {
        AdmissionDisposition::Admitted => b"admitted",
        AdmissionDisposition::Coalesced => b"coalesced",
        AdmissionDisposition::SampledOut => b"sampled-out",
    }
}
