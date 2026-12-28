#[derive(Clone, Debug, Eq, PartialEq)]
/// One frontier change, kept as one of three distinct dynamics so removal or revision never
/// passes through ordinary admission as a pretend join.
// r[impl campaign.fd.dynamics]
pub enum FrontierDynamics {
    /// A new child moment was stably discovered.
    Discovery {
        /// Stable discovery identity.
        discovery_id: crate::identity::Id,
    },
    /// A guidance value was relaxed; valid only when it strictly improves the prior value.
    MonotoneRelaxation {
        /// Relaxation event identity.
        relaxation_id: crate::identity::Id,
        /// Whether the relaxation strictly improved the prior value.
        improved: bool,
    },
    /// An explicit invalidation cleared one dependency (a candidate, guidance record, or prune
    /// plan).
    Invalidation {
        /// Explicit invalidation identity.
        invalidation_id: crate::identity::Id,
        /// Cleared dependency identity.
        cleared_dependency_id: crate::identity::Id,
    },
}

/// Checks that one frontier dynamic carries the identity kinds its dynamic requires and, for a
/// relaxation, that it strictly improves the prior value.
///
/// # Errors
///
/// Returns `MissingIdentity` for an absent identity, `CrossedIdentity` when an identity has the
/// wrong kind (`Discovery`, `Relaxation`, or `Invalidation`, or a cleared dependency that is not
/// a candidate, guidance record, or prune plan), and `NonImprovingRelaxation` when a relaxation
/// did not strictly improve.
// r[impl campaign.fd.dynamics]
pub fn validate_dynamics(dynamics: &FrontierDynamics) -> crate::error::CampaignResult<()> {
    match dynamics {
        FrontierDynamics::Discovery { discovery_id } => discovery_id
            .require_kind(crate::identity::IdKind::Discovery)
            .map(|_| ()),
        FrontierDynamics::MonotoneRelaxation {
            relaxation_id,
            improved,
        } => validate_relaxation(*relaxation_id, *improved),
        FrontierDynamics::Invalidation {
            invalidation_id,
            cleared_dependency_id,
        } => validate_invalidation(*invalidation_id, *cleared_dependency_id),
    }
}

fn validate_relaxation(
    relaxation_id: crate::identity::Id,
    improved: bool,
) -> crate::error::CampaignResult<()> {
    relaxation_id.require_kind(crate::identity::IdKind::Relaxation)?;
    if !improved {
        return Err(crate::error::CampaignError::NonImprovingRelaxation);
    }
    Ok(())
}

fn validate_invalidation(
    invalidation_id: crate::identity::Id,
    cleared_dependency_id: crate::identity::Id,
) -> crate::error::CampaignResult<()> {
    invalidation_id.require_kind(crate::identity::IdKind::Invalidation)?;
    require_invalidated_dependency_kind(cleared_dependency_id)
}

fn require_invalidated_dependency_kind(
    dependency_id: crate::identity::Id,
) -> crate::error::CampaignResult<()> {
    if dependency_id.is_absent() {
        return Err(crate::error::CampaignError::MissingIdentity);
    }
    let is_valid_kind = matches!(
        dependency_id.kind,
        crate::identity::IdKind::Candidate
            | crate::identity::IdKind::GuidanceRecord
            | crate::identity::IdKind::PrunePlan
    );
    if !is_valid_kind {
        return Err(crate::error::CampaignError::CrossedIdentity);
    }
    Ok(())
}

#[derive(Clone, Debug, Eq, PartialEq)]
/// A policy implementation offered to production dispatch; only the compiled production policy
/// is selectable, while the reference implementation stays differential evidence.
// r[impl campaign.fd.oracle]
pub enum PolicyImplementation {
    /// The compiled production policy, the only implementation production dispatch may select.
    ProductionCompiled {
        /// Compiled production policy identity.
        policy_id: crate::identity::Id,
    },
    /// The reference implementation, reachable only as test or differential evidence.
    ReferenceEvidence {
        /// Reference-only evidence identity.
        reference_id: crate::identity::Id,
    },
}

/// Selects the policy production dispatch runs and returns its `Policy` identity.
///
/// # Errors
///
/// Returns `ReferencePolicySelected` when `selected` is the reference implementation, and
/// `MissingIdentity` or `CrossedIdentity` when the production policy identity is absent or not a
/// `Policy` identity.
// r[impl campaign.fd.oracle]
pub fn select_production_policy(
    selected: &PolicyImplementation,
) -> crate::error::CampaignResult<crate::identity::Id> {
    if let PolicyImplementation::ProductionCompiled { policy_id } = selected {
        return policy_id.require_kind(crate::identity::IdKind::Policy);
    }
    Err(crate::error::CampaignError::ReferencePolicySelected)
}
