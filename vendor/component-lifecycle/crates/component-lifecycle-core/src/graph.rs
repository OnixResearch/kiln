//! Consumer-first provider withdrawal planning.

/// One component and its exact committed provider view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveComponentView {
    /// Active consumer component generation.
    pub consumer: crate::manifest::ComponentGeneration,
    /// Exact provider view committed to its episode.
    pub committed: crate::selection::CommittedView,
}

/// A complete active topology over one provider snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveTopology {
    /// Every active component and its committed view.
    pub components: alloc::vec::Vec<ActiveComponentView>,
}

/// A withdrawal plan construction failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WithdrawalError {
    /// The active topology exceeds the configured bound.
    TooManyComponents,
    /// An active component occurs more than once.
    DuplicateComponent(crate::manifest::ComponentGeneration),
    /// The requested root is absent from the active topology.
    RootMissing(crate::manifest::ComponentGeneration),
    /// An active view was committed from another snapshot.
    SnapshotMismatch(crate::manifest::ComponentGeneration),
    /// A committed provider is absent from the active topology.
    IncompleteTopology(crate::manifest::ComponentGeneration),
    /// The dependency subgraph contains a cycle.
    Cycle,
}

fn validate_topology(
    snapshot: &crate::manifest::ProviderSnapshot,
    topology: &ActiveTopology,
    root: &crate::manifest::ComponentGeneration,
    limits: crate::bounds::Limits,
) -> Result<alloc::collections::BTreeSet<crate::manifest::ComponentGeneration>, WithdrawalError> {
    debug_assert!(limits.max_components() > 0);
    if !crate::bounds::within_bound(topology.components.len(), limits.max_components()) {
        return Err(WithdrawalError::TooManyComponents);
    }
    let mut present = alloc::collections::BTreeSet::new();
    for active in &topology.components {
        if !present.insert(active.consumer.clone()) {
            return Err(WithdrawalError::DuplicateComponent(active.consumer.clone()));
        }
        if active.committed.snapshot() != snapshot.id() {
            return Err(WithdrawalError::SnapshotMismatch(active.consumer.clone()));
        }
    }
    debug_assert_eq!(present.len(), topology.components.len());
    if !present.contains(root) {
        return Err(WithdrawalError::RootMissing(root.clone()));
    }
    for active in &topology.components {
        for binding in active.committed.bindings() {
            if !present.contains(&binding.provider) {
                return Err(WithdrawalError::IncompleteTopology(
                    binding.provider.clone(),
                ));
            }
        }
    }
    Ok(present)
}

pub(crate) fn depends_on(
    active: &ActiveComponentView,
    provider: &crate::manifest::ComponentGeneration,
) -> bool {
    active
        .committed
        .bindings()
        .iter()
        .any(|binding| binding.provider == *provider)
}

/// Plans recursive consumer-first withdrawal of one provider.
pub fn plan_withdrawal(
    snapshot: &crate::manifest::ProviderSnapshot,
    topology: &ActiveTopology,
    root: &crate::manifest::ComponentGeneration,
    limits: crate::bounds::Limits,
) -> Result<alloc::vec::Vec<crate::manifest::ComponentGeneration>, WithdrawalError> {
    let _present = validate_topology(snapshot, topology, root, limits)?;
    let mut affected = alloc::collections::BTreeSet::new();
    let was_inserted = affected.insert(root.clone());
    debug_assert!(was_inserted);
    let mut is_changed = true;
    while is_changed {
        is_changed = false;
        for active in &topology.components {
            if affected.contains(&active.consumer) {
                continue;
            }
            let has_affected_provider =
                affected.iter().any(|provider| depends_on(active, provider));
            if has_affected_provider {
                is_changed = affected.insert(active.consumer.clone());
            }
        }
    }
    let mut remaining = affected;
    let mut order = alloc::vec::Vec::with_capacity(remaining.len());
    while !remaining.is_empty() {
        let next = remaining
            .iter()
            .find(|candidate| {
                !topology.components.iter().any(|active| {
                    remaining.contains(&active.consumer)
                        && active.consumer != **candidate
                        && depends_on(active, candidate)
                })
            })
            .cloned();
        let Some(component) = next else {
            return Err(WithdrawalError::Cycle);
        };
        let was_removed = remaining.remove(&component);
        debug_assert!(was_removed);
        order.push(component);
    }
    Ok(order)
}
