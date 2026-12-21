//! Accelerator GRES-aware routing, hot-plug reconciliation, and fleet capacity aggregation
//! over `molten.compute.offer.v1` offers.

use std::collections::{BTreeMap, BTreeSet};

/// Inputs for [`choose_machine_with_gres`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct GresChoiceInput<'a> {
    pub(crate) inventory: &'a kiln_adapter_herdr::HerdrInventory,
    pub(crate) occupancy: &'a kiln_adapter_herdr::Occupancy,
    pub(crate) kinds: &'a [kiln_adapter_herdr::AgentKind],
    pub(crate) repository: &'a str,
    pub(crate) requirement: &'a kiln_adapter_herdr::WorkloadGresRequirement,
    pub(crate) now_ms: u64,
    pub(crate) policy: &'a kiln_adapter_herdr::PressurePolicy,
}

/// Inputs for [`reconcile_hotplug_for_repository`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct HotplugRepoReconcileInput<'a> {
    pub(crate) previous_offers: &'a BTreeMap<String, kiln_adapter_herdr::ComputeOfferV1>,
    pub(crate) current_offers: &'a BTreeMap<String, kiln_adapter_herdr::ComputeOfferV1>,
    pub(crate) active_leases: &'a [kiln_adapter_herdr::ActiveAcceleratorLease],
    pub(crate) inventory: &'a kiln_adapter_herdr::HerdrInventory,
    pub(crate) occupancy: &'a kiln_adapter_herdr::Occupancy,
    pub(crate) kinds: &'a [kiln_adapter_herdr::AgentKind],
    pub(crate) repository: &'a str,
    pub(crate) now_ms: u64,
    pub(crate) policy: &'a kiln_adapter_herdr::PressurePolicy,
}

/// Choose a machine, agent slot, and accelerator GRES binding for `input.repository`,
/// respecting VRAM headroom, Bao CAS weight locality, KV-cache prefix affinity,
/// NPU/accelerator preferences, and optional RDMA/TB multi-node spillover.
#[must_use]
pub(crate) fn choose_machine_with_gres(
    input: &GresChoiceInput<'_>,
) -> Option<kiln_adapter_herdr::GresPlacementDecision> {
    let filtered = occupancy_for_repository(input.inventory, input.occupancy, input.repository);
    kiln_adapter_herdr::place_with_gres(&kiln_adapter_herdr::GresPlacementInput {
        inventory: input.inventory,
        occupancy: &filtered,
        kind_preferences: input.kinds,
        requirement: input.requirement,
        now_ms: input.now_ms,
        policy: input.policy,
        fleet_pressure: Some(&input.occupancy.pressure),
    })
}

/// Reconcile hot-plug accelerator changes (such as USB4 RTX 5080 attach/detach) and
/// compute clean replacement placements restricted to machines holding `input.repository`.
#[must_use]
pub(crate) fn reconcile_hotplug_for_repository(
    input: &HotplugRepoReconcileInput<'_>,
) -> Vec<kiln_adapter_herdr::HotplugTransition> {
    let filtered = occupancy_for_repository(input.inventory, input.occupancy, input.repository);
    kiln_adapter_herdr::reconcile_hotplug_offers(&kiln_adapter_herdr::HotplugReconcileInput {
        previous_offers: input.previous_offers,
        current_offers: input.current_offers,
        active_leases: input.active_leases,
        inventory: input.inventory,
        occupancy: &filtered,
        kind_preferences: input.kinds,
        now_ms: input.now_ms,
        policy: input.policy,
    })
}

/// Aggregate real live fleet GPU/accelerator GRES counts and VRAM headroom from
/// observed [`kiln_adapter_herdr::HostPressure`] readings (replacing hardcoded `0`).
///
/// Hosts advertising validated `molten.compute.offer.v1` offers contribute their
/// exact attached accelerator counts and VRAM totals; legacy hosts reporting only
/// scalar `gpu_permille: Some(_)` contribute 1 compute GPU so live GPUs are never
/// reported as zero.
#[must_use]
pub(crate) fn summarize_observed_fleet_gres<'a>(
    pressures: impl IntoIterator<Item = &'a kiln_adapter_herdr::HostPressure>,
) -> kiln_adapter_herdr::FleetGresSummary {
    let mut offers = Vec::new();
    let mut legacy_gpu_hosts: u32 = 0;

    for reading in pressures {
        if reading.validate().is_err() {
            continue;
        }
        if let Some(offer) = &reading.compute_offer {
            offers.push(offer);
        } else if reading.gpu_permille.is_some() {
            legacy_gpu_hosts = legacy_gpu_hosts.saturating_add(1);
        }
    }

    let mut summary = kiln_adapter_herdr::summarize_fleet_gres(offers);
    summary.fleet_max_gpus = summary.fleet_max_gpus.saturating_add(legacy_gpu_hosts);
    summary.attached_accelerators = summary
        .attached_accelerators
        .saturating_add(legacy_gpu_hosts);
    summary
}

fn occupancy_for_repository(
    inventory: &kiln_adapter_herdr::HerdrInventory,
    occupancy: &kiln_adapter_herdr::Occupancy,
    repository: &str,
) -> kiln_adapter_herdr::Occupancy {
    let with_checkout: BTreeSet<&str> = inventory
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
