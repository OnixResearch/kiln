//! Unit tests for compute autoscaling provisioners.

mod batch;
#[cfg(feature = "hcloud-provisioner")]
mod remote;
mod sandbox;

pub(super) fn sample_spec() -> kiln_fleet_core::autoscaler::AutoscalePoolSpec {
    kiln_fleet_core::autoscaler::AutoscalePoolSpec {
        pool_id: "nix-builders".into(),
        provider: kiln_fleet_core::autoscaler::ComputeProviderKind::MicroVmPool,
        min_workers: 1,
        max_workers: 8,
        target_queue_per_worker: 2,
        scale_up_cooldown_ms: 30_000,
        scale_down_cooldown_ms: 60_000,
        max_scale_step: 4,
        unit_cost_cents_per_hour: 100,
        max_hourly_budget_cents: 1_000,
    }
}
