//! Stable-identity desired-state reconciliation.

/// One desired component implementation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DesiredComponent {
    /// Stable component identity.
    pub component: crate::name::ComponentId,
    /// Immutable desired implementation.
    pub implementation: crate::name::ImplementationId,
}

/// One current lifecycle observation supplied by a shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CurrentComponent {
    /// Exact current component generation.
    pub key: crate::manifest::ComponentGeneration,
    /// Immutable current implementation.
    pub implementation: crate::name::ImplementationId,
    /// Latest bounded health observation.
    pub health: HealthObservation,
}

/// A shell-supplied health observation.
#[doc = "component_lifecycle_sealed"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HealthObservation {
    /// The implementation is admitted for new work.
    Ready,
    /// Candidate activation is incomplete.
    Activating,
    /// The implementation failed or needs repair.
    Failed,
    /// The implementation is draining old work.
    Draining,
    /// Cleanup is incomplete.
    CleanupFailed,
}

/// One deterministic reconciliation action.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileAction {
    /// Keep an unchanged ready component.
    Keep(crate::manifest::ComponentGeneration),
    /// Stage an absent or changed implementation as the exact next generation.
    Stage {
        /// Stable component identity.
        component: crate::name::ComponentId,
        /// Exact candidate generation.
        generation: crate::counter::Generation,
        /// Immutable desired implementation.
        implementation: crate::name::ImplementationId,
        /// Provider snapshot for candidate activation.
        snapshot: crate::name::SnapshotId,
    },
    /// Wait for an in-progress transition or drain.
    Await(crate::manifest::ComponentGeneration),
    /// Repair failed activation or cleanup without skipping generations.
    Repair(crate::manifest::ComponentGeneration),
    /// Cut over new admission after a candidate is ready.
    Cutover(crate::manifest::ComponentGeneration),
    /// Withdraw a current component that is absent from desired state.
    Withdraw(crate::manifest::ComponentGeneration),
}

/// A reconciliation input failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ReconcileError {
    /// The desired or current component count exceeds the limit.
    TooManyComponents,
    /// Desired state repeats a stable identity.
    DuplicateDesired(crate::name::ComponentId),
    /// Current state repeats a stable identity.
    DuplicateCurrent(crate::name::ComponentId),
    /// The current generation cannot advance.
    GenerationOverflow(crate::name::ComponentId),
}

fn next_generation(
    current: &CurrentComponent,
) -> Result<crate::counter::Generation, ReconcileError> {
    current
        .key
        .generation
        .next()
        .map_err(|_| ReconcileError::GenerationOverflow(current.key.component.clone()))
}

/// Reconciles desired and current views by stable component identity.
pub fn reconcile(
    desired: &[DesiredComponent],
    current: &[CurrentComponent],
    snapshot: crate::name::SnapshotId,
    limits: crate::bounds::Limits,
) -> Result<alloc::vec::Vec<ReconcileAction>, ReconcileError> {
    debug_assert!(limits.max_components() > 0);
    if !crate::bounds::within_bound(desired.len(), limits.max_components())
        || !crate::bounds::within_bound(current.len(), limits.max_components())
    {
        return Err(ReconcileError::TooManyComponents);
    }
    let mut desired_by_id = alloc::collections::BTreeMap::new();
    for item in desired {
        if desired_by_id.insert(item.component.clone(), item).is_some() {
            return Err(ReconcileError::DuplicateDesired(item.component.clone()));
        }
    }
    let mut current_by_id = alloc::collections::BTreeMap::new();
    for item in current {
        if current_by_id
            .insert(item.key.component.clone(), item)
            .is_some()
        {
            return Err(ReconcileError::DuplicateCurrent(item.key.component.clone()));
        }
    }
    debug_assert_eq!(desired_by_id.len(), desired.len());
    debug_assert_eq!(current_by_id.len(), current.len());
    let identities: alloc::collections::BTreeSet<_> = desired_by_id
        .keys()
        .chain(current_by_id.keys())
        .cloned()
        .collect();
    let mut actions = alloc::vec::Vec::with_capacity(identities.len());
    for identity in identities {
        let desired_item = desired_by_id.get(&identity);
        let current_item = current_by_id.get(&identity);
        let action = match (desired_item, current_item) {
            (Some(wanted), None) => ReconcileAction::Stage {
                component: identity,
                generation: crate::counter::Generation::first(),
                implementation: wanted.implementation.clone(),
                snapshot: snapshot.clone(),
            },
            (None, Some(existing)) => ReconcileAction::Withdraw(existing.key.clone()),
            (Some(wanted), Some(existing)) if wanted.implementation != existing.implementation => {
                ReconcileAction::Stage {
                    component: identity,
                    generation: next_generation(existing)?,
                    implementation: wanted.implementation.clone(),
                    snapshot: snapshot.clone(),
                }
            }
            (Some(_), Some(existing)) => match existing.health {
                HealthObservation::Ready => ReconcileAction::Keep(existing.key.clone()),
                HealthObservation::Activating | HealthObservation::Draining => {
                    ReconcileAction::Await(existing.key.clone())
                }
                HealthObservation::Failed | HealthObservation::CleanupFailed => {
                    ReconcileAction::Repair(existing.key.clone())
                }
            },
            (None, None) => continue,
        };
        actions.push(action);
    }
    Ok(actions)
}

/// Decides cutover for a ready staged candidate.
#[must_use]
pub fn cutover_candidate(candidate: &CurrentComponent) -> Option<ReconcileAction> {
    match candidate.health {
        HealthObservation::Ready => Some(ReconcileAction::Cutover(candidate.key.clone())),
        HealthObservation::Activating
        | HealthObservation::Failed
        | HealthObservation::Draining
        | HealthObservation::CleanupFailed => None,
    }
}
