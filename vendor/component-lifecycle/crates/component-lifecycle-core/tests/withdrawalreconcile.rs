//! Positive and negative withdrawal and reconciliation tests.

mod support;

#[test]
fn withdrawal_orders_all_dependents_before_provider() -> Result<(), ()> {
    let (snapshot, provider, consumer) = support::sample_snapshot()?;
    let consumer_view = component_lifecycle_core::commit_view(
        &snapshot,
        &consumer,
        component_lifecycle_core::resolve_target(&snapshot, &consumer).map_err(|_| ())?,
        support::limits()?,
    )
    .map_err(|_| ())?;
    let provider_view = component_lifecycle_core::commit_view(
        &snapshot,
        &provider,
        component_lifecycle_core::resolve_target(&snapshot, &provider).map_err(|_| ())?,
        support::limits()?,
    )
    .map_err(|_| ())?;
    let topology = component_lifecycle_core::ActiveTopology {
        components: vec![
            component_lifecycle_core::ActiveComponentView {
                consumer: provider.clone(),
                committed: provider_view,
            },
            component_lifecycle_core::ActiveComponentView {
                consumer: consumer.clone(),
                committed: consumer_view,
            },
        ],
    };
    assert_eq!(topology.components.len(), 2);
    assert_eq!(
        component_lifecycle_core::plan_withdrawal(
            &snapshot,
            &topology,
            &provider,
            support::limits()?
        )
        .map_err(|_| ())?,
        vec![consumer, provider]
    );
    Ok(())
}

#[test]
fn withdrawal_rejects_incomplete_active_topology() -> Result<(), ()> {
    let (snapshot, provider, consumer) = support::sample_snapshot()?;
    let consumer_view = component_lifecycle_core::commit_view(
        &snapshot,
        &consumer,
        component_lifecycle_core::resolve_target(&snapshot, &consumer).map_err(|_| ())?,
        support::limits()?,
    )
    .map_err(|_| ())?;
    let topology = component_lifecycle_core::ActiveTopology {
        components: vec![component_lifecycle_core::ActiveComponentView {
            consumer: consumer.clone(),
            committed: consumer_view,
        }],
    };
    assert_eq!(topology.components.len(), 1);
    assert_eq!(
        component_lifecycle_core::plan_withdrawal(
            &snapshot,
            &topology,
            &consumer,
            support::limits()?
        ),
        Err(component_lifecycle_core::WithdrawalError::IncompleteTopology(provider))
    );
    Ok(())
}

#[test]
fn withdrawal_rejects_dependency_cycles() -> Result<(), ()> {
    let contract_a = support::interface("a-v1")?;
    let contract_b = support::interface("b-v1")?;
    let key_a = support::key("a", component_lifecycle_core::Generation::first())?;
    let key_b = support::key("b", component_lifecycle_core::Generation::first())?;
    let declarations = vec![
        component_lifecycle_core::ComponentDeclaration {
            key: key_a.clone(),
            implementation: support::implementation("impl-a")?,
            requirements: vec![component_lifecycle_core::Requirement {
                id: support::requirement_id("needs-b")?,
                interface: contract_b.clone(),
            }],
            provisions: vec![component_lifecycle_core::Provision {
                id: support::provision_id("provides-a")?,
                interface: contract_a.clone(),
            }],
        },
        component_lifecycle_core::ComponentDeclaration {
            key: key_b.clone(),
            implementation: support::implementation("impl-b")?,
            requirements: vec![component_lifecycle_core::Requirement {
                id: support::requirement_id("needs-a")?,
                interface: contract_a,
            }],
            provisions: vec![component_lifecycle_core::Provision {
                id: support::provision_id("provides-b")?,
                interface: contract_b,
            }],
        },
    ];
    let snapshot = component_lifecycle_core::admit_snapshot(
        support::snapshot_id("cycle-snapshot")?,
        declarations,
        support::limits()?,
    )
    .map_err(|_| ())?;
    let topology = component_lifecycle_core::ActiveTopology {
        components: vec![
            component_lifecycle_core::ActiveComponentView {
                consumer: key_a.clone(),
                committed: component_lifecycle_core::commit_view(
                    &snapshot,
                    &key_a,
                    component_lifecycle_core::resolve_target(&snapshot, &key_a).map_err(|_| ())?,
                    support::limits()?,
                )
                .map_err(|_| ())?,
            },
            component_lifecycle_core::ActiveComponentView {
                consumer: key_b.clone(),
                committed: component_lifecycle_core::commit_view(
                    &snapshot,
                    &key_b,
                    component_lifecycle_core::resolve_target(&snapshot, &key_b).map_err(|_| ())?,
                    support::limits()?,
                )
                .map_err(|_| ())?,
            },
        ],
    };
    assert_eq!(topology.components.len(), 2);
    assert_eq!(
        component_lifecycle_core::plan_withdrawal(&snapshot, &topology, &key_a, support::limits()?),
        Err(component_lifecycle_core::WithdrawalError::Cycle)
    );
    Ok(())
}

#[test]
fn reconciliation_uses_stable_identity_and_exact_next_generation() -> Result<(), ()> {
    let component = support::component("worker")?;
    let current = component_lifecycle_core::CurrentComponent {
        key: component_lifecycle_core::ComponentGeneration {
            component: component.clone(),
            generation: component_lifecycle_core::Generation::first(),
        },
        implementation: support::implementation("impl-old")?,
        health: component_lifecycle_core::HealthObservation::Ready,
    };
    let desired = component_lifecycle_core::DesiredComponent {
        component: component.clone(),
        implementation: support::implementation("impl-new")?,
    };
    let actions = component_lifecycle_core::reconcile(
        core::slice::from_ref(&desired),
        &[current],
        support::snapshot_id("desired-snapshot")?,
        support::limits()?,
    )
    .map_err(|_| ())?;
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions,
        vec![component_lifecycle_core::ReconcileAction::Stage {
            component,
            generation: component_lifecycle_core::Generation::first()
                .next()
                .map_err(|_| ())?,
            implementation: desired.implementation,
            snapshot: support::snapshot_id("desired-snapshot")?,
        }]
    );
    Ok(())
}

#[test]
fn reconciliation_repairs_failed_component_without_skipping_generation() -> Result<(), ()> {
    let component = support::component("worker")?;
    let key = component_lifecycle_core::ComponentGeneration {
        component: component.clone(),
        generation: component_lifecycle_core::Generation::first(),
    };
    let implementation = support::implementation("impl-one")?;
    let actions = component_lifecycle_core::reconcile(
        &[component_lifecycle_core::DesiredComponent {
            component,
            implementation: implementation.clone(),
        }],
        &[component_lifecycle_core::CurrentComponent {
            key: key.clone(),
            implementation,
            health: component_lifecycle_core::HealthObservation::CleanupFailed,
        }],
        support::snapshot_id("repair-snapshot")?,
        support::limits()?,
    )
    .map_err(|_| ())?;
    assert_eq!(actions.len(), 1);
    assert_eq!(
        actions,
        vec![component_lifecycle_core::ReconcileAction::Repair(key)]
    );
    Ok(())
}

#[test]
fn reconciliation_rejects_duplicate_desired_identities() -> Result<(), ()> {
    let component = support::component("worker")?;
    let desired = component_lifecycle_core::DesiredComponent {
        component: component.clone(),
        implementation: support::implementation("impl-one")?,
    };
    assert_eq!(
        component_lifecycle_core::reconcile(
            &[desired.clone(), desired],
            &[],
            support::snapshot_id("duplicate-desired")?,
            support::limits()?
        ),
        Err(component_lifecycle_core::ReconcileError::DuplicateDesired(
            component
        ))
    );
    Ok(())
}
