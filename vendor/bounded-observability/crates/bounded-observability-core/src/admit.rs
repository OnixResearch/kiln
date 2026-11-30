//! Redaction-first envelope admission.

const ADJACENT_WINDOW_SIZE: usize = 2;

/// Explicit observations required for admission.
#[derive(Clone, Copy, Debug)]
pub struct AdmissionContext<'a> {
    /// Complete active-series observation.
    pub cardinality: Option<&'a crate::series::CardinalityObservation>,
    /// Explicit entropy identities for threshold sampling.
    pub sampling_entropy: Option<crate::select::SamplingEntropy>,
}

/// Successful or loss-visible admission outcome.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AdmissionOutcome {
    /// Envelope is admitted under its candidate series.
    Admitted {
        /// Safe envelope that can enter a sink.
        envelope: crate::model::SafeEnvelope,
        /// Metadata-only admission receipt.
        receipt: crate::evidence::AdmissionReceipt,
    },
    /// Envelope is admitted under a profile-owned overflow series.
    Coalesced {
        /// Safe envelope that can enter a sink.
        envelope: crate::model::SafeEnvelope,
        /// Metadata-only admission receipt.
        receipt: crate::evidence::AdmissionReceipt,
    },
    /// Envelope was safely projected and then sampled out.
    SampledOut {
        /// Metadata-only sampled-out receipt.
        receipt: crate::evidence::AdmissionReceipt,
    },
}

/// Admission failure before buffering.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdmissionError {
    /// `crate::policy::Profile` validation failed.
    Profile(crate::policy::ProfileError),
    /// Envelope schema does not match the profile schema.
    UnsupportedVersion,
    /// Envelope variant does not match the closed profile.
    VariantMismatch,
    /// Body name is empty or over bound.
    InvalidBodyName,
    /// Envelope has too many fields.
    TooManyFields,
    /// Field name is duplicated.
    DuplicateField,
    /// Field is absent from the closed profile.
    UnknownField,
    /// Field type does not match its rule.
    WrongFieldType,
    /// Source field exceeds its byte bound.
    FieldOverBound,
    /// A forbidden field is present.
    ForbiddenField,
    /// Projected envelope exceeds its byte bound.
    EnvelopeOverBound,
    /// Count or byte arithmetic overflowed.
    ArithmeticOverflow,
    /// Cardinality observation or decision failed.
    Cardinality(crate::series::CardinalityError),
    /// New series was denied at the active-series limit.
    CardinalityDenied,
    /// Sampling failed.
    Sampling(crate::select::SamplingError),
    /// Receipt projection failed.
    Receipt(crate::evidence::ReceiptError),
    /// `bounded_observability_identity::Identity` framing failed.
    Identity(bounded_observability_identity::IdentityError),
}

impl From<crate::policy::ProfileError> for AdmissionError {
    fn from(error: crate::policy::ProfileError) -> Self {
        Self::Profile(error)
    }
}

impl From<crate::series::CardinalityError> for AdmissionError {
    fn from(error: crate::series::CardinalityError) -> Self {
        Self::Cardinality(error)
    }
}

impl From<crate::select::SamplingError> for AdmissionError {
    fn from(error: crate::select::SamplingError) -> Self {
        Self::Sampling(error)
    }
}

impl From<crate::evidence::ReceiptError> for AdmissionError {
    fn from(error: crate::evidence::ReceiptError) -> Self {
        Self::Receipt(error)
    }
}

impl From<bounded_observability_identity::IdentityError> for AdmissionError {
    fn from(error: bounded_observability_identity::IdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Applies closed-profile admission before any queue or sink insertion.
///
/// # Errors
///
/// Returns [`AdmissionError`] when shape, sensitivity, redaction, bounds,
/// cardinality, sampling, receipt, or identity checks fail.
pub fn evaluate(
    profile: &crate::policy::Profile,
    draft: &crate::model::EnvelopeDraft,
    context: AdmissionContext<'_>,
) -> Result<AdmissionOutcome, AdmissionError> {
    profile.validate()?;
    validate_envelope_shape(profile, draft)?;
    debug_assert_eq!(draft.schema_version, profile.schema_version);
    debug_assert_eq!(draft.body.kind(), profile.envelope_kind);
    let projected = crate::projection::project_fields(profile, draft)?;
    let cardinality = crate::series::evaluate(
        profile,
        projected.candidate_series_identity,
        context.cardinality,
    )?;
    let selected_series = selected_series(cardinality)?;
    let sampling = crate::select::evaluate(
        profile.sampling,
        crate::select::SamplingInput {
            profile_identity: profile.profile_identity,
            subject_identity: draft.subject_identity,
            operation_identity: draft.operation_identity,
            envelope_identity: projected.envelope_identity,
        },
        context.sampling_entropy,
    )?;
    finalize(Finalization {
        profile,
        draft,
        projected,
        cardinality,
        selected_series,
        sampling,
    })
}

fn validate_envelope_shape(
    profile: &crate::policy::Profile,
    draft: &crate::model::EnvelopeDraft,
) -> Result<(), AdmissionError> {
    if draft.schema_version != profile.schema_version {
        return Err(AdmissionError::UnsupportedVersion);
    }
    if draft.body.kind() != profile.envelope_kind {
        return Err(AdmissionError::VariantMismatch);
    }
    validate_body_name(profile, draft.body.name())?;
    let field_count =
        u32::try_from(draft.fields.len()).map_err(|_| AdmissionError::TooManyFields)?;
    if field_count > profile.limits.max_fields {
        return Err(AdmissionError::TooManyFields);
    }
    let mut names = draft
        .fields
        .iter()
        .map(|field| field.name.as_str())
        .collect::<alloc::vec::Vec<_>>();
    names.sort_unstable();
    if names
        .windows(ADJACENT_WINDOW_SIZE)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(AdmissionError::DuplicateField);
    }
    debug_assert_eq!(draft.schema_version, profile.schema_version);
    debug_assert_eq!(draft.body.kind(), profile.envelope_kind);
    Ok(())
}

fn validate_body_name(
    profile: &crate::policy::Profile,
    body_name: &str,
) -> Result<(), AdmissionError> {
    let byte_count = u32::try_from(body_name.len()).map_err(|_| AdmissionError::InvalidBodyName)?;
    if body_name.is_empty() {
        return Err(AdmissionError::InvalidBodyName);
    }
    if byte_count > profile.limits.max_name_bytes {
        return Err(AdmissionError::InvalidBodyName);
    }
    Ok(())
}

const fn selected_series(
    decision: crate::series::CardinalityDecision,
) -> Result<bounded_observability_identity::Identity, AdmissionError> {
    match decision {
        crate::series::CardinalityDecision::Existing { series_identity }
        | crate::series::CardinalityDecision::New { series_identity }
        | crate::series::CardinalityDecision::Coalesced {
            series_identity, ..
        } => Ok(series_identity),
        crate::series::CardinalityDecision::Denied { .. } => Err(AdmissionError::CardinalityDenied),
    }
}

struct Finalization<'a> {
    profile: &'a crate::policy::Profile,
    draft: &'a crate::model::EnvelopeDraft,
    projected: crate::projection::ProjectedEnvelope,
    cardinality: crate::series::CardinalityDecision,
    selected_series: bounded_observability_identity::Identity,
    sampling: crate::select::SamplingDecision,
}

fn finalize(input: Finalization<'_>) -> Result<AdmissionOutcome, AdmissionError> {
    let Finalization {
        profile,
        draft,
        projected,
        cardinality,
        selected_series,
        sampling,
    } = input;
    debug_assert!(projected.safe_bytes <= profile.limits.max_envelope_bytes);
    debug_assert!(projected.redacted_field_count <= projected.source_field_count);
    let sampling_identity = match sampling {
        crate::select::SamplingDecision::Selected { decision_identity }
        | crate::select::SamplingDecision::SampledOut { decision_identity } => decision_identity,
    };
    let disposition = admission_disposition(cardinality, sampling);
    let receipt = crate::evidence::admission_receipt(crate::evidence::AdmissionReceiptParts {
        profile_identity: profile.profile_identity,
        envelope_identity: projected.envelope_identity,
        series_identity: selected_series,
        sampling_identity,
        disposition,
        field_count: projected.source_field_count,
        redacted_field_count: projected.redacted_field_count,
        safe_bytes: projected.safe_bytes,
    })?;
    if matches!(sampling, crate::select::SamplingDecision::SampledOut { .. }) {
        return Ok(AdmissionOutcome::SampledOut { receipt });
    }
    let envelope = crate::model::SafeEnvelope::admitted(crate::model::SafeEnvelopeParts {
        schema_version: draft.schema_version,
        subject_identity: draft.subject_identity,
        operation_identity: draft.operation_identity,
        profile_identity: profile.profile_identity,
        envelope_identity: projected.envelope_identity,
        series_identity: selected_series,
        observed_tick: draft.observed_tick,
        body: draft.body.clone(),
        fields: projected.safe_fields,
        estimated_bytes: projected.safe_bytes,
        redacted_field_count: projected.redacted_field_count,
    });
    if matches!(
        cardinality,
        crate::series::CardinalityDecision::Coalesced { .. }
    ) {
        Ok(AdmissionOutcome::Coalesced { envelope, receipt })
    } else {
        Ok(AdmissionOutcome::Admitted { envelope, receipt })
    }
}

const fn admission_disposition(
    cardinality: crate::series::CardinalityDecision,
    sampling: crate::select::SamplingDecision,
) -> crate::evidence::AdmissionDisposition {
    if matches!(sampling, crate::select::SamplingDecision::SampledOut { .. }) {
        return crate::evidence::AdmissionDisposition::SampledOut;
    }
    if matches!(
        cardinality,
        crate::series::CardinalityDecision::Coalesced { .. }
    ) {
        crate::evidence::AdmissionDisposition::Coalesced
    } else {
        crate::evidence::AdmissionDisposition::Admitted
    }
}
