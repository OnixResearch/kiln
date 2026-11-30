//! Compare-and-swap publication planning and classification.

/// An exact compare-and-swap publication intent for a consumer shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PublicationIntent {
    plan_identity: crate::name::Identity,
    expected_revision: crate::name::Revision,
    successor_revision: crate::name::Revision,
    successor_content_identity: crate::name::Identity,
}

impl PublicationIntent {
    /// Return the immutable plan identity.
    #[must_use]
    pub const fn plan_identity(&self) -> crate::name::Identity {
        self.plan_identity
    }

    /// Return the exact expected predecessor revision.
    #[must_use]
    pub const fn expected_revision(&self) -> crate::name::Revision {
        self.expected_revision
    }

    /// Return the exact successor revision.
    #[must_use]
    pub const fn successor_revision(&self) -> crate::name::Revision {
        self.successor_revision
    }

    /// Return the exact successor content identity.
    #[must_use]
    pub const fn successor_content_identity(&self) -> crate::name::Identity {
        self.successor_content_identity
    }
}

/// A shell-supplied publication observation.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationObservation {
    /// The shell observed an exact replacement.
    Applied {
        /// The predecessor revision observed by the shell.
        predecessor: crate::name::Revision,
        /// The successor revision observed by the shell.
        successor: crate::name::Revision,
        /// The observed successor content identity.
        successor_content_identity: crate::name::Identity,
    },
    /// The shell observed that no replacement occurred.
    NotApplied {
        /// The revision that remained current.
        current_revision: crate::name::Revision,
    },
    /// The shell cannot determine whether replacement occurred.
    OutcomeUnknown,
}

/// A deterministic classification over one publication observation.
#[doc = "transactional_reconciliation_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PublicationClassification {
    /// The exact successor became visible.
    Published,
    /// The expected predecessor remains visible.
    NotPublished,
    /// Another revision was current before publication.
    Stale,
    /// The shell cannot determine the publication outcome.
    Uncertain,
    /// The shell reported a replacement that does not match the intent.
    Invalid,
}

/// Plan one exact compare-and-swap intent after a freshness check.
pub fn plan_publication(
    plan: &crate::planner::ImmutablePlan,
    current: &crate::planner::CurrentFacts,
    successor_content_identity: crate::name::Identity,
) -> Result<PublicationIntent, crate::issue::CoreError> {
    map_freshness(crate::planner::check_freshness(plan, current))?;
    Ok(PublicationIntent {
        plan_identity: plan.identity(),
        expected_revision: plan.observed_revision(),
        successor_revision: plan.observed_revision().successor()?,
        successor_content_identity,
    })
}

/// Classify a shell observation against the exact publication intent.
#[must_use]
pub fn classify_publication(
    intent: &PublicationIntent,
    observation: PublicationObservation,
) -> PublicationClassification {
    match observation {
        PublicationObservation::Applied {
            predecessor,
            successor,
            successor_content_identity,
        } if predecessor == intent.expected_revision
            && successor == intent.successor_revision
            && successor_content_identity == intent.successor_content_identity =>
        {
            PublicationClassification::Published
        }
        PublicationObservation::Applied { .. } => PublicationClassification::Invalid,
        PublicationObservation::NotApplied { current_revision }
            if current_revision == intent.expected_revision =>
        {
            PublicationClassification::NotPublished
        }
        PublicationObservation::NotApplied { .. } => PublicationClassification::Stale,
        PublicationObservation::OutcomeUnknown => PublicationClassification::Uncertain,
    }
}

fn map_freshness(
    result: Result<(), crate::planner::FreshnessError>,
) -> Result<(), crate::issue::CoreError> {
    result.map_err(|_| crate::issue::CoreError::StalePlan)
}
