//! Normalized overlay and legacy-vs-normalized parity computation.

use std::collections::BTreeMap;

use kiln_fleet_core::scheduling::MachineTaint;
use rusqlite::Transaction;

use super::normalized_load::{apply_normalized_domain_rows, load_normalized_domain_rows};
use super::normalized_meta::read_fleet_meta;
use super::{
    FleetState, META_KEY_NORMALIZATION_VERSION, META_KEY_SCHEMA, NORMALIZATION_VERSION_V2,
    NormalizedParityMismatch, NormalizedParityReport,
};

pub(super) fn overlay_normalized_fleet_tables(
    transaction: &Transaction<'_>,
    state: &mut FleetState,
) -> Result<(), String> {
    if read_fleet_meta(transaction, META_KEY_SCHEMA)?.is_none() {
        return Ok(());
    }
    let normalized = load_normalized_domain_rows(transaction)?;
    let is_v2 = read_fleet_meta(transaction, META_KEY_NORMALIZATION_VERSION)?.as_deref()
        == Some(NORMALIZATION_VERSION_V2);
    if is_v2 {
        apply_normalized_domain_rows(state, normalized);
        return Ok(());
    }
    state.claims.claims = normalized.claims;
    if let Some(next_fence) = normalized.next_fence {
        state.claims.next_fence = next_fence;
    }
    state.machine_specs = normalized.machine_specs;
    state.machine_statuses = normalized.machine_statuses;
    state.machine_pauses = normalized.machine_pauses;
    state.machine_taints = normalized.machine_taints;
    state.finalizers = normalized.finalizers;
    if let Some(head_rv) = normalized.head_rv
        && head_rv > state.watch.head_rv
    {
        state.watch.head_rv = head_rv;
    }
    Ok(())
}

pub(super) fn compute_normalized_parity(
    transaction: &Transaction<'_>,
    legacy: &FleetState,
) -> Result<NormalizedParityReport, String> {
    let normalized = load_normalized_domain_rows(transaction)?;
    let mut mismatches = normalized.index_mismatches;

    if legacy.claims.claims != normalized.claims {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_claims".to_owned(),
            detail: format!(
                "claims differ (legacy={}, normalized={})",
                legacy.claims.claims.len(),
                normalized.claims.len()
            ),
        });
    }
    if legacy.claims.waiters != normalized.claim_waiters {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_claim_waiters".to_owned(),
            detail: format!(
                "claim waiters differ (legacy={}, normalized={})",
                legacy.claims.waiters.len(),
                normalized.claim_waiters.len()
            ),
        });
    }
    if legacy.claims.resource_leases != normalized.resource_leases {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_resource_leases".to_owned(),
            detail: format!(
                "resource leases differ (legacy={}, normalized={})",
                legacy.claims.resource_leases.len(),
                normalized.resource_leases.len()
            ),
        });
    }
    if let Some(normalized_next_fence) = normalized.next_fence
        && normalized_next_fence != legacy.claims.next_fence
    {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_meta.next_fence".to_owned(),
            detail: format!(
                "next_fence differs (legacy={}, normalized={normalized_next_fence})",
                legacy.claims.next_fence
            ),
        });
    }
    if legacy.sessions.sessions != normalized.sessions {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_sessions".to_owned(),
            detail: format!(
                "sessions differ (legacy={}, normalized={})",
                legacy.sessions.sessions.len(),
                normalized.sessions.len()
            ),
        });
    }
    if legacy.sessions.placing != normalized.session_placing {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_session_placing".to_owned(),
            detail: format!(
                "session placing differs (legacy={}, normalized={})",
                legacy.sessions.placing.len(),
                normalized.session_placing.len()
            ),
        });
    }
    if legacy.decisions.decisions != normalized.decisions {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_decisions".to_owned(),
            detail: format!(
                "decisions differ (legacy={}, normalized={})",
                legacy.decisions.decisions.len(),
                normalized.decisions.len()
            ),
        });
    }
    if legacy.swarms.runs != normalized.swarms {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_swarms".to_owned(),
            detail: format!(
                "swarms differ (legacy={}, normalized={})",
                legacy.swarms.runs.len(),
                normalized.swarms.len()
            ),
        });
    }
    if legacy.disruption_budgets != normalized.disruption_budgets {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_disruption_budgets".to_owned(),
            detail: format!(
                "disruption budgets differ (legacy={}, normalized={})",
                legacy.disruption_budgets.len(),
                normalized.disruption_budgets.len()
            ),
        });
    }
    if legacy.machine_specs != normalized.machine_specs {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_machine_specs".to_owned(),
            detail: format!(
                "machine specs differ (legacy={}, normalized={})",
                legacy.machine_specs.len(),
                normalized.machine_specs.len()
            ),
        });
    }
    if legacy.machine_statuses != normalized.machine_statuses {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_machine_statuses".to_owned(),
            detail: format!(
                "machine statuses differ (legacy={}, normalized={})",
                legacy.machine_statuses.len(),
                normalized.machine_statuses.len()
            ),
        });
    }
    if legacy.machine_pauses != normalized.machine_pauses {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_pauses".to_owned(),
            detail: format!(
                "machine pauses differ (legacy={}, normalized={})",
                legacy.machine_pauses.len(),
                normalized.machine_pauses.len()
            ),
        });
    }
    let legacy_non_empty_taints: BTreeMap<String, Vec<MachineTaint>> = legacy
        .machine_taints
        .iter()
        .filter(|(_, taints)| !taints.is_empty())
        .map(|(host, taints)| (host.clone(), taints.clone()))
        .collect();
    if legacy_non_empty_taints != normalized.machine_taints {
        let legacy_taint_count: usize = legacy_non_empty_taints.values().map(Vec::len).sum();
        let norm_taint_count: usize = normalized.machine_taints.values().map(Vec::len).sum();
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_taints".to_owned(),
            detail: format!(
                "machine taints differ (legacy={legacy_taint_count}, normalized={norm_taint_count})"
            ),
        });
    }
    if legacy.finalizers != normalized.finalizers {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_finalizers".to_owned(),
            detail: format!(
                "finalizers differ (legacy={}, normalized={})",
                legacy.finalizers.len(),
                normalized.finalizers.len()
            ),
        });
    }

    let legacy_head_rv = legacy.watch.head_rv();
    let normalized_head_rv = normalized.head_rv.unwrap_or(0);
    if legacy_head_rv != normalized_head_rv {
        mismatches.push(NormalizedParityMismatch {
            domain: "fleet_meta.head_rv".to_owned(),
            detail: format!(
                "head_rv differs (legacy={legacy_head_rv}, normalized={normalized_head_rv})"
            ),
        });
    }

    let taints_count: usize = normalized.machine_taints.values().map(Vec::len).sum();
    Ok(NormalizedParityReport {
        in_sync: mismatches.is_empty(),
        legacy_head_rv,
        normalized_head_rv,
        claims_count: normalized.claims.len(),
        sessions_count: normalized.sessions.len(),
        decisions_count: normalized.decisions.len(),
        swarms_count: normalized.swarms.len(),
        disruption_budgets_count: normalized.disruption_budgets.len(),
        machine_specs_count: normalized.machine_specs.len(),
        machine_statuses_count: normalized.machine_statuses.len(),
        pauses_count: normalized.machine_pauses.len(),
        taints_count,
        finalizers_count: normalized.finalizers.len(),
        mismatches,
    })
}
