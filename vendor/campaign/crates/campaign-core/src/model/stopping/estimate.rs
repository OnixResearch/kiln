//! Advisory discovery estimate bound to a recorded stop.

const LABEL_DISCOVERY: &[u8] = b"stop-residual-discovery-v1";

/// Consumer-reported frequencies from a declared sampling regime.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiscoveryStatistics {
    /// All sightings, including repeat sightings, in the sampling window.
    pub sightings: u64,
    /// Distinct observations that appeared exactly once.
    pub singletons: u64,
    /// Distinct observations that appeared exactly twice.
    pub doubletons: u64,
}

/// Supplemental receipt for a recorded stop, not an exhaustive-search or success claim.
///
/// Counts are supplied by the consumer. Campaign cannot establish the sampling assumptions or
/// whether the estimate predicts any subsequent discovery, particularly under adaptive sampling.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResidualDiscoveryReceipt {
    /// Content identity binding the exact counts to the recorded stop and state.
    pub receipt_id: crate::identity::Id,
    /// Recorded stop identity.
    pub stop_id: crate::identity::Id,
    /// Exact state against which the report is projected.
    pub state_id: crate::identity::Id,
    /// Unverified consumer-reported frequencies.
    pub reported: DiscoveryStatistics,
}

impl ResidualDiscoveryReceipt {
    /// Good–Turing estimate of unseen probability mass as an exact `(numerator, denominator)`.
    #[must_use]
    pub const fn estimate(&self) -> (u64, u64) {
        (self.reported.singletons, self.reported.sightings)
    }
}

/// Projects optional discovery evidence after a recorded stop. Does not affect replay or stopping.
///
/// # Errors
///
/// Returns `InvalidStop` if there is no recorded stop and `InvalidReceiptClaim` for empty or
/// internally inconsistent counts.
// r[impl campaign.methodology.policy]
pub fn report_residual_discovery(
    state: &crate::frontier::FrontierState,
    reported: DiscoveryStatistics,
) -> crate::error::CampaignResult<ResidualDiscoveryReceipt> {
    let stop = state
        .stopped()
        .ok_or(crate::error::CampaignError::InvalidStop)?;
    validate_frequencies(reported)?;
    debug_assert!(reported.singletons <= reported.sightings);
    debug_assert_eq!(stop.stop_id.kind, crate::identity::IdKind::Stop);
    let receipt_id = crate::identity::derive_id_with(
        crate::identity::IdKind::Receipt,
        LABEL_DISCOVERY,
        |writer| {
            Ok(writer
                .id(stop.campaign_id)
                .id(stop.stop_id)
                .id(state.state_id())
                .u64(reported.sightings)
                .u64(reported.singletons)
                .u64(reported.doubletons))
        },
    )?;
    Ok(ResidualDiscoveryReceipt {
        receipt_id,
        stop_id: stop.stop_id,
        state_id: state.state_id(),
        reported,
    })
}

const fn validate_frequencies(reported: DiscoveryStatistics) -> crate::error::CampaignResult<()> {
    if reported.sightings > 0 && matches!(remaining_sightings(reported), Some(0 | 3..)) {
        Ok(())
    } else {
        Err(crate::error::CampaignError::InvalidReceiptClaim)
    }
}

const fn remaining_sightings(reported: DiscoveryStatistics) -> Option<u64> {
    let Some(doubled) = reported.doubletons.checked_mul(2) else {
        return None;
    };
    let Some(accounted) = reported.singletons.checked_add(doubled) else {
        return None;
    };
    reported.sightings.checked_sub(accounted)
}
