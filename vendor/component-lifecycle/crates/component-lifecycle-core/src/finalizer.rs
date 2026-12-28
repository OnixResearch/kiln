//! Reverse-acquisition cleanup planning and observation.

/// The semantic class of one acquired effect.
#[doc = "component_lifecycle_sealed"]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EffectClass {
    /// Mutable state with an explicit restoration operation.
    ReversibleState {
        /// Operation that restores the prior state.
        restore: crate::name::OperationId,
    },
    /// A resource with an explicit release operation.
    ReleasableResource {
        /// Operation that releases the resource.
        release: crate::name::OperationId,
    },
    /// An emission with an explicit compensating operation.
    CompensatableEmission {
        /// Operation that compensates for the emission.
        compensate: crate::name::CompensationId,
    },
    /// An emission for which the core claims no inverse.
    IrreversibleEmission,
}

/// One effect in acquisition order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcquiredEffect {
    /// Stable effect identity.
    pub id: crate::name::EffectId,
    /// Exact positive acquisition position.
    pub position: crate::counter::AcquisitionPosition,
    /// Semantic effect class.
    pub class: EffectClass,
}

/// One cleanup action returned to a product shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CleanupAction {
    /// Restore mutable state.
    Restore(crate::name::OperationId),
    /// Release an acquired resource.
    Release(crate::name::OperationId),
    /// Apply a compensation. This does not assert reversion.
    Compensate(crate::name::CompensationId),
}

/// One effect and its optional cleanup action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanupEntry {
    /// Effect identity.
    pub effect: crate::name::EffectId,
    /// Action to execute. `None` marks an irreversible emission.
    pub action: Option<CleanupAction>,
}

/// A bounded reverse-acquisition cleanup plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanupPlan {
    /// Exact lifecycle fence that owns the effects.
    pub fence: crate::machine::LifecycleFence,
    /// Entries in reverse acquisition order.
    pub entries: alloc::vec::Vec<CleanupEntry>,
}

/// A cleanup-plan construction failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CleanupPlanError {
    /// The effect count exceeds the configured bound.
    TooManyEffects,
    /// An effect identity occurs more than once.
    DuplicateEffect(crate::name::EffectId),
    /// An acquisition position occurs more than once.
    DuplicatePosition(crate::counter::AcquisitionPosition),
}

/// Creates a bounded plan in strict reverse acquisition order.
pub fn plan_cleanup(
    fence: crate::machine::LifecycleFence,
    mut effects: alloc::vec::Vec<AcquiredEffect>,
    limits: crate::bounds::Limits,
) -> Result<CleanupPlan, CleanupPlanError> {
    debug_assert!(limits.max_effects() > 0);
    if !crate::bounds::within_bound(effects.len(), limits.max_effects()) {
        return Err(CleanupPlanError::TooManyEffects);
    }
    let mut effect_ids = alloc::collections::BTreeSet::new();
    let mut positions = alloc::collections::BTreeSet::new();
    for effect in &effects {
        if !effect_ids.insert(effect.id.clone()) {
            return Err(CleanupPlanError::DuplicateEffect(effect.id.clone()));
        }
        if !positions.insert(effect.position) {
            return Err(CleanupPlanError::DuplicatePosition(effect.position));
        }
    }
    debug_assert_eq!(effect_ids.len(), effects.len());
    debug_assert_eq!(positions.len(), effects.len());
    effects.sort_by_key(|effect| core::cmp::Reverse(effect.position));
    let entries = effects
        .into_iter()
        .map(|effect| CleanupEntry {
            effect: effect.id,
            action: match effect.class {
                EffectClass::ReversibleState { restore } => Some(CleanupAction::Restore(restore)),
                EffectClass::ReleasableResource { release } => {
                    Some(CleanupAction::Release(release))
                }
                EffectClass::CompensatableEmission { compensate } => {
                    Some(CleanupAction::Compensate(compensate))
                }
                EffectClass::IrreversibleEmission => None,
            },
        })
        .collect();
    Ok(CleanupPlan { fence, entries })
}

/// The observed state of one cleanup action.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupActionState {
    /// No observation has been recorded.
    Pending,
    /// The latest execution observation succeeded.
    Succeeded,
    /// The latest execution observation failed and can be retried.
    Failed,
}

/// The final bounded cleanup classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanupVerdict {
    /// Every actionable effect succeeded and no irreversible effect remains.
    Cleaned,
    /// Every actionable effect succeeded, but irreversible effects remain.
    CompletedWithIrreversibleEffects,
}

/// A cleanup observation failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CleanupObservationError {
    /// The observation names another component generation.
    StaleGeneration,
    /// The observation names another lifecycle episode.
    StaleEpisode,
    /// The effect does not occur in the plan.
    UnknownEffect(crate::name::EffectId),
    /// The effect has no cleanup action.
    IrreversibleEffect(crate::name::EffectId),
    /// At least one actionable effect is pending or failed.
    Incomplete,
}

/// Pure state for actionable cleanup observations and retries.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanupTracker {
    plan: CleanupPlan,
    states: alloc::collections::BTreeMap<crate::name::EffectId, CleanupActionState>,
}

impl CleanupTracker {
    /// Starts tracking one exact cleanup plan.
    #[must_use]
    pub fn new(plan: CleanupPlan) -> Self {
        let states = plan
            .entries
            .iter()
            .filter(|entry| entry.action.is_some())
            .map(|entry| (entry.effect.clone(), CleanupActionState::Pending))
            .collect();
        Self { plan, states }
    }

    /// Returns the exact plan.
    #[must_use]
    pub const fn plan(&self) -> &CleanupPlan {
        &self.plan
    }

    pub(crate) fn check_fence(
        &self,
        fence: &crate::machine::LifecycleFence,
    ) -> Result<(), CleanupObservationError> {
        if fence.component != self.plan.fence.component {
            return Err(CleanupObservationError::StaleGeneration);
        }
        if fence.episode != self.plan.fence.episode {
            return Err(CleanupObservationError::StaleEpisode);
        }
        Ok(())
    }

    /// Records the latest observation. A failed action can later succeed.
    pub fn observe(
        self,
        fence: &crate::machine::LifecycleFence,
        effect: &crate::name::EffectId,
        state: CleanupActionState,
    ) -> Result<Self, CleanupObservationError> {
        self.check_fence(fence)?;
        if state == CleanupActionState::Pending {
            return Err(CleanupObservationError::Incomplete);
        }
        let mut states = self.states;
        if states.contains_key(effect) {
            let previous = states.insert(effect.clone(), state);
            debug_assert!(previous.is_some());
            return Ok(Self {
                plan: self.plan,
                states,
            });
        }
        let is_irreversible = self
            .plan
            .entries
            .iter()
            .any(|entry| entry.effect == *effect && entry.action.is_none());
        if is_irreversible {
            Err(CleanupObservationError::IrreversibleEffect(effect.clone()))
        } else {
            Err(CleanupObservationError::UnknownEffect(effect.clone()))
        }
    }

    /// Classifies completion without claiming physical reversion.
    pub fn verdict(&self) -> Result<CleanupVerdict, CleanupObservationError> {
        if self
            .states
            .values()
            .any(|state| *state != CleanupActionState::Succeeded)
        {
            return Err(CleanupObservationError::Incomplete);
        }
        if self.plan.entries.iter().any(|entry| entry.action.is_none()) {
            Ok(CleanupVerdict::CompletedWithIrreversibleEffects)
        } else {
            Ok(CleanupVerdict::Cleaned)
        }
    }
}
