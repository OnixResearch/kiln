//! Deterministic active-series admission.

const COALESCED_SERIES_DOMAIN: &str = "bounded-observability.coalesced-series.v1";
const ADJACENT_WINDOW_SIZE: usize = 2;

/// Explicit active-series observation supplied by the shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CardinalityObservation {
    /// `bounded_observability_identity::Identity` of the complete supplied inventory.
    pub inventory_identity: bounded_observability_identity::Identity,
    /// `bounded_observability_identity::Identity` of the observation window.
    pub window_identity: bounded_observability_identity::Identity,
    /// Active series in the observed window.
    pub active_series: alloc::vec::Vec<bounded_observability_identity::Identity>,
}

/// Active-series admission result.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardinalityDecision {
    /// The series already exists.
    Existing {
        /// Existing series identity.
        series_identity: bounded_observability_identity::Identity,
    },
    /// The series is new and below the limit.
    New {
        /// New series identity.
        series_identity: bounded_observability_identity::Identity,
    },
    /// The new series must use a profile-owned overflow series.
    Coalesced {
        /// Original candidate series.
        candidate_identity: bounded_observability_identity::Identity,
        /// Selected overflow series.
        series_identity: bounded_observability_identity::Identity,
    },
    /// The new series is denied at the limit.
    Denied {
        /// Denied series identity.
        series_identity: bounded_observability_identity::Identity,
    },
}

/// Cardinality evaluation failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardinalityError {
    /// Profile invariants are invalid.
    InvalidProfile,
    /// Required active-series inventory is absent.
    MissingObservation,
    /// Inventory exceeds the declared observation bound.
    InventoryOverBound,
    /// Inventory contains duplicate series identities.
    DuplicateSeries,
    /// `bounded_observability_identity::Identity` framing failed.
    Identity(bounded_observability_identity::IdentityError),
}

impl From<bounded_observability_identity::IdentityError> for CardinalityError {
    fn from(error: bounded_observability_identity::IdentityError) -> Self {
        Self::Identity(error)
    }
}

/// Evaluates a candidate series against a complete supplied inventory.
///
/// # Errors
///
/// Returns [`CardinalityError`] when the observation is absent, malformed, or
/// over its explicit bound.
pub fn evaluate(
    profile: &crate::policy::Profile,
    candidate_identity: bounded_observability_identity::Identity,
    observation: Option<&CardinalityObservation>,
) -> Result<CardinalityDecision, CardinalityError> {
    if profile.validate().is_err() {
        return Err(CardinalityError::InvalidProfile);
    }
    let observed = observation.ok_or(CardinalityError::MissingObservation)?;
    validate_inventory(profile, observed)?;
    let inventory_slots = usize::try_from(profile.limits.max_inventory_entries)
        .map_err(|_| CardinalityError::InventoryOverBound)?;
    debug_assert!(observed.active_series.len() <= inventory_slots);
    debug_assert!(profile.limits.max_active_series <= profile.limits.max_inventory_entries);
    if observed.active_series.contains(&candidate_identity) {
        return Ok(CardinalityDecision::Existing {
            series_identity: candidate_identity,
        });
    }
    let active_count = u32::try_from(observed.active_series.len())
        .map_err(|_| CardinalityError::InventoryOverBound)?;
    if active_count < profile.limits.max_active_series {
        return Ok(CardinalityDecision::New {
            series_identity: candidate_identity,
        });
    }
    match profile.series_overflow {
        crate::policy::SeriesOverflow::Deny => Ok(CardinalityDecision::Denied {
            series_identity: candidate_identity,
        }),
        crate::policy::SeriesOverflow::Coalesce => Ok(CardinalityDecision::Coalesced {
            candidate_identity,
            series_identity: coalesced_identity(profile, observed)?,
        }),
    }
}

fn validate_inventory(
    profile: &crate::policy::Profile,
    observation: &CardinalityObservation,
) -> Result<(), CardinalityError> {
    let count = u32::try_from(observation.active_series.len())
        .map_err(|_| CardinalityError::InventoryOverBound)?;
    if count > profile.limits.max_inventory_entries {
        return Err(CardinalityError::InventoryOverBound);
    }
    let mut sorted = observation.active_series.clone();
    sorted.sort_unstable();
    if sorted
        .windows(ADJACENT_WINDOW_SIZE)
        .any(|pair| pair[0] == pair[1])
    {
        return Err(CardinalityError::DuplicateSeries);
    }
    Ok(())
}

fn coalesced_identity(
    profile: &crate::policy::Profile,
    observation: &CardinalityObservation,
) -> Result<bounded_observability_identity::Identity, bounded_observability_identity::IdentityError>
{
    bounded_observability_identity::Identity::derive(
        COALESCED_SERIES_DOMAIN,
        &[
            profile.profile_identity.as_bytes(),
            observation.window_identity.as_bytes(),
        ],
    )
}
