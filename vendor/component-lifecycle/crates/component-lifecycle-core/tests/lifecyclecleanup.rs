//! Positive and negative lifecycle and cleanup tests.

mod support;

fn active_lifecycle() -> Result<
    (
        component_lifecycle_core::Lifecycle,
        component_lifecycle_core::LifecycleFence,
    ),
    (),
> {
    let (snapshot, _, consumer) = support::sample_snapshot()?;
    let target = component_lifecycle_core::resolve_target(&snapshot, &consumer).map_err(|_| ())?;
    let committed = component_lifecycle_core::commit_view(
        &snapshot,
        &consumer,
        target.clone(),
        support::limits()?,
    )
    .map_err(|_| ())?;
    let lifecycle = component_lifecycle_core::Lifecycle::new(
        consumer,
        component_lifecycle_core::LifecycleEpisode::first(),
    );
    let fence = lifecycle.fence().clone();
    let lifecycle = lifecycle.begin_activation(&fence, target).map_err(|_| ())?;
    let lifecycle = lifecycle
        .activation_succeeded(&fence, committed)
        .map_err(|_| ())?;
    debug_assert_eq!(
        lifecycle.phase(),
        component_lifecycle_core::LifecyclePhase::Active
    );
    debug_assert_eq!(lifecycle.fence(), &fence);
    Ok((lifecycle, fence))
}

#[test]
fn drain_during_activation_waits_for_activation_completion() -> Result<(), ()> {
    let (snapshot, _, consumer) = support::sample_snapshot()?;
    let target = component_lifecycle_core::resolve_target(&snapshot, &consumer).map_err(|_| ())?;
    let committed = component_lifecycle_core::commit_view(
        &snapshot,
        &consumer,
        target.clone(),
        support::limits()?,
    )
    .map_err(|_| ())?;
    let lifecycle = component_lifecycle_core::Lifecycle::new(
        consumer,
        component_lifecycle_core::LifecycleEpisode::first(),
    );
    let fence = lifecycle.fence().clone();
    let lifecycle = lifecycle.begin_activation(&fence, target).map_err(|_| ())?;
    let lifecycle = lifecycle.request_drain(&fence).map_err(|_| ())?;
    assert_eq!(
        lifecycle.phase(),
        component_lifecycle_core::LifecyclePhase::Activating
    );
    let lifecycle = lifecycle
        .activation_succeeded(&fence, committed)
        .map_err(|_| ())?;
    assert_eq!(
        lifecycle.phase(),
        component_lifecycle_core::LifecyclePhase::Draining
    );
    Ok(())
}

#[test]
fn stale_episode_cannot_change_lifecycle() -> Result<(), ()> {
    let (lifecycle, fence) = active_lifecycle()?;
    let stale = component_lifecycle_core::LifecycleFence {
        component: fence.component,
        episode: component_lifecycle_core::LifecycleEpisode::new(
            fence.episode.get().checked_add(1).ok_or(())?,
        )
        .map_err(|_| ())?,
    };
    assert_eq!(
        lifecycle.clone().request_drain(&stale),
        Err(component_lifecycle_core::LifecycleError::StaleEpisode)
    );
    assert_eq!(
        lifecycle.phase(),
        component_lifecycle_core::LifecyclePhase::Active
    );
    Ok(())
}

#[test]
fn drain_fences_new_use_and_waits_for_existing_use() -> Result<(), ()> {
    let (lifecycle, fence) = active_lifecycle()?;
    let lifecycle = lifecycle.admit_use(&fence).map_err(|_| ())?;
    let lifecycle = lifecycle.request_drain(&fence).map_err(|_| ())?;
    assert_eq!(
        lifecycle.clone().admit_use(&fence),
        Err(component_lifecycle_core::LifecycleError::InvalidPhase(
            component_lifecycle_core::LifecyclePhase::Draining
        ))
    );
    assert_eq!(
        lifecycle.clone().begin_cleanup(&fence),
        Err(component_lifecycle_core::LifecycleError::UsesRemain(
            lifecycle.uses()
        ))
    );
    let lifecycle = lifecycle.release_use(&fence).map_err(|_| ())?;
    let lifecycle = lifecycle.begin_cleanup(&fence).map_err(|_| ())?;
    let lifecycle = lifecycle.cleanup_succeeded(&fence).map_err(|_| ())?;
    assert_eq!(
        lifecycle.phase(),
        component_lifecycle_core::LifecyclePhase::Cleaned
    );
    Ok(())
}

#[test]
fn use_underflow_is_rejected() -> Result<(), ()> {
    let (lifecycle, fence) = active_lifecycle()?;
    assert_eq!(
        lifecycle.release_use(&fence),
        Err(component_lifecycle_core::LifecycleError::Usage(
            component_lifecycle_core::ScalarError::Zero
        ))
    );
    Ok(())
}

fn effect(value: &str) -> Result<component_lifecycle_core::EffectId, ()> {
    component_lifecycle_core::EffectId::parse(value, support::limits()?).map_err(|_| ())
}

fn operation(value: &str) -> Result<component_lifecycle_core::OperationId, ()> {
    component_lifecycle_core::OperationId::parse(value, support::limits()?).map_err(|_| ())
}

#[test]
fn cleanup_is_reverse_order_and_distinguishes_irreversible_effects() -> Result<(), ()> {
    let (_, fence) = active_lifecycle()?;
    let first = effect("first")?;
    let second = effect("second")?;
    let plan = component_lifecycle_core::plan_cleanup(
        fence.clone(),
        vec![
            component_lifecycle_core::AcquiredEffect {
                id: first.clone(),
                position: component_lifecycle_core::AcquisitionPosition::first(),
                class: component_lifecycle_core::EffectClass::ReversibleState {
                    restore: operation("restore-first")?,
                },
            },
            component_lifecycle_core::AcquiredEffect {
                id: second.clone(),
                position: component_lifecycle_core::AcquisitionPosition::first()
                    .next()
                    .map_err(|_| ())?,
                class: component_lifecycle_core::EffectClass::IrreversibleEmission,
            },
        ],
        support::limits()?,
    )
    .map_err(|_| ())?;
    assert_eq!(plan.entries.first().ok_or(())?.effect, second);
    assert_eq!(plan.entries.first().ok_or(())?.action, None);
    assert!(matches!(
        plan.entries.get(1).and_then(|entry| entry.action.as_ref()),
        Some(component_lifecycle_core::CleanupAction::Restore(_))
    ));
    let tracker = component_lifecycle_core::CleanupTracker::new(plan);
    assert_eq!(
        tracker.verdict(),
        Err(component_lifecycle_core::CleanupObservationError::Incomplete)
    );
    let tracker = tracker
        .observe(
            &fence,
            &first,
            component_lifecycle_core::CleanupActionState::Succeeded,
        )
        .map_err(|_| ())?;
    assert_eq!(
        tracker.verdict().map_err(|_| ())?,
        component_lifecycle_core::CleanupVerdict::CompletedWithIrreversibleEffects
    );
    Ok(())
}

#[test]
fn failed_cleanup_can_be_retried_but_wrong_fence_is_rejected() -> Result<(), ()> {
    let (_, fence) = active_lifecycle()?;
    let effect_id = effect("resource")?;
    let plan = component_lifecycle_core::plan_cleanup(
        fence.clone(),
        vec![component_lifecycle_core::AcquiredEffect {
            id: effect_id.clone(),
            position: component_lifecycle_core::AcquisitionPosition::first(),
            class: component_lifecycle_core::EffectClass::CompensatableEmission {
                compensate: component_lifecycle_core::CompensationId::parse(
                    "compensate-resource",
                    support::limits()?,
                )
                .map_err(|_| ())?,
            },
        }],
        support::limits()?,
    )
    .map_err(|_| ())?;
    let tracker = component_lifecycle_core::CleanupTracker::new(plan);
    let tracker = tracker
        .observe(
            &fence,
            &effect_id,
            component_lifecycle_core::CleanupActionState::Failed,
        )
        .map_err(|_| ())?;
    assert_eq!(
        tracker.verdict(),
        Err(component_lifecycle_core::CleanupObservationError::Incomplete)
    );
    let tracker = tracker
        .observe(
            &fence,
            &effect_id,
            component_lifecycle_core::CleanupActionState::Succeeded,
        )
        .map_err(|_| ())?;
    assert_eq!(
        tracker.verdict().map_err(|_| ())?,
        component_lifecycle_core::CleanupVerdict::Cleaned
    );
    let stale = component_lifecycle_core::LifecycleFence {
        component: fence.component,
        episode: fence.episode.next().map_err(|_| ())?,
    };
    assert_eq!(
        tracker.observe(
            &stale,
            &effect_id,
            component_lifecycle_core::CleanupActionState::Succeeded
        ),
        Err(component_lifecycle_core::CleanupObservationError::StaleEpisode)
    );
    Ok(())
}
