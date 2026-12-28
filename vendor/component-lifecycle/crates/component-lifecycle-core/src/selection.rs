//! Target and committed provider views.

/// One exact provider target.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct TargetBinding {
    /// Consumer requirement identity.
    pub requirement: crate::name::RequirementId,
    /// Provider component generation.
    pub provider: crate::manifest::ComponentGeneration,
    /// Provider implementation identity.
    pub implementation: crate::name::ImplementationId,
    /// Provider provision identity.
    pub provision: crate::name::ProvisionId,
}

/// A complete activation target view.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TargetView {
    /// Immutable provider snapshot identity.
    pub snapshot: crate::name::SnapshotId,
    /// Exact requirement bindings.
    pub bindings: alloc::vec::Vec<TargetBinding>,
}

/// An immutable view committed to active work.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommittedView {
    snapshot: crate::name::SnapshotId,
    bindings: alloc::vec::Vec<TargetBinding>,
}

impl CommittedView {
    /// Returns the committed snapshot identity.
    #[must_use]
    pub const fn snapshot(&self) -> &crate::name::SnapshotId {
        &self.snapshot
    }

    /// Returns the committed bindings.
    #[must_use]
    pub fn bindings(&self) -> &[TargetBinding] {
        &self.bindings
    }
}

/// A provider-view failure.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderError {
    /// The consumer is absent.
    ConsumerMissing(crate::manifest::ComponentGeneration),
    /// No provider satisfies this requirement.
    ProviderMissing(crate::name::RequirementId),
    /// Multiple providers satisfy this requirement.
    ProviderAmbiguous(crate::name::RequirementId),
    /// The target names another snapshot.
    SnapshotMismatch,
    /// The binding count exceeds the limit.
    TooManyBindings,
    /// A requirement occurs more than once.
    DuplicateRequirement(crate::name::RequirementId),
    /// A declared requirement is absent.
    RequirementMissing(crate::name::RequirementId),
    /// A binding names an unknown requirement.
    RequirementUnknown(crate::name::RequirementId),
    /// A binding names an absent provider.
    SelectedProviderMissing(crate::manifest::ComponentGeneration),
    /// A binding has the wrong implementation.
    ImplementationMismatch(crate::manifest::ComponentGeneration),
    /// A binding names an absent or incompatible provision.
    ProvisionMismatch(crate::name::RequirementId),
}

pub(crate) fn candidates(
    snapshot: &crate::manifest::ProviderSnapshot,
    consumer: &crate::manifest::ComponentGeneration,
    requirement: &crate::manifest::Requirement,
) -> alloc::vec::Vec<TargetBinding> {
    snapshot
        .components()
        .iter()
        .filter(|provider| provider.key != *consumer)
        .flat_map(|provider| {
            provider
                .provisions
                .iter()
                .filter(|provision| provision.interface == requirement.interface)
                .map(|provision| TargetBinding {
                    requirement: requirement.id.clone(),
                    provider: provider.key.clone(),
                    implementation: provider.implementation.clone(),
                    provision: provision.id.clone(),
                })
        })
        .collect()
}

/// Resolves a target view only when each requirement has one provider.
pub fn resolve_target(
    snapshot: &crate::manifest::ProviderSnapshot,
    consumer: &crate::manifest::ComponentGeneration,
) -> Result<TargetView, ProviderError> {
    let declaration = snapshot
        .component(consumer)
        .ok_or_else(|| ProviderError::ConsumerMissing(consumer.clone()))?;
    let mut bindings = alloc::vec::Vec::with_capacity(declaration.requirements.len());
    for requirement in &declaration.requirements {
        let matches = candidates(snapshot, consumer, requirement);
        match matches.as_slice() {
            [] => return Err(ProviderError::ProviderMissing(requirement.id.clone())),
            [binding] => bindings.push(binding.clone()),
            _ => return Err(ProviderError::ProviderAmbiguous(requirement.id.clone())),
        }
    }
    bindings.sort_by(|left, right| left.requirement.cmp(&right.requirement));
    Ok(TargetView {
        snapshot: snapshot.id().clone(),
        bindings,
    })
}

fn validate_binding(
    snapshot: &crate::manifest::ProviderSnapshot,
    consumer: &crate::manifest::ComponentDeclaration,
    binding: &TargetBinding,
) -> Result<(), ProviderError> {
    debug_assert!(snapshot.component(&consumer.key).is_some());
    let requirement = consumer
        .requirements
        .iter()
        .find(|item| item.id == binding.requirement)
        .ok_or_else(|| ProviderError::RequirementUnknown(binding.requirement.clone()))?;
    let provider = snapshot
        .component(&binding.provider)
        .ok_or_else(|| ProviderError::SelectedProviderMissing(binding.provider.clone()))?;
    if provider.implementation != binding.implementation {
        return Err(ProviderError::ImplementationMismatch(
            binding.provider.clone(),
        ));
    }
    debug_assert_eq!(provider.key, binding.provider);
    let is_match = provider.provisions.iter().any(|provision| {
        provision.id == binding.provision && provision.interface == requirement.interface
    });
    if !is_match {
        return Err(ProviderError::ProvisionMismatch(
            binding.requirement.clone(),
        ));
    }
    Ok(())
}

/// Validates and freezes one exact target view for active work.
pub fn commit_view(
    snapshot: &crate::manifest::ProviderSnapshot,
    consumer: &crate::manifest::ComponentGeneration,
    target: TargetView,
    limits: crate::bounds::Limits,
) -> Result<CommittedView, ProviderError> {
    debug_assert!(limits.max_bindings() > 0);
    if target.snapshot != *snapshot.id() {
        return Err(ProviderError::SnapshotMismatch);
    }
    if !crate::bounds::within_bound(target.bindings.len(), limits.max_bindings()) {
        return Err(ProviderError::TooManyBindings);
    }
    let declaration = snapshot
        .component(consumer)
        .ok_or_else(|| ProviderError::ConsumerMissing(consumer.clone()))?;
    let mut seen = alloc::collections::BTreeSet::new();
    for binding in &target.bindings {
        if !seen.insert(binding.requirement.clone()) {
            return Err(ProviderError::DuplicateRequirement(
                binding.requirement.clone(),
            ));
        }
        validate_binding(snapshot, declaration, binding)?;
    }
    debug_assert_eq!(seen.len(), target.bindings.len());
    if let Some(requirement) = declaration
        .requirements
        .iter()
        .find(|requirement| !seen.contains(&requirement.id))
    {
        return Err(ProviderError::RequirementMissing(requirement.id.clone()));
    }
    if target.bindings.len() != declaration.requirements.len() {
        let unknown = target
            .bindings
            .iter()
            .find(|binding| {
                !declaration
                    .requirements
                    .iter()
                    .any(|requirement| requirement.id == binding.requirement)
            })
            .map(|binding| binding.requirement.clone());
        if let Some(requirement) = unknown {
            return Err(ProviderError::RequirementUnknown(requirement));
        }
    }
    debug_assert_eq!(target.bindings.len(), declaration.requirements.len());
    let mut bindings = target.bindings;
    bindings.sort_by(|left, right| left.requirement.cmp(&right.requirement));
    Ok(CommittedView {
        snapshot: target.snapshot,
        bindings,
    })
}
