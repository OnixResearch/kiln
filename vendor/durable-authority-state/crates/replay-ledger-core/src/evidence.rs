//! Metadata-only replay receipt projections.
// r[impl onix.authority_state.redacted_receipts]

const FORBIDDEN_LABELS: [&str; 5] = [
    "token",
    "private_key",
    "raw_nonce",
    "secret_payload",
    "backend_error",
];

/// Closed replay state class for receipts.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ReplayStateClass {
    /// Reservation exists.
    Reserved,
    /// Terminal outcome exists.
    Committed,
    /// Effect absence was proved.
    Cancelled,
    /// Effect outcome remains uncertain.
    Uncertain,
}

/// Metadata-only replay transition receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReplayReceipt {
    /// Complete scoped record digest.
    pub record_identity: crate::ReplayRecordIdentity,
    /// Replacement state class.
    pub state: ReplayStateClass,
    /// Replacement version.
    pub version: crate::RecordVersion,
    /// Explicit durability observation.
    pub durability: crate::DurabilityObservation,
}

/// Receipt projection failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptError {
    /// Persistence did not report an applied transition.
    TransitionNotApplied,
    /// A candidate external receipt label can carry bearer or secret data.
    ForbiddenLabel,
}

/// Project one applied replay transition into bounded metadata.
///
/// # Errors
/// Returns [`ReceiptError::TransitionNotApplied`] unless persistence reports an applied write.
pub fn project_receipt(
    record: crate::ReplayRecord,
    observation: crate::CommitObservation,
) -> Result<ReplayReceipt, ReceiptError> {
    let crate::CommitObservation::Applied {
        version,
        durability,
    } = observation
    else {
        return Err(ReceiptError::TransitionNotApplied);
    };
    Ok(ReplayReceipt {
        record_identity: record.identity(),
        state: classify_state(record.state()),
        version,
        durability,
    })
}

/// Reject external receipt schemas that add known bearer-data labels.
///
/// # Errors
/// Returns [`ReceiptError::ForbiddenLabel`] for a known sensitive label.
pub fn validate_receipt_labels(labels: &[&str]) -> Result<(), ReceiptError> {
    for label in labels {
        for forbidden in FORBIDDEN_LABELS {
            if label.contains(forbidden) {
                return Err(ReceiptError::ForbiddenLabel);
            }
        }
    }
    Ok(())
}

const fn classify_state(state: crate::ReplayState) -> ReplayStateClass {
    match state {
        crate::ReplayState::Reserved { .. } => ReplayStateClass::Reserved,
        crate::ReplayState::Committed { .. } => ReplayStateClass::Committed,
        crate::ReplayState::Cancelled { .. } => ReplayStateClass::Cancelled,
        crate::ReplayState::Uncertain { .. } => ReplayStateClass::Uncertain,
    }
}
