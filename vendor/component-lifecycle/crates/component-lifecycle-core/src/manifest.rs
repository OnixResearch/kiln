//! Component declarations and immutable provider snapshot admission.

/// One exact component generation key.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct ComponentGeneration {
    /// Stable component identity.
    pub component: crate::name::ComponentId,
    /// Exact component generation.
    pub generation: crate::counter::Generation,
}

/// One declared required interface.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Requirement {
    /// Stable requirement identity.
    pub id: crate::name::RequirementId,
    /// Exact interface contract identity.
    pub interface: crate::name::InterfaceId,
}

/// One declared provided interface.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Provision {
    /// Stable provision identity.
    pub id: crate::name::ProvisionId,
    /// Exact interface contract identity.
    pub interface: crate::name::InterfaceId,
}

/// One component generation declaration.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ComponentDeclaration {
    /// Exact component generation key.
    pub key: ComponentGeneration,
    /// Immutable implementation identity.
    pub implementation: crate::name::ImplementationId,
    /// Declared interface requirements.
    pub requirements: alloc::vec::Vec<Requirement>,
    /// Declared interface provisions.
    pub provisions: alloc::vec::Vec<Provision>,
}

/// An immutable admitted provider snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProviderSnapshot {
    id: crate::name::SnapshotId,
    components: alloc::vec::Vec<ComponentDeclaration>,
}

impl ProviderSnapshot {
    /// Returns the immutable snapshot identity.
    #[must_use]
    pub const fn id(&self) -> &crate::name::SnapshotId {
        &self.id
    }

    /// Returns the deterministically ordered component declarations.
    #[must_use]
    pub fn components(&self) -> &[ComponentDeclaration] {
        &self.components
    }

    /// Finds one exact component generation.
    #[must_use]
    pub fn component(&self, key: &ComponentGeneration) -> Option<&ComponentDeclaration> {
        self.components
            .binary_search_by(|candidate| candidate.key.cmp(key))
            .ok()
            .and_then(|index| self.components.get(index))
    }
}

/// A snapshot admission failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CatalogError {
    /// The component count exceeds the configured bound.
    TooManyComponents,
    /// A component has too many interface declarations.
    TooManyBindings(ComponentGeneration),
    /// Two components have the same exact generation key.
    DuplicateComponent(ComponentGeneration),
    /// A component has a duplicate requirement identity.
    DuplicateRequirement(ComponentGeneration, crate::name::RequirementId),
    /// A component has a duplicate provision identity.
    DuplicateProvision(ComponentGeneration, crate::name::ProvisionId),
}

fn duplicate_requirement(component: &ComponentDeclaration) -> Option<crate::name::RequirementId> {
    let mut seen = alloc::collections::BTreeSet::new();
    component.requirements.iter().find_map(|requirement| {
        (!seen.insert(requirement.id.clone())).then(|| requirement.id.clone())
    })
}

fn duplicate_provision(component: &ComponentDeclaration) -> Option<crate::name::ProvisionId> {
    let mut seen = alloc::collections::BTreeSet::new();
    component
        .provisions
        .iter()
        .find_map(|provision| (!seen.insert(provision.id.clone())).then(|| provision.id.clone()))
}

/// Admits one immutable provider snapshot.
pub fn admit_snapshot(
    id: crate::name::SnapshotId,
    mut components: alloc::vec::Vec<ComponentDeclaration>,
    limits: crate::bounds::Limits,
) -> Result<ProviderSnapshot, CatalogError> {
    debug_assert!(limits.max_components() > 0);
    debug_assert!(limits.max_bindings() > 0);
    if !crate::bounds::within_bound(components.len(), limits.max_components()) {
        return Err(CatalogError::TooManyComponents);
    }
    for component in &components {
        let binding_count = component
            .requirements
            .len()
            .checked_add(component.provisions.len())
            .ok_or_else(|| CatalogError::TooManyBindings(component.key.clone()))?;
        if !crate::bounds::within_bound(binding_count, limits.max_bindings()) {
            return Err(CatalogError::TooManyBindings(component.key.clone()));
        }
        if let Some(requirement) = duplicate_requirement(component) {
            return Err(CatalogError::DuplicateRequirement(
                component.key.clone(),
                requirement,
            ));
        }
        if let Some(provision) = duplicate_provision(component) {
            return Err(CatalogError::DuplicateProvision(
                component.key.clone(),
                provision,
            ));
        }
    }
    components.sort_by(|left, right| left.key.cmp(&right.key));
    debug_assert!(components.iter().all(|component| {
        crate::bounds::within_bound(
            component
                .requirements
                .len()
                .saturating_add(component.provisions.len()),
            limits.max_bindings(),
        )
    }));
    if let Some(pair) = components
        .windows(2)
        .find(|pair| pair[0].key == pair[1].key)
    {
        return Err(CatalogError::DuplicateComponent(pair[0].key.clone()));
    }
    Ok(ProviderSnapshot { id, components })
}
