//! Shared DRF fair-share quota, usage, and capacity collection helpers.

use std::borrow::ToOwned;

/// Default tenant key used when no work item, usage row, or project exists.
pub(crate) const DEFAULT_FAIRNESS_TENANT: &str = "default";

/// Compute aggregate fleet attempt slot capacity from configured machines and
/// live slot overrides.
pub(crate) fn compute_total_attempt_slots(
    service: &crate::api::Service,
) -> Result<usize, String> {
    let configured_slots = service
        .config
        .machines()
        .into_iter()
        .try_fold(0_usize, |acc, host| {
            let slots = usize::try_from(service.effective_machine_slots(host)).map_err(|_| {
                format!("configured slots for machine {host} exceed platform capacity")
            })?;
            Ok::<usize, String>(acc.saturating_add(slots))
        })?;
    if configured_slots > 0 {
        Ok(configured_slots)
    } else {
        Ok(service
            .config
            .machines()
            .len()
            .max(1)
            .saturating_mul(kiln_fleet_core::fairness::DEFAULT_MAX_ACTIVE_ATTEMPTS))
    }
}

/// Collect active per-tenant attempt usage from a consistent [`kiln_implementer::FleetSnapshot`].
pub(crate) fn collect_tenant_usage(
    snap: &kiln_implementer::FleetSnapshot,
    resolve_meta_tenant: &dyn Fn(&str) -> Option<String>,
) -> Vec<kiln_fleet_core::fairness::TenantUsage> {
    let mut active_by_tenant: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    for view in &snap.attempt_views {
        if !view.held_by_fleet {
            continue;
        }
        let tenant = snap
            .attempts
            .get(&view.attempt)
            .and_then(|attempt| {
                if let Some(tenant) = resolve_meta_tenant(attempt.work_identity.as_str()) {
                    return Some(tenant);
                }
                snap.work
                    .current()
                    .chain(snap.work.superseded())
                    .find(|work| work.identity().is_ok_and(|id| id == attempt.work_identity))
                    .map(|work| work.repository.to_ascii_lowercase())
            })
            .unwrap_or_else(|| DEFAULT_FAIRNESS_TENANT.to_owned());
        *active_by_tenant.entry(tenant).or_insert(0) += 1;
    }
    active_by_tenant
        .into_iter()
        .map(
            |(tenant, active_attempts)| kiln_fleet_core::fairness::TenantUsage {
                tenant,
                active_attempts,
                active_gpu_slots: 0,
            },
        )
        .collect()
}

/// Convert [`kiln_impl_core::ImplementationWork`] priority (higher `u8` = higher priority)
/// into [`kiln_fleet_core::fairness::FairWorkCandidate`] priority (lower `u8` = higher priority).
#[must_use]
pub(crate) const fn work_priority_to_fair_priority(work_priority: u8) -> u8 {
    u8::MAX.saturating_sub(work_priority)
}

/// Build a non-empty, deterministic list of [`kiln_fleet_core::fairness::TenantQuota`]
/// records merging explicit overrides, enrolled projects/repositories, active
/// usage tenants, and queued candidates.
pub(crate) fn build_tenant_quotas(
    service: &crate::api::Service,
    explicit_quotas: &[kiln_fleet_core::fairness::TenantQuota],
    candidates: &[kiln_fleet_core::fairness::FairWorkCandidate],
    usage: &[kiln_fleet_core::fairness::TenantUsage],
    total_attempt_slots: usize,
) -> Vec<kiln_fleet_core::fairness::TenantQuota> {
    let mut by_key: std::collections::BTreeMap<String, kiln_fleet_core::fairness::TenantQuota> =
        std::collections::BTreeMap::new();
    let default_cap = total_attempt_slots.clamp(
        1,
        kiln_fleet_core::fairness::DEFAULT_MAX_ACTIVE_ATTEMPTS,
    );

    let insert_default =
        |map: &mut std::collections::BTreeMap<String, kiln_fleet_core::fairness::TenantQuota>,
         raw: &str| {
            let key = raw.trim().to_ascii_lowercase();
            if key.is_empty() {
                return;
            }
            map.entry(key.clone())
                .or_insert_with(|| kiln_fleet_core::fairness::TenantQuota {
                    tenant: key,
                    weight: kiln_fleet_core::fairness::DEFAULT_TENANT_WEIGHT,
                    max_active_attempts: default_cap,
                    max_gpu_slots: kiln_fleet_core::fairness::DEFAULT_MAX_GPU_SLOTS,
                    borrow_idle: kiln_fleet_core::fairness::DEFAULT_BORROW_IDLE,
                });
        };

    for repo in &service.store.enrollment.repositories {
        insert_default(&mut by_key, repo);
    }
    if let Ok(projects) = service.projects.list() {
        for project in projects {
            if project.enabled {
                insert_default(&mut by_key, &project.repository);
            }
        }
    }
    for row in usage {
        insert_default(&mut by_key, &row.tenant);
    }
    for candidate in candidates {
        insert_default(&mut by_key, &candidate.tenant);
    }

    for quota in explicit_quotas {
        let key = quota.tenant.trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }
        let mut normalized = quota.clone();
        normalized.tenant = key.clone();
        by_key.insert(key, normalized);
    }

    if by_key.is_empty() {
        insert_default(&mut by_key, DEFAULT_FAIRNESS_TENANT);
    }
    by_key.into_values().collect()
}
