//! Names of the individual exploration bounds, used as refusal context.

/// Length in bytes of the longest field name returned by [`ExplorationBound::field_name`].
const LONGEST_FIELD_NAME_LENGTH: usize = 23;

/// One field of [`super::ExplorationBounds`]; [`crate::error::CampaignError::BoundExceeded`]
/// names the bound an input or the campaign history would exceed.
// r[impl campaign.errors.context]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum ExplorationBound {
    /// `max_roots`: admitted root moments.
    Roots,
    /// `max_candidates`: candidates ever admitted to the campaign.
    Candidates,
    /// `max_candidate_batch`: candidates in one admission batch.
    CandidateBatch,
    /// `max_retained_candidates`: the retained-candidate pruning target.
    RetainedCandidates,
    /// `max_selections`: selections ever published.
    Selections,
    /// `max_guidance_records`: counted guidance records.
    GuidanceRecords,
    /// `max_outstanding`: simultaneously outstanding selections.
    Outstanding,
    /// `max_depth`: candidate depth below a root moment.
    Depth,
    /// `max_child_moments`: child moments in one result.
    ChildMoments,
    /// `max_derived_records`: derived records in one result.
    DerivedRecords,
    /// `max_rank_dimensions`: guidance rank dimensions.
    RankDimensions,
    /// `max_rank_magnitude`: absolute guidance rank value.
    RankMagnitude,
    /// `max_findings`: findings over the whole campaign.
    Findings,
    /// `max_control_events`: control events in the campaign history.
    ControlEvents,
    /// `max_resource_dimensions`: resource budget dimensions.
    ResourceDimensions,
    /// `max_operation_schemas`: admitted operation schemas.
    OperationSchemas,
    /// `max_prune_batch`: candidates pruned by one event.
    PruneBatch,
}

impl ExplorationBound {
    /// Returns the name of the [`super::ExplorationBounds`] field this bound names, such as
    /// `max_candidate_batch`.
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "MODEL owns the closed bound vocabulary; a new bound needs an explicit field name"
        )
    )]
    pub const fn field_name(self) -> &'static str {
        let name = match self {
            Self::Roots => "max_roots",
            Self::Candidates => "max_candidates",
            Self::CandidateBatch => "max_candidate_batch",
            Self::RetainedCandidates => "max_retained_candidates",
            Self::Selections => "max_selections",
            Self::GuidanceRecords => "max_guidance_records",
            Self::Outstanding => "max_outstanding",
            Self::Depth => "max_depth",
            Self::ChildMoments => "max_child_moments",
            Self::DerivedRecords => "max_derived_records",
            Self::RankDimensions => "max_rank_dimensions",
            Self::RankMagnitude => "max_rank_magnitude",
            Self::Findings => "max_findings",
            Self::ControlEvents => "max_control_events",
            Self::ResourceDimensions => "max_resource_dimensions",
            Self::OperationSchemas => "max_operation_schemas",
            Self::PruneBatch => "max_prune_batch",
        };
        debug_assert!(!name.is_empty());
        debug_assert!(name.len() <= LONGEST_FIELD_NAME_LENGTH);
        name
    }
}

impl core::fmt::Display for ExplorationBound {
    /// Writes the field name of the bound.
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::mutating_input_in_pure,
            reason = "MODEL owns diagnostic text; core::fmt::Display fixes the formatter sink, and formatting mutates no Campaign value"
        )
    )]
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.field_name())
    }
}
