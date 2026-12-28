//! Machine capacity accounting and pressure-aware machine selection.

/// Inputs for [`choose_machine_with_policy`].
#[derive(Clone, Copy, Debug)]
pub struct MachineChoiceInput<'a> {
    pub inventory: &'a kiln_adapter_herdr::HerdrInventory,
    pub occupancy: &'a kiln_adapter_herdr::Occupancy,
    pub kinds: &'a [kiln_adapter_herdr::AgentKind],
    pub repository: &'a str,
    pub now_ms: u64,
    pub policy: &'a kiln_adapter_herdr::PressurePolicy,
}

/// Free slots of the dispatch kinds on machines observed this round.
#[must_use]
pub fn free_slots(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    occupancy: &kiln_adapter_herdr::Occupancy,
    kinds: &[kiln_adapter_herdr::AgentKind],
) -> u32 {
    free_slots_with_overrides(inventory, occupancy, kinds, |_| None)
}

/// Free slots of the dispatch kinds on machines observed this round, honoring
/// any live per-machine slot cap overrides returned by `override_cap`.
#[must_use]
pub fn free_slots_with_overrides<F>(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    occupancy: &kiln_adapter_herdr::Occupancy,
    kinds: &[kiln_adapter_herdr::AgentKind],
    mut override_cap: F,
) -> u32
where
    F: FnMut(&str) -> Option<u32>,
{
    inventory
        .machines
        .iter()
        .filter_map(|machine| match occupancy.machines.get(&machine.label) {
            Some(kiln_adapter_herdr::MachineLoad::Available(counts)) => Some(machine_free_slots(
                machine,
                counts,
                kinds,
                override_cap(&machine.label),
            )),
            Some(kiln_adapter_herdr::MachineLoad::Unavailable(_)) | None => None,
        })
        .fold(0_u32, u32::saturating_add)
}

fn machine_free_slots(
    machine: &kiln_adapter_herdr::HerdrMachine,
    counts: &kiln_adapter_herdr::KindCounts,
    kinds: &[kiln_adapter_herdr::AgentKind],
    override_cap: Option<u32>,
) -> u32 {
    if let Some(cap) = override_cap {
        let has_supported_kind = machine
            .agents
            .iter()
            .any(|agent| kinds.contains(&agent.kind));
        if !has_supported_kind {
            return 0;
        }
        let used = kinds
            .iter()
            .map(|kind| counts.get(kind).copied().unwrap_or(0))
            .fold(0_u32, u32::saturating_add);
        return cap.saturating_sub(used);
    }
    kinds
        .iter()
        .map(|kind| {
            machine
                .slots(*kind)
                .saturating_sub(counts.get(kind).copied().unwrap_or(0))
        })
        .fold(0_u32, u32::saturating_add)
}

/// The machine the provider would place `repository`'s work on now.
#[must_use]
pub fn choose_machine(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    occupancy: &kiln_adapter_herdr::Occupancy,
    kinds: &[kiln_adapter_herdr::AgentKind],
    repository: &str,
) -> Option<String> {
    let filtered = occupancy_for_repository(inventory, occupancy, repository);
    kiln_adapter_herdr::place(inventory, &filtered, kinds).map(|placement| placement.machine)
}

/// The machine the provider would place `repository`'s work on now under
/// explicit resource pressure ceilings and freshness policy.
#[must_use]
pub fn choose_machine_with_policy(input: &MachineChoiceInput<'_>) -> Option<String> {
    let filtered = occupancy_for_repository(input.inventory, input.occupancy, input.repository);
    kiln_adapter_herdr::place_with_policy(
        input.inventory,
        &filtered,
        input.kinds,
        input.now_ms,
        input.policy,
    )
    .map(|placement| placement.machine)
}

pub(super) fn occupancy_for_repository(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    occupancy: &kiln_adapter_herdr::Occupancy,
    repository: &str,
) -> kiln_adapter_herdr::Occupancy {
    let with_checkout: std::collections::BTreeSet<&str> = inventory
        .machines
        .iter()
        .filter(|machine| machine.checkout(repository).is_some())
        .map(|machine| machine.label.as_str())
        .collect();
    kiln_adapter_herdr::Occupancy {
        machines: occupancy
            .machines
            .iter()
            .filter(|(label, _)| with_checkout.contains(label.as_str()))
            .map(|(label, load)| (label.clone(), load.clone()))
            .collect(),
        pressure: occupancy
            .pressure
            .iter()
            .filter(|(label, _)| with_checkout.contains(label.as_str()))
            .map(|(label, reading)| (label.clone(), reading.clone()))
            .collect(),
    }
}
