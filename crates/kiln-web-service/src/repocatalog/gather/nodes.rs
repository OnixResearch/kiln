pub(super) fn build_host_census(
    coordinator_machine: &str,
    now_ms: u64,
    local: &super::super::model::LocalObservation,
    fleet: &super::super::model::FleetObservation,
    all_copies: &[kiln_ci_core::repository_catalog::FleetLocalCopy],
) -> Vec<super::super::HostCensusSummary> {
    let mut per_machine: std::collections::BTreeMap<String, super::super::HostCensusSummary> =
        std::collections::BTreeMap::new();
    seed_coordinator_host(&mut per_machine, coordinator_machine, now_ms, local);
    merge_fleet_hosts(&mut per_machine, fleet);
    tally_copy_hosts(&mut per_machine, all_copies);
    per_machine.into_values().collect()
}

fn seed_coordinator_host(
    per_machine: &mut std::collections::BTreeMap<String, super::super::HostCensusSummary>,
    coordinator_machine: &str,
    now_ms: u64,
    local: &super::super::model::LocalObservation,
) {
    if !local.copies.is_empty() || local.error.is_some() {
        let health = if local.error.is_some() && local.copies.is_empty() {
            kiln_ci_core::repository_catalog::CopyHealth::Unavailable
        } else {
            kiln_ci_core::repository_catalog::CopyHealth::Available
        };
        per_machine.insert(
            coordinator_machine.to_owned(),
            super::super::HostCensusSummary {
                machine: coordinator_machine.to_owned(),
                health,
                copy_count: 0,
                dirty_count: 0,
                cairn_count: 0,
                error: local.error.clone(),
                observed_at_ms: Some(now_ms),
            },
        );
    }
}

fn merge_fleet_hosts(
    per_machine: &mut std::collections::BTreeMap<String, super::super::HostCensusSummary>,
    fleet: &super::super::model::FleetObservation,
) {
    for host in &fleet.hosts {
        let entry = per_machine.entry(host.machine.clone()).or_insert_with(|| {
            super::super::HostCensusSummary {
                machine: host.machine.clone(),
                health: host.health,
                copy_count: host.copy_count,
                dirty_count: 0,
                cairn_count: 0,
                error: host.error.clone(),
                observed_at_ms: fleet.observed_at_ms,
            }
        });
        if host.health == kiln_ci_core::repository_catalog::CopyHealth::Unavailable {
            entry.health = kiln_ci_core::repository_catalog::CopyHealth::Unavailable;
            if entry.error.is_none() {
                entry.error = host.error.clone();
            }
        }
    }
}

fn tally_copy_hosts(
    per_machine: &mut std::collections::BTreeMap<String, super::super::HostCensusSummary>,
    all_copies: &[kiln_ci_core::repository_catalog::FleetLocalCopy],
) {
    for copy in all_copies {
        let entry = per_machine.entry(copy.machine.clone()).or_insert_with(|| {
            super::super::HostCensusSummary {
                machine: copy.machine.clone(),
                health: copy.health,
                copy_count: 0,
                dirty_count: 0,
                cairn_count: 0,
                error: copy.error.clone(),
                observed_at_ms: copy.observed_at_ms,
            }
        });
        entry.copy_count = entry.copy_count.saturating_add(1);
        if copy.dirty == Some(true) {
            entry.dirty_count = entry.dirty_count.saturating_add(1);
        }
        entry.cairn_count = entry
            .cairn_count
            .saturating_add(copy.cairn_count.unwrap_or(0));
        if copy.health == kiln_ci_core::repository_catalog::CopyHealth::Unavailable
            && entry.copy_count == 1
        {
            entry.health = kiln_ci_core::repository_catalog::CopyHealth::Unavailable;
            if entry.error.is_none() {
                entry.error = copy.error.clone();
            }
        }
    }
}

pub(super) fn summarize_repositories(
    repositories: &[kiln_ci_core::repository_catalog::RepositoryRecord],
) -> super::super::CatalogSummary {
    let mut summary = super::super::CatalogSummary {
        total: repositories.len(),
        synced: 0,
        diverged: 0,
        dirty: 0,
        unknown: 0,
        local_only: 0,
        total_local_copies: 0,
        total_cairns: 0,
    };
    for repo in repositories {
        match repo.sync_status {
            kiln_ci_core::repository_catalog::FleetSyncStatus::Synced => {
                summary.synced = summary.synced.saturating_add(1);
            }
            kiln_ci_core::repository_catalog::FleetSyncStatus::Diverged => {
                summary.diverged = summary.diverged.saturating_add(1);
            }
            kiln_ci_core::repository_catalog::FleetSyncStatus::Dirty => {
                summary.dirty = summary.dirty.saturating_add(1);
            }
            kiln_ci_core::repository_catalog::FleetSyncStatus::Unknown => {
                summary.unknown = summary.unknown.saturating_add(1);
            }
            kiln_ci_core::repository_catalog::FleetSyncStatus::LocalOnly => {
                summary.local_only = summary.local_only.saturating_add(1);
            }
        }
        summary.total_local_copies = summary
            .total_local_copies
            .saturating_add(repo.local_copies.len());
        summary.total_cairns = summary.total_cairns.saturating_add(repo.total_cairns);
    }
    summary
}
