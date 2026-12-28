pub const IDENTITY_BYTES: u32 = 64;
pub const COMPONENTS: u32 = 16;
pub const BINDINGS: u32 = 16;
pub const EFFECTS: u32 = 16;

pub fn limits() -> Result<component_lifecycle_core::Limits, ()> {
    component_lifecycle_core::Limits::new(IDENTITY_BYTES, COMPONENTS, BINDINGS, EFFECTS)
        .map_err(|_| ())
}

pub fn component(value: &str) -> Result<component_lifecycle_core::ComponentId, ()> {
    component_lifecycle_core::ComponentId::parse(value, limits()?).map_err(|_| ())
}

pub fn implementation(value: &str) -> Result<component_lifecycle_core::ImplementationId, ()> {
    component_lifecycle_core::ImplementationId::parse(value, limits()?).map_err(|_| ())
}

pub fn interface(value: &str) -> Result<component_lifecycle_core::InterfaceId, ()> {
    component_lifecycle_core::InterfaceId::parse(value, limits()?).map_err(|_| ())
}

pub fn requirement_id(value: &str) -> Result<component_lifecycle_core::RequirementId, ()> {
    component_lifecycle_core::RequirementId::parse(value, limits()?).map_err(|_| ())
}

pub fn provision_id(value: &str) -> Result<component_lifecycle_core::ProvisionId, ()> {
    component_lifecycle_core::ProvisionId::parse(value, limits()?).map_err(|_| ())
}

pub fn snapshot_id(value: &str) -> Result<component_lifecycle_core::SnapshotId, ()> {
    component_lifecycle_core::SnapshotId::parse(value, limits()?).map_err(|_| ())
}

pub fn key(
    value: &str,
    generation: component_lifecycle_core::Generation,
) -> Result<component_lifecycle_core::ComponentGeneration, ()> {
    Ok(component_lifecycle_core::ComponentGeneration {
        component: component(value)?,
        generation,
    })
}

pub fn sample_snapshot() -> Result<
    (
        component_lifecycle_core::ProviderSnapshot,
        component_lifecycle_core::ComponentGeneration,
        component_lifecycle_core::ComponentGeneration,
    ),
    (),
> {
    let contract = interface("log-v1")?;
    let provider_key = key("provider", component_lifecycle_core::Generation::first())?;
    let consumer_key = key("consumer", component_lifecycle_core::Generation::first())?;
    let provider = component_lifecycle_core::ComponentDeclaration {
        key: provider_key.clone(),
        implementation: implementation("provider-impl-b3:01")?,
        requirements: Vec::new(),
        provisions: vec![component_lifecycle_core::Provision {
            id: provision_id("log-provider")?,
            interface: contract.clone(),
        }],
    };
    let consumer = component_lifecycle_core::ComponentDeclaration {
        key: consumer_key.clone(),
        implementation: implementation("consumer-impl-b3:02")?,
        requirements: vec![component_lifecycle_core::Requirement {
            id: requirement_id("log-required")?,
            interface: contract,
        }],
        provisions: Vec::new(),
    };
    debug_assert_ne!(provider_key, consumer_key);
    debug_assert_eq!(provider.provisions.len(), 1);
    let snapshot = component_lifecycle_core::admit_snapshot(
        snapshot_id("snapshot-b3:03")?,
        vec![consumer, provider],
        limits()?,
    )
    .map_err(|_| ())?;
    Ok((snapshot, provider_key, consumer_key))
}
