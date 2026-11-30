//! Metadata-only revocation receipt projections.

const FORBIDDEN_LABELS: [&str; 5] = [
    "token",
    "private_key",
    "raw_nonce",
    "secret_payload",
    "backend_error",
];

/// Metadata-only revocation update receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RevocationReceipt {
    /// Source identity digest.
    pub source: crate::SourceDigest,
    /// Source generation.
    pub generation: crate::SourceGeneration,
    /// Number of canonical entries.
    pub entry_count: u32,
    /// Canonical snapshot identity.
    pub snapshot_identity: crate::SnapshotIdentity,
    /// Stored version.
    pub version: crate::SnapshotVersion,
    /// Currentness at explicit receipt evaluation time.
    pub currentness: crate::CurrentnessDecision,
    /// Explicit durability observation.
    pub durability: crate::DurabilityObservation,
}

/// Receipt projection failure.
#[doc = "`durable_authority_state_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReceiptError {
    /// Persistence did not report an applied update.
    UpdateNotApplied,
    /// Canonical entry count does not fit the bounded receipt.
    EntryCountTooLarge,
    /// Candidate external receipt label can carry bearer data.
    ForbiddenLabel,
}

/// Project one applied update into bounded metadata.
///
/// # Errors
/// Returns [`ReceiptError`] unless the update applied and its entry count fits.
pub fn project_receipt(
    stored: &crate::StoredSnapshot,
    currentness: crate::CurrentnessDecision,
    observation: crate::CommitObservation,
) -> Result<RevocationReceipt, ReceiptError> {
    debug_assert!(stored.snapshot().effective_from() <= stored.snapshot().expires_at());
    let crate::CommitObservation::Applied {
        version,
        durability,
    } = observation
    else {
        return Err(ReceiptError::UpdateNotApplied);
    };
    let snapshot = stored.snapshot();
    let entry_count =
        u32::try_from(snapshot.entries().len()).map_err(|_| ReceiptError::EntryCountTooLarge)?;
    Ok(RevocationReceipt {
        source: snapshot.source(),
        generation: snapshot.generation(),
        entry_count,
        snapshot_identity: snapshot.identity(),
        version,
        currentness,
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
