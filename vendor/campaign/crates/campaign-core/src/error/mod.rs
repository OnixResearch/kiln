//! Typed Campaign refusals, their stable names, and their diagnostic text.

#[cfg(test)]
mod tests;

mod display;

/// Length in bytes of the longest stable variant name returned by [`CampaignError::name`].
const LONGEST_NAME_LENGTH: usize = 33;

// r[impl campaign.errors]
#[derive(Clone, Debug, Eq, PartialEq)]
/// A typed refusal of an input, request, or control event.
///
/// Each variant names the one rule the core refused; [`CampaignError::name`] gives its stable name.
// `CampaignError` is the published Campaign core API name of the typed refusal.
pub enum CampaignError {
    /// A required identity is absent.
    MissingIdentity,
    /// A supplied identity or canonical order differs from the one the core derives from content.
    MalformedIdentity,
    /// An identity has the wrong kind, or names another campaign, adapter, profile, or plan.
    CrossedIdentity,
    /// The campaign admission names a schema version this core does not implement.
    UnsupportedVersion,
    /// The campaign admission names no root moment.
    EmptyRoots,
    /// The campaign admission names one root moment twice.
    DuplicateRoot,
    /// An identity repeats where it must be unique, or the `Reject` rule refused a duplicate
    /// candidate.
    DuplicateIdentity,
    /// The control event was already applied to the state.
    DuplicateControlEvent,
    /// The control lineage is empty or does not start with `CampaignAdmitted`.
    MissingAdmission,
    /// A candidate the refusing check required is not admitted, or a batch or eligible set that
    /// must name at least one candidate is empty.
    MissingCandidate {
        /// The missing candidate when the check names one; `None` for an empty candidate batch
        /// or an empty eligible set.
        candidate_id: Option<crate::identity::Id>,
    },
    /// The candidate has no latest guidance record where the refusing check requires one.
    MissingGuidance {
        /// The candidate whose latest guidance record is missing, when the check names it.
        candidate_id: Option<crate::identity::Id>,
    },
    /// A selection the refusing check required is not known to the campaign.
    MissingSelection {
        /// The unknown selection when the check names one.
        selection_id: Option<crate::identity::Id>,
    },
    /// A candidate's parent moment is neither an admitted root nor a known child moment.
    MissingParentMoment {
        /// The unknown parent moment when the check names one.
        moment_id: Option<crate::identity::Id>,
    },
    /// A request or control event names another campaign or another state than the current one.
    StaleState {
        /// The current state identity when the check compared two state identities; `None` for
        /// a campaign mismatch.
        current: Option<crate::identity::Id>,
        /// The presented state identity when the check compared two state identities; `None`
        /// for a campaign mismatch.
        presented: Option<crate::identity::Id>,
    },
    /// Guidance is not the latest record, or its generation does not increase past it.
    StaleGuidance,
    /// The projection binding is forged, or a request expects another head or generation.
    StaleProjection,
    /// Reserved in the closed refusal vocabulary for an ambiguous control lineage; no current
    /// core check returns it.
    AmbiguousLineage,
    /// A control event arrives out of order: a second admission, or a selection with the wrong
    /// ordinal.
    InvalidControlEventOrder,
    /// A selection, retention, or bounds configuration is inconsistent or unservable under the
    /// admitted bounds and rank shape.
    InvalidConfig,
    /// Declared costs are empty, zero, or name an unbudgeted dimension, or a selection reserves
    /// other costs than its candidate declared.
    InvalidCostProfile,
    /// Guidance ranks are empty, exceed `max_rank_magnitude`, or differ from the campaign's
    /// fixed rank length.
    InvalidGuidanceShape,
    /// An entropy ticket is supplied in ranked mode, or missing, foreign, or stale in
    /// exploratory mode.
    InvalidEntropy,
    /// Publication evidence does not show the planned event and fenced branch advance.
    InvalidPublication,
    /// A child reservation in a result differs from the one derived from its content.
    InvalidChildReservation,
    /// Reserved in the closed refusal vocabulary for an invalid child moment; no current core
    /// check returns it.
    InvalidChildMoment,
    /// A result reports one finding identity twice.
    InvalidFinding,
    /// A prune claims deletion or rewrite, targets non-retained or outstanding candidates, or
    /// differs from its declared retention plan.
    InvalidPruning,
    /// The candidate to retire is no longer retained.
    InvalidRetirement,
    /// A stop is forged, unacknowledged, or names a bound or frontier reason the state does not
    /// meet.
    InvalidStop,
    /// A cache projection differs from the one derived from authoritative history.
    InvalidCache,
    /// A receipt makes a forbidden claim or does not list exactly the canonical non-claims.
    InvalidReceiptClaim,
    /// A settled selection receives a different second settlement, as a retry would produce.
    InvalidRetryBoundary,
    /// Production dispatch selected the reference policy implementation.
    ReferencePolicySelected,
    /// Two frontier roles (candidate, queued work, computed result) share one identity.
    RoleCollapse,
    /// A differential report conflates field identity, semantic work, time, or memory.
    ConflatedEvidenceQuestion,
    /// A relaxation does not strictly improve the latest guidance ranks.
    NonImprovingRelaxation,
    /// A result rebinds an already bound payload or re-reports a finding with other facts.
    ConflictingResult,
    /// The identical settlement of an already settled selection is resubmitted.
    DuplicateResult,
    /// A result reports one child moment twice.
    DuplicateChildMoment,
    /// The candidate was retired and can no longer receive guidance or be selected.
    CandidateRetired,
    /// The candidate was pruned and can no longer receive guidance or be selected.
    CandidatePruned,
    /// A candidate's depth exceeds the admitted `max_depth`.
    CandidateOverDepth,
    /// A selection would exceed the admitted `max_outstanding` selections.
    OutstandingLimitReached,
    /// Reserving or declaring a cost would exceed its declared resource budget.
    BudgetExhausted,
    /// The control-event bound leaves no room for the event and the settlements and stop it
    /// must still allow.
    ControlEventLimitReached,
    /// An input or the campaign history would exceed one declared exploration bound.
    BoundExceeded {
        /// The exceeded field of the admitted [`crate::model::ExplorationBounds`].
        bound: crate::model::ExplorationBound,
    },
    /// A checked count or cost addition overflows.
    ArithmeticOverflow,
    /// The campaign accepted a stop; only results and closures of outstanding work remain.
    CampaignStopped,
    /// The request would not change the state, such as a prune with no targets.
    UnchangedState,
    /// A candidate names an operation schema outside the admitted campaign schema set.
    UnsupportedSchema,
    /// A candidate depth is not exactly one more than its parent moment depth.
    InvalidDepth,
    /// An unobserved closure did not acknowledge its uncertain outcome.
    MissingUncertaintyAcknowledgement,
    /// Two plans with equal declared scheduling rules and inputs selected different work.
    UndeclaredSchedulingDifference,
    /// An advisory proposal holds an action kind that its mandate does not grant.
    UngrantedAdvice {
        /// The action kind the mandate does not grant.
        action: crate::advisory::AdvisoryActionKind,
    },
    /// An advisory proposal holds more records of one action kind than its grant allows.
    AdviceLimitExceeded {
        /// The action kind whose grant limit the proposal exceeds.
        action: crate::advisory::AdvisoryActionKind,
    },
    /// An advisory action names a candidate that the brief behind the proposal does not list and
    /// that the proposal's own candidate batch does not newly admit.
    UnbriefedCandidate {
        /// The unbriefed candidate when the check names one.
        candidate_id: Option<crate::identity::Id>,
    },
}

/// Result of a Campaign operation that refuses its input with a typed [`CampaignError`].
pub type CampaignResult<T> = Result<T, CampaignError>;

impl CampaignError {
    /// Returns the stable variant name, without context; it equals the `Debug` text the variant
    /// printed before refusals carried context, so transcripts and declared refusals compare it.
    // r[impl campaign.errors.stable_names]
    #[must_use]
    #[cfg_attr(
        dylint_lib = "octet",
        allow(
            tigerstyle::fragile_exhaustive_enum_match,
            reason = "POLICY owns the closed refusal vocabulary; a new refusal needs an explicit stable name"
        )
    )]
    pub const fn name(&self) -> &'static str {
        let name = match self {
            Self::MissingIdentity => "MissingIdentity",
            Self::MalformedIdentity => "MalformedIdentity",
            Self::CrossedIdentity => "CrossedIdentity",
            Self::UnsupportedVersion => "UnsupportedVersion",
            Self::EmptyRoots => "EmptyRoots",
            Self::DuplicateRoot => "DuplicateRoot",
            Self::DuplicateIdentity => "DuplicateIdentity",
            Self::DuplicateControlEvent => "DuplicateControlEvent",
            Self::MissingAdmission => "MissingAdmission",
            Self::MissingCandidate { .. } => "MissingCandidate",
            Self::MissingGuidance { .. } => "MissingGuidance",
            Self::MissingSelection { .. } => "MissingSelection",
            Self::MissingParentMoment { .. } => "MissingParentMoment",
            Self::StaleState { .. } => "StaleState",
            Self::StaleGuidance => "StaleGuidance",
            Self::StaleProjection => "StaleProjection",
            Self::AmbiguousLineage => "AmbiguousLineage",
            Self::InvalidControlEventOrder => "InvalidControlEventOrder",
            Self::InvalidConfig => "InvalidConfig",
            Self::InvalidCostProfile => "InvalidCostProfile",
            Self::InvalidGuidanceShape => "InvalidGuidanceShape",
            Self::InvalidEntropy => "InvalidEntropy",
            Self::InvalidPublication => "InvalidPublication",
            Self::InvalidChildReservation => "InvalidChildReservation",
            Self::InvalidChildMoment => "InvalidChildMoment",
            Self::InvalidFinding => "InvalidFinding",
            Self::InvalidPruning => "InvalidPruning",
            Self::InvalidRetirement => "InvalidRetirement",
            Self::InvalidStop => "InvalidStop",
            Self::InvalidCache => "InvalidCache",
            Self::InvalidReceiptClaim => "InvalidReceiptClaim",
            Self::InvalidRetryBoundary => "InvalidRetryBoundary",
            Self::ReferencePolicySelected => "ReferencePolicySelected",
            Self::RoleCollapse => "RoleCollapse",
            Self::ConflatedEvidenceQuestion => "ConflatedEvidenceQuestion",
            Self::NonImprovingRelaxation => "NonImprovingRelaxation",
            Self::ConflictingResult => "ConflictingResult",
            Self::DuplicateResult => "DuplicateResult",
            Self::DuplicateChildMoment => "DuplicateChildMoment",
            Self::CandidateRetired => "CandidateRetired",
            Self::CandidatePruned => "CandidatePruned",
            Self::CandidateOverDepth => "CandidateOverDepth",
            Self::OutstandingLimitReached => "OutstandingLimitReached",
            Self::BudgetExhausted => "BudgetExhausted",
            Self::ControlEventLimitReached => "ControlEventLimitReached",
            Self::BoundExceeded { .. } => "BoundExceeded",
            Self::ArithmeticOverflow => "ArithmeticOverflow",
            Self::CampaignStopped => "CampaignStopped",
            Self::UnchangedState => "UnchangedState",
            Self::UnsupportedSchema => "UnsupportedSchema",
            Self::InvalidDepth => "InvalidDepth",
            Self::MissingUncertaintyAcknowledgement => "MissingUncertaintyAcknowledgement",
            Self::UndeclaredSchedulingDifference => "UndeclaredSchedulingDifference",
            Self::UngrantedAdvice { .. } => "UngrantedAdvice",
            Self::AdviceLimitExceeded { .. } => "AdviceLimitExceeded",
            Self::UnbriefedCandidate { .. } => "UnbriefedCandidate",
        };
        debug_assert!(!name.is_empty());
        debug_assert!(name.len() <= LONGEST_NAME_LENGTH);
        name
    }
}

impl core::error::Error for CampaignError {}
