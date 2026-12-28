//! Positive and negative catalog and provider-view tests.

mod support;

#[test]
fn resolves_and_commits_one_exact_provider() -> Result<(), ()> {
    let (snapshot, provider, consumer) = support::sample_snapshot()?;
    let target = component_lifecycle_core::resolve_target(&snapshot, &consumer).map_err(|_| ())?;
    let committed =
        component_lifecycle_core::commit_view(&snapshot, &consumer, target, support::limits()?)
            .map_err(|_| ())?;
    let binding = committed.bindings().first().ok_or(())?;
    assert_eq!(binding.provider, provider);
    assert_eq!(committed.snapshot(), snapshot.id());
    Ok(())
}

#[test]
fn rejects_empty_and_invalid_nominal_identities() -> Result<(), ()> {
    let identity_limits_bytes = support::limits()?;
    assert_eq!(
        component_lifecycle_core::ImplementationId::parse("", identity_limits_bytes),
        Err(component_lifecycle_core::IdentityError::Empty(
            component_lifecycle_core::IdentityKind::Implementation
        ))
    );
    assert_eq!(
        component_lifecycle_core::ImplementationId::parse("native library", identity_limits_bytes,),
        Err(component_lifecycle_core::IdentityError::InvalidByte(
            component_lifecycle_core::IdentityKind::Implementation
        ))
    );
    Ok(())
}

#[test]
fn rejects_duplicate_component_generations() -> Result<(), ()> {
    let (snapshot, _, _) = support::sample_snapshot()?;
    let component = snapshot.components().first().ok_or(())?.clone();
    let duplicate_key = component.key.clone();
    let result = component_lifecycle_core::admit_snapshot(
        support::snapshot_id("duplicate-snapshot")?,
        vec![component.clone(), component],
        support::limits()?,
    );
    assert_eq!(
        result,
        Err(component_lifecycle_core::CatalogError::DuplicateComponent(
            duplicate_key
        ))
    );
    Ok(())
}

#[test]
fn rejects_ambiguous_provider_resolution() -> Result<(), ()> {
    let (snapshot, provider_key, consumer_key) = support::sample_snapshot()?;
    let first_provider = snapshot.component(&provider_key).ok_or(())?.clone();
    let second_provider = component_lifecycle_core::ComponentDeclaration {
        key: support::key(
            "provider-two",
            component_lifecycle_core::Generation::first(),
        )?,
        implementation: support::implementation("provider-two-impl")?,
        requirements: Vec::new(),
        provisions: vec![component_lifecycle_core::Provision {
            id: support::provision_id("log-provider-two")?,
            interface: first_provider
                .provisions
                .first()
                .ok_or(())?
                .interface
                .clone(),
        }],
    };
    let consumer = snapshot.component(&consumer_key).ok_or(())?.clone();
    let ambiguous = component_lifecycle_core::admit_snapshot(
        support::snapshot_id("ambiguous-snapshot")?,
        vec![consumer, first_provider, second_provider],
        support::limits()?,
    )
    .map_err(|_| ())?;
    let requirement = snapshot
        .component(&consumer_key)
        .and_then(|item| item.requirements.first())
        .ok_or(())?
        .id
        .clone();
    assert_eq!(ambiguous.components().len(), 3);
    assert_eq!(
        component_lifecycle_core::resolve_target(&ambiguous, &consumer_key),
        Err(component_lifecycle_core::ProviderError::ProviderAmbiguous(
            requirement
        ))
    );
    Ok(())
}

#[test]
fn rejects_incomplete_committed_views() -> Result<(), ()> {
    let (snapshot, _, consumer) = support::sample_snapshot()?;
    let empty = component_lifecycle_core::TargetView {
        snapshot: snapshot.id().clone(),
        bindings: Vec::new(),
    };
    let requirement = snapshot
        .component(&consumer)
        .and_then(|item| item.requirements.first())
        .ok_or(())?
        .id
        .clone();
    assert!(snapshot.component(&consumer).is_some());
    assert_eq!(
        component_lifecycle_core::commit_view(&snapshot, &consumer, empty, support::limits()?),
        Err(component_lifecycle_core::ProviderError::RequirementMissing(
            requirement
        ))
    );
    Ok(())
}

#[test]
fn rejects_duplicate_requirement_declarations() -> Result<(), ()> {
    let (snapshot, provider, consumer) = support::sample_snapshot()?;
    let provider_declaration = snapshot.component(&provider).ok_or(())?.clone();
    let mut consumer_declaration = snapshot.component(&consumer).ok_or(())?.clone();
    let requirement: component_lifecycle_core::Requirement =
        consumer_declaration.requirements.first().ok_or(())?.clone();
    consumer_declaration.requirements.push(requirement.clone());
    let result = component_lifecycle_core::admit_snapshot(
        support::snapshot_id("duplicate-requirement")?,
        vec![provider_declaration, consumer_declaration],
        support::limits()?,
    );
    assert_eq!(
        result,
        Err(component_lifecycle_core::CatalogError::DuplicateRequirement(consumer, requirement.id))
    );
    Ok(())
}
