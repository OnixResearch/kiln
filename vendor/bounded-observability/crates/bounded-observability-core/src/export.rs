//! Bounded batch and exporter-observation classification.

const BATCH_IDENTITY_DOMAIN: &str = "bounded-observability.batch.v1";
const ADJACENT_WINDOW_SIZE: usize = 2;

/// Stable exporter failure class without vendor payloads.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExporterFailureClass {
    /// Exporter is unavailable.
    Unavailable,
    /// Export deadline elapsed.
    Timeout,
    /// Exporter rejected the bounded batch.
    Rejected,
    /// Transport ended with an uncertain result.
    TransportUnknown,
}

/// Bounded batch that contains only safe envelopes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdmittedBatch {
    batch_identity: bounded_observability_identity::Identity,
    members: alloc::vec::Vec<crate::model::SafeEnvelope>,
    safe_bytes: u64,
}

impl AdmittedBatch {
    /// Builds a bounded batch from already admitted envelopes.
    ///
    /// # Errors
    ///
    /// Returns [`DeliveryError`] for an empty, duplicate, or over-bound batch.
    pub fn new(
        members: alloc::vec::Vec<crate::model::SafeEnvelope>,
        max_members: u32,
        max_bytes: u64,
    ) -> Result<Self, DeliveryError> {
        validate_batch_bounds(members.as_slice(), max_members, max_bytes)?;
        let batch_identity = batch_identity(members.as_slice())?;
        let safe_bytes = batch_bytes(members.as_slice())?;
        Ok(Self {
            batch_identity,
            members,
            safe_bytes,
        })
    }

    /// Returns the canonical batch identity.
    #[must_use]
    pub const fn batch_identity(&self) -> bounded_observability_identity::Identity {
        self.batch_identity
    }

    /// Returns safe batch members.
    #[must_use]
    pub fn members(&self) -> &[crate::model::SafeEnvelope] {
        self.members.as_slice()
    }

    /// Returns total safe bytes.
    #[must_use]
    pub const fn safe_bytes(&self) -> u64 {
        self.safe_bytes
    }
}

/// Explicit bounded exporter observation from a shell adapter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterObservation {
    /// Exporter identity.
    pub exporter_identity: bounded_observability_identity::Identity,
    /// Members observed as exported.
    pub exported_members: alloc::vec::Vec<bounded_observability_identity::Identity>,
    /// Members observed as failed.
    pub failed_members: alloc::vec::Vec<bounded_observability_identity::Identity>,
    /// True when the exporter observation is terminal.
    pub is_terminal: bool,
    /// Optional bounded failure class.
    pub failure_class: Option<ExporterFailureClass>,
}

/// Per-member delivery status.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryStatus {
    /// Exporter observed acceptance of this member.
    Exported,
    /// Exporter observed failure for this member.
    ExporterFailed,
    /// No terminal observation exists for this member.
    DeliveryUnknown,
}

/// One classified member.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemberDelivery {
    /// Envelope identity.
    pub envelope_identity: bounded_observability_identity::Identity,
    /// Bounded status.
    pub status: DeliveryStatus,
}

/// Consumer completion decision.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CompletionDecision {
    /// Consumer operation may continue.
    Continue,
    /// Mandatory evidence delivery blocks completion.
    BlockingFailure,
}

/// Complete classified delivery result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DeliveryOutcome {
    /// Per-member statuses.
    pub members: alloc::vec::Vec<MemberDelivery>,
    /// Completion decision.
    pub completion: CompletionDecision,
    /// Metadata-only delivery receipt.
    pub receipt: crate::evidence::DeliveryReceipt,
}

/// Batch or exporter-observation failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeliveryError {
    /// Batch or configured bound is empty.
    EmptyBatch,
    /// Batch exceeds member or byte limit.
    BatchOverBound,
    /// Batch contains a duplicate envelope identity.
    DuplicateMember,
    /// Export observation contains an unknown member.
    UnknownObservedMember,
    /// Export observation contains a duplicate member.
    DuplicateObservedMember,
    /// One member is both exported and failed.
    ConflictingObservation,
    /// Count or byte arithmetic overflowed.
    ArithmeticOverflow,
    /// `bounded_observability_identity::Identity` framing failed.
    Identity(bounded_observability_identity::IdentityError),
    /// Receipt projection failed.
    Receipt(crate::evidence::ReceiptError),
}

impl From<bounded_observability_identity::IdentityError> for DeliveryError {
    fn from(error: bounded_observability_identity::IdentityError) -> Self {
        Self::Identity(error)
    }
}

impl From<crate::evidence::ReceiptError> for DeliveryError {
    fn from(error: crate::evidence::ReceiptError) -> Self {
        Self::Receipt(error)
    }
}

/// Classifies complete, partial, failed, and unknown exporter observations.
///
/// # Errors
///
/// Returns [`DeliveryError`] when observation membership is malformed or
/// metadata receipt construction fails.
pub fn classify(
    batch: &AdmittedBatch,
    observation: &AdapterObservation,
    class: crate::policy::ObservationClass,
) -> Result<DeliveryOutcome, DeliveryError> {
    validate_observation(batch, observation)?;
    debug_assert!(!batch.members.is_empty());
    debug_assert!(batch.safe_bytes > 0);
    let members = batch
        .members
        .iter()
        .map(|envelope| classify_member(envelope.envelope_identity(), observation))
        .collect::<alloc::vec::Vec<_>>();
    let counts = delivery_counts(members.as_slice())?;
    let is_completion_blocked = class == crate::policy::ObservationClass::MandatoryEvidence
        && members
            .iter()
            .any(|member| member.status != DeliveryStatus::Exported);
    let completion = if is_completion_blocked {
        CompletionDecision::BlockingFailure
    } else {
        CompletionDecision::Continue
    };
    let receipt = crate::evidence::delivery_receipt(
        batch.batch_identity,
        observation.exporter_identity,
        counts,
        is_completion_blocked,
    )?;
    Ok(DeliveryOutcome {
        members,
        completion,
        receipt,
    })
}

fn validate_batch_bounds(
    members: &[crate::model::SafeEnvelope],
    max_members: u32,
    max_bytes: u64,
) -> Result<(), DeliveryError> {
    if members.is_empty() || max_members == 0 || max_bytes == 0 {
        return Err(DeliveryError::EmptyBatch);
    }
    debug_assert!(!members.is_empty());
    debug_assert!(max_members > 0);
    let member_count = u32::try_from(members.len()).map_err(|_| DeliveryError::BatchOverBound)?;
    if member_count > max_members {
        return Err(DeliveryError::BatchOverBound);
    }
    if batch_bytes(members)? > max_bytes {
        return Err(DeliveryError::BatchOverBound);
    }
    let mut identities = members
        .iter()
        .map(crate::model::SafeEnvelope::envelope_identity)
        .collect::<alloc::vec::Vec<_>>();
    identities.sort_unstable();
    if identities
        .windows(ADJACENT_WINDOW_SIZE)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(DeliveryError::DuplicateMember);
    }
    Ok(())
}

fn validate_observation(
    batch: &AdmittedBatch,
    observation: &AdapterObservation,
) -> Result<(), DeliveryError> {
    validate_observed_set(batch, observation.exported_members.as_slice())?;
    validate_observed_set(batch, observation.failed_members.as_slice())?;
    if observation
        .exported_members
        .iter()
        .any(|identity| observation.failed_members.contains(identity))
    {
        return Err(DeliveryError::ConflictingObservation);
    }
    Ok(())
}

pub(crate) fn validate_observed_set(
    batch: &AdmittedBatch,
    observed: &[bounded_observability_identity::Identity],
) -> Result<(), DeliveryError> {
    if observed.iter().any(|identity| {
        !batch
            .members
            .iter()
            .any(|member| member.envelope_identity() == *identity)
    }) {
        return Err(DeliveryError::UnknownObservedMember);
    }
    let mut identities = observed.to_vec();
    identities.sort_unstable();
    if identities
        .windows(ADJACENT_WINDOW_SIZE)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(DeliveryError::DuplicateObservedMember);
    }
    Ok(())
}

fn classify_member(
    envelope_identity: bounded_observability_identity::Identity,
    observation: &AdapterObservation,
) -> MemberDelivery {
    let status = if observation.exported_members.contains(&envelope_identity) {
        DeliveryStatus::Exported
    } else if observation.failed_members.contains(&envelope_identity) {
        DeliveryStatus::ExporterFailed
    } else {
        DeliveryStatus::DeliveryUnknown
    };
    MemberDelivery {
        envelope_identity,
        status,
    }
}

fn delivery_counts(
    members: &[MemberDelivery],
) -> Result<crate::evidence::DeliveryCounts, DeliveryError> {
    let delivered_count = members
        .iter()
        .filter(|member| member.status == DeliveryStatus::Exported)
        .count();
    let failed_count = members
        .iter()
        .filter(|member| member.status == DeliveryStatus::ExporterFailed)
        .count();
    let unknown_count = members
        .iter()
        .filter(|member| member.status == DeliveryStatus::DeliveryUnknown)
        .count();
    let classified_items = delivered_count
        .checked_add(failed_count)
        .and_then(|items| items.checked_add(unknown_count))
        .ok_or(DeliveryError::ArithmeticOverflow)?;
    debug_assert!(delivered_count <= members.len());
    debug_assert_eq!(classified_items, members.len());
    Ok(crate::evidence::DeliveryCounts {
        delivered: u32::try_from(delivered_count).map_err(|_| DeliveryError::ArithmeticOverflow)?,
        failed: u32::try_from(failed_count).map_err(|_| DeliveryError::ArithmeticOverflow)?,
        unknown: u32::try_from(unknown_count).map_err(|_| DeliveryError::ArithmeticOverflow)?,
    })
}

fn batch_bytes(members: &[crate::model::SafeEnvelope]) -> Result<u64, DeliveryError> {
    let mut total = 0_u64;
    for member in members {
        total = total
            .checked_add(member.estimated_bytes())
            .ok_or(DeliveryError::ArithmeticOverflow)?;
    }
    Ok(total)
}

fn batch_identity(
    members: &[crate::model::SafeEnvelope],
) -> Result<bounded_observability_identity::Identity, DeliveryError> {
    let identities = members
        .iter()
        .map(crate::model::SafeEnvelope::envelope_identity)
        .collect::<alloc::vec::Vec<_>>();
    let parts = identities
        .iter()
        .map(|identity| identity.as_bytes().as_slice())
        .collect::<alloc::vec::Vec<_>>();
    Ok(bounded_observability_identity::Identity::derive(
        BATCH_IDENTITY_DOMAIN,
        parts.as_slice(),
    )?)
}
