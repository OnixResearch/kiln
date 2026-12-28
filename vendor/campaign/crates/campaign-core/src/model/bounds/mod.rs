#[cfg(test)]
mod tests;

mod field;

pub use field::ExplorationBound;

const LABEL_BOUNDS: &[u8] = b"exploration-bounds-v2";

pub(crate) const BOUND_COUNT: usize = 17;

// r[impl campaign.budgets]
#[derive(Clone, Debug, Eq, PartialEq)]
/// Named hard caps of one campaign, declared by the consumer and bound into its
/// admission; every value is at least one and is framed into `bounds_id` in field order.
// `ExplorationBounds` is the published Campaign core API name of the bound set.
pub struct ExplorationBounds {
    /// Content-derived bounds identity.
    pub bounds_id: crate::identity::Id,
    /// Maximum admitted root moments.
    pub max_roots: u64,
    /// Maximum candidates ever admitted to the campaign.
    pub max_candidates: u64,
    /// Maximum candidates in one admission batch.
    pub max_candidate_batch: u64,
    /// Retained-candidate pruning target; it does not limit admission.
    pub max_retained_candidates: u64,
    /// Maximum selections ever published.
    pub max_selections: u64,
    /// Maximum counted guidance records.
    pub max_guidance_records: u64,
    /// Maximum simultaneously outstanding selections.
    pub max_outstanding: u64,
    /// Maximum candidate depth below a root moment.
    pub max_depth: u64,
    /// Maximum child moments in one result.
    pub max_child_moments: u64,
    /// Maximum derived records in one result.
    pub max_derived_records: u64,
    /// Maximum guidance rank dimensions.
    pub max_rank_dimensions: u64,
    /// Maximum absolute guidance rank value, at most [`MAX_RANK_MAGNITUDE`].
    pub max_rank_magnitude: u64,
    /// Maximum findings over the whole campaign.
    pub max_findings: u64,
    /// Maximum control events in the campaign history.
    pub max_control_events: u64,
    /// Maximum resource budget dimensions.
    pub max_resource_dimensions: u64,
    /// Maximum admitted operation schemas.
    pub max_operation_schemas: u64,
    /// Maximum candidates pruned by one event.
    pub max_prune_batch: u64,
}

/// Smallest control-event bound: the admission event plus the reserve for one stop.
pub const MIN_CONTROL_EVENTS: u64 = 2;

/// Largest declarable `max_rank_magnitude`: every admitted rank and its negation are `i64` values.
pub const MAX_RANK_MAGNITUDE: u64 = i64::MAX.unsigned_abs();

impl ExplorationBounds {
    /// Derives the content identity after checking that every bound is at least one.
    ///
    /// # Errors
    ///
    /// Returns `InvalidConfig` when any bound is zero, `max_rank_magnitude` exceeds
    /// [`MAX_RANK_MAGNITUDE`], or `max_control_events` leaves no room for the admission event and a stop.
    pub fn derive(mut self) -> crate::error::CampaignResult<Self> {
        self.validate_values_without_id()?;
        if self.max_control_events < MIN_CONTROL_EVENTS
            || self.max_rank_magnitude > MAX_RANK_MAGNITUDE
        {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        self.bounds_id = crate::identity::derive_id_with(
            crate::identity::IdKind::BudgetProfile,
            LABEL_BOUNDS,
            |mut writer| {
                writer = writer.u64(self.max_roots);
                writer = writer.u64(self.max_candidates);
                writer = writer.u64(self.max_candidate_batch);
                writer = writer.u64(self.max_retained_candidates);
                writer = writer.u64(self.max_selections);
                writer = writer.u64(self.max_guidance_records);
                writer = writer.u64(self.max_outstanding);
                writer = writer.u64(self.max_depth);
                writer = writer.u64(self.max_child_moments);
                writer = writer.u64(self.max_derived_records);
                writer = writer.u64(self.max_rank_dimensions);
                writer = writer.u64(self.max_rank_magnitude);
                writer = writer.u64(self.max_findings);
                writer = writer.u64(self.max_control_events);
                writer = writer.u64(self.max_resource_dimensions);
                writer = writer.u64(self.max_operation_schemas);
                writer = writer.u64(self.max_prune_batch);
                Ok(writer)
            },
        )?;
        Ok(self)
    }

    /// Checks the values as [`derive`](Self::derive) does and that `bounds_id` re-derives from
    /// them.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` or `CrossedIdentity` when `bounds_id` is absent or of another
    /// kind, and `InvalidConfig` when a value is invalid or `bounds_id` does not match the values.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.bounds_id
            .require_kind(crate::identity::IdKind::BudgetProfile)?;
        let derived = self.clone().derive()?;
        if derived.bounds_id != self.bounds_id {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        Ok(())
    }

    /// Returns every bound in its framing order.
    pub(crate) const fn values(&self) -> [u64; BOUND_COUNT] {
        [
            self.max_roots,
            self.max_candidates,
            self.max_candidate_batch,
            self.max_retained_candidates,
            self.max_selections,
            self.max_guidance_records,
            self.max_outstanding,
            self.max_depth,
            self.max_child_moments,
            self.max_derived_records,
            self.max_rank_dimensions,
            self.max_rank_magnitude,
            self.max_findings,
            self.max_control_events,
            self.max_resource_dimensions,
            self.max_operation_schemas,
            self.max_prune_batch,
        ]
    }

    fn validate_values_without_id(&self) -> crate::error::CampaignResult<()> {
        if self.values().contains(&0) {
            return Err(crate::error::CampaignError::InvalidConfig);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// An amount of one consumer resource dimension, in that dimension's consumer-defined units.
///
/// It holds a resource budget of an admission, a declared cost of a candidate, or a cost a
/// selection reserves. Campaign compares and sums amounts with checked arithmetic only.
pub struct ResourceAmount {
    /// Resource dimension the amount belongs to (`ResourceDimension` kind).
    pub dimension_id: crate::identity::Id,
    /// Amount in the dimension's units.
    pub amount: u64,
}

impl ResourceAmount {
    /// Checks that `dimension_id` is a resource-dimension identity; amounts need no check.
    ///
    /// # Errors
    ///
    /// Returns `MissingIdentity` when `dimension_id` is absent and `CrossedIdentity` when it
    /// has another kind.
    pub fn validate(&self) -> crate::error::CampaignResult<()> {
        self.dimension_id
            .require_kind(crate::identity::IdKind::ResourceDimension)?;
        Ok(())
    }
}

/// Appends resource amounts to an identity transcript: their count, then each dimension
/// identity and amount in the given order.
///
/// # Errors
///
/// Returns `ArithmeticOverflow` when the count has no `u64` representation.
pub fn write_resources(
    mut writer: crate::identity::FrameWriter,
    resources: &[ResourceAmount],
) -> crate::error::CampaignResult<crate::identity::FrameWriter> {
    writer = writer.seq_len(crate::identity::usize_to_u64(resources.len())?);
    for resource in resources {
        writer = writer.id(resource.dimension_id);
        writer = writer.u64(resource.amount);
    }
    Ok(writer)
}

/// Checks that a native collection length is at most the declared limit of `bound`.
///
/// # Errors
///
/// Returns `BoundExceeded` naming `bound` when `len` exceeds `max`, and `ArithmeticOverflow`
/// when `len` has no `u64` representation.
// r[impl campaign.errors.context]
#[cfg_attr(
    dylint_lib = "octet",
    allow(
        tigerstyle::usize_in_public_api,
        reason = "Campaign MODEL owner: this stable boundary accepts native collection lengths and checks conversion to u64"
    )
)]
pub fn check_len(
    len: usize,
    max: u64,
    bound: ExplorationBound,
) -> crate::error::CampaignResult<()> {
    if crate::identity::usize_to_u64(len)? > max {
        return Err(crate::error::CampaignError::BoundExceeded { bound });
    }
    Ok(())
}

/// Checks that a native collection length is at least one and at most the declared limit of
/// `bound`.
///
/// # Errors
///
/// Returns `empty_error` for an empty collection, `BoundExceeded` naming `bound` when `len`
/// exceeds `max`, and `ArithmeticOverflow` when `len` has no `u64` representation.
#[cfg_attr(
    dylint_lib = "octet",
    allow(
        tigerstyle::usize_in_public_api,
        reason = "Campaign MODEL owner: preserve the native-length API and its typed empty-collection error"
    )
)]
pub fn check_len_at_least_one(
    len: usize,
    max: u64,
    bound: ExplorationBound,
    empty_error: crate::error::CampaignError,
) -> crate::error::CampaignResult<()> {
    if len == super::EMPTY_COUNT {
        return Err(empty_error);
    }
    check_len(len, max, bound)
}
