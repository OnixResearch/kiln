//! Full-state sync of normalized fleet tables.

use kiln_fleet_core::scheduling::PauseState;
use kiln_fleet_core::{FleetClaim, ResourceLease};
use kiln_types::ContentId;
use rusqlite::Transaction;

use super::normalized_delta::{
    sync_claim_waiters_delta, sync_disruption_budgets_delta, sync_swarms_delta, sync_taints_delta,
};
use super::normalized_meta::{
    CorruptedKeys, NormalizedSyncCounts, check_normalized_bound, check_open_claim_bound,
    claim_state_tag, diff_map_delta, finalizer_index_fields, read_meta_u64,
    resource_lease_state_tag, session_state_tag, upsert_fleet_meta, upsert_fleet_meta_if_changed,
};
use super::{
    FleetState, META_KEY_HEAD_RV, META_KEY_NEXT_FENCE, META_KEY_NORMALIZATION_VERSION,
    META_KEY_SCHEMA, META_KEY_STATE_VERSION, NORMALIZATION_VERSION_V2,
};
use crate::{text, u64_to_i64};

pub(super) fn sync_normalized_fleet_tables_with_corrupted(
    transaction: &Transaction<'_>,
    before: &FleetState,
    after: &FleetState,
    corrupted: Option<&CorruptedKeys>,
) -> Result<NormalizedSyncCounts, String> {
    let total_taints: usize = after.machine_taints.values().map(Vec::len).sum();
    let total_swarm_members: usize = after.swarms.runs.values().map(|r| r.members.len()).sum();
    let total_swarm_posts: usize = after
        .swarms
        .runs
        .values()
        .map(|r| r.board.posts.len())
        .sum();
    check_open_claim_bound(&after.claims.claims)?;
    check_normalized_bound("fleet_claim_waiters", after.claims.waiters.len())?;
    check_normalized_bound("fleet_resource_leases", after.claims.resource_leases.len())?;
    check_normalized_bound("fleet_sessions", after.sessions.sessions.len())?;
    check_normalized_bound("fleet_session_placing", after.sessions.placing.len())?;
    check_normalized_bound("fleet_decisions", after.decisions.decisions.len())?;
    check_normalized_bound("fleet_swarms", after.swarms.runs.len())?;
    check_normalized_bound("fleet_swarm_members", total_swarm_members)?;
    check_normalized_bound("fleet_swarm_posts", total_swarm_posts)?;
    check_normalized_bound("fleet_machine_specs", after.machine_specs.len())?;
    check_normalized_bound("fleet_machine_statuses", after.machine_statuses.len())?;
    check_normalized_bound("fleet_pauses", after.machine_pauses.len())?;
    check_normalized_bound("fleet_taints", total_taints)?;
    check_normalized_bound("fleet_disruption_budgets", after.disruption_budgets.len())?;
    check_normalized_bound("fleet_finalizers", after.finalizers.len())?;

    let mut any_changed = false;

    if diff_map_delta(
        &before.claims.claims,
        &after.claims.claims,
        corrupted.map(|c| &c.claims),
        |claim_id| delete_claim_row(transaction, claim_id),
        |claim_id, claim| upsert_claim_row(transaction, claim_id, claim),
    )? {
        any_changed = true;
    }

    if sync_claim_waiters_delta(
        transaction,
        &before.claims.waiters,
        &after.claims.waiters,
        corrupted.map(|c| &c.claim_waiters),
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.claims.resource_leases,
        &after.claims.resource_leases,
        corrupted.map(|c| &c.resource_leases),
        |lease_id| delete_resource_lease_row(transaction, lease_id),
        |lease_id, lease| upsert_resource_lease_row(transaction, lease_id, lease),
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.sessions.sessions,
        &after.sessions.sessions,
        corrupted.map(|c| &c.sessions),
        |session_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_sessions WHERE session_id = ?1",
                    rusqlite::params![session_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |session_id, session| {
            let payload_json = serde_json::to_string(session).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_sessions (
                        session_id, attempt_id, fence, work_id, machine, kind, state_tag, ended, observed_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                     ON CONFLICT(session_id) DO UPDATE SET
                        attempt_id = excluded.attempt_id,
                        fence = excluded.fence,
                        work_id = excluded.work_id,
                        machine = excluded.machine,
                        kind = excluded.kind,
                        state_tag = excluded.state_tag,
                        ended = excluded.ended,
                        observed_ms = excluded.observed_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        session_id.as_str(),
                        session.attempt.as_str(),
                        u64_to_i64(session.fence)?,
                        session.work.as_str(),
                        session.machine,
                        session.kind,
                        session_state_tag(&session.state),
                        i64::from(session.state.is_ended()),
                        u64_to_i64(session.observed_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.sessions.placing,
        &after.sessions.placing,
        None,
        |attempt_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_session_placing WHERE attempt_id = ?1",
                    rusqlite::params![attempt_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |attempt_id, fence| {
            transaction
                .execute(
                    "INSERT INTO fleet_session_placing (attempt_id, fence)
                     VALUES (?1, ?2)
                     ON CONFLICT(attempt_id) DO UPDATE SET fence = excluded.fence",
                    rusqlite::params![attempt_id.as_str(), u64_to_i64(*fence)?],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.decisions.decisions,
        &after.decisions.decisions,
        corrupted.map(|c| &c.decisions),
        |decision_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_decisions WHERE decision_id = ?1",
                    rusqlite::params![decision_id.as_str()],
                )
                .map_err(text)?;
            Ok(())
        },
        |decision_id, decision| {
            let payload_json = serde_json::to_string(decision).map_err(text)?;
            let closed_ms = decision.closed_ms.map(u64_to_i64).transpose()?;
            transaction
                .execute(
                    "INSERT INTO fleet_decisions (
                        decision_id, session_id, attempt_id, is_open, raised_ms, closed_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(decision_id) DO UPDATE SET
                        session_id = excluded.session_id,
                        attempt_id = excluded.attempt_id,
                        is_open = excluded.is_open,
                        raised_ms = excluded.raised_ms,
                        closed_ms = excluded.closed_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        decision_id.as_str(),
                        decision.session.as_str(),
                        decision.attempt.as_str(),
                        i64::from(decision.is_open()),
                        u64_to_i64(decision.raised_ms)?,
                        closed_ms,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if sync_swarms_delta(
        transaction,
        &before.swarms.runs,
        &after.swarms.runs,
        corrupted,
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_specs,
        &after.machine_specs,
        corrupted.map(|c| &c.machine_specs),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_machine_specs WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, spec| {
            let payload_json = serde_json::to_string(spec).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_machine_specs (
                        host, spec_generation, target_rev, payload_json
                     ) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host) DO UPDATE SET
                        spec_generation = excluded.spec_generation,
                        target_rev = excluded.target_rev,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        host,
                        u64_to_i64(spec.spec_generation)?,
                        spec.target_rev,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_statuses,
        &after.machine_statuses,
        corrupted.map(|c| &c.machine_statuses),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_machine_statuses WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, status| {
            let payload_json = serde_json::to_string(status).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_machine_statuses (
                        host, observed_generation, observed_rev, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(host) DO UPDATE SET
                        observed_generation = excluded.observed_generation,
                        observed_rev = excluded.observed_rev,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        host,
                        u64_to_i64(status.observed_generation)?,
                        status.observed_rev,
                        u64_to_i64(status.reported_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.machine_pauses,
        &after.machine_pauses,
        corrupted.map(|c| &c.machine_pauses),
        |host| {
            transaction
                .execute(
                    "DELETE FROM fleet_pauses WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            Ok(())
        },
        |host, pause| {
            let (paused, updated_ms) = match pause {
                PauseState::Active => (0_i64, 0_i64),
                PauseState::Paused { since_ms, .. } => (1_i64, u64_to_i64(*since_ms)?),
            };
            let payload_json = serde_json::to_string(pause).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_pauses (
                        host, paused, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host) DO UPDATE SET
                        paused = excluded.paused,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![host, paused, updated_ms, payload_json],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    if sync_taints_delta(
        transaction,
        &before.machine_taints,
        &after.machine_taints,
        corrupted.map(|c| &c.taint_hosts),
    )? {
        any_changed = true;
    }

    if sync_disruption_budgets_delta(
        transaction,
        &before.disruption_budgets,
        &after.disruption_budgets,
        corrupted.map(|c| &c.disruption_budgets),
    )? {
        any_changed = true;
    }

    if diff_map_delta(
        &before.finalizers,
        &after.finalizers,
        corrupted.map(|c| &c.finalizers),
        |attempt_id| {
            transaction
                .execute(
                    "DELETE FROM fleet_finalizers WHERE attempt_id = ?1",
                    rusqlite::params![attempt_id],
                )
                .map_err(text)?;
            Ok(())
        },
        |attempt_id, finalizer| {
            let (status, attempt_count, next_retry_ms) = finalizer_index_fields(finalizer);
            let payload_json = serde_json::to_string(finalizer).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_finalizers (
                        attempt_id, status, attempt_count, next_retry_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(attempt_id) DO UPDATE SET
                        status = excluded.status,
                        attempt_count = excluded.attempt_count,
                        next_retry_ms = excluded.next_retry_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        attempt_id,
                        status,
                        attempt_count,
                        next_retry_ms,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            Ok(())
        },
    )? {
        any_changed = true;
    }

    let _ = upsert_fleet_meta_if_changed(transaction, META_KEY_SCHEMA, &after.schema)?;
    if upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_HEAD_RV,
        &after.watch.head_rv().to_string(),
    )? {
        any_changed = true;
    }
    if upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_NEXT_FENCE,
        &after.claims.next_fence.to_string(),
    )? {
        any_changed = true;
    }
    let _ = upsert_fleet_meta_if_changed(
        transaction,
        META_KEY_NORMALIZATION_VERSION,
        NORMALIZATION_VERSION_V2,
    )?;

    let current_version = read_meta_u64(transaction, META_KEY_STATE_VERSION)?;
    if any_changed {
        let next_version = current_version
            .unwrap_or(0)
            .checked_add(1)
            .ok_or("fleet state version exhausted")?;
        upsert_fleet_meta(
            transaction,
            META_KEY_STATE_VERSION,
            &next_version.to_string(),
        )?;
    } else if current_version.is_none() {
        upsert_fleet_meta(transaction, META_KEY_STATE_VERSION, "0")?;
    }

    Ok(NormalizedSyncCounts {
        claims: after.claims.claims.len(),
        sessions: after.sessions.sessions.len(),
        decisions: after.decisions.decisions.len(),
        swarms: after.swarms.runs.len(),
        disruption_budgets: after.disruption_budgets.len(),
        machine_specs: after.machine_specs.len(),
        machine_statuses: after.machine_statuses.len(),
        pauses: after.machine_pauses.len(),
        taints: total_taints,
        finalizers: after.finalizers.len(),
    })
}

fn delete_row_by_id(
    transaction: &Transaction<'_>,
    sql: &str,
    id: &ContentId,
) -> Result<(), String> {
    transaction
        .execute(sql, rusqlite::params![id.as_str()])
        .map_err(text)?;
    Ok(())
}

pub(super) fn delete_claim_row(
    transaction: &Transaction<'_>,
    claim_id: &ContentId,
) -> Result<(), String> {
    delete_row_by_id(
        transaction,
        "DELETE FROM fleet_claims WHERE claim_id = ?1",
        claim_id,
    )
}

pub(super) fn upsert_claim_row(
    transaction: &Transaction<'_>,
    claim_id: &ContentId,
    claim: &FleetClaim,
) -> Result<(), String> {
    let payload_json = serde_json::to_string(claim).map_err(text)?;
    transaction
        .execute(
            "INSERT INTO fleet_claims (
                claim_id, target, scope_path, state, fence, expires_ms, holder_tool, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(claim_id) DO UPDATE SET
                target = excluded.target,
                scope_path = excluded.scope_path,
                state = excluded.state,
                fence = excluded.fence,
                expires_ms = excluded.expires_ms,
                holder_tool = excluded.holder_tool,
                payload_json = excluded.payload_json",
            rusqlite::params![
                claim_id.as_str(),
                claim.scope.target_text(),
                claim.scope.path_text(),
                claim_state_tag(&claim.state),
                u64_to_i64(claim.fence)?,
                u64_to_i64(claim.expires_ms)?,
                claim.holder.tool,
                payload_json,
            ],
        )
        .map_err(text)?;
    Ok(())
}

/// Rewrite one existing claim row, assigning only the columns that changed.
///
/// A touch changes only the payload, so none of the row's secondary indexes
/// (`state`/`expires_ms`, `target`/`scope_path`/`state`) is maintained; a
/// renewal maintains only the `expires_ms` index. Falls back to a full upsert
/// when the row is missing.
pub(super) fn update_claim_row(
    transaction: &Transaction<'_>,
    claim_id: &ContentId,
    before: &FleetClaim,
    after: &FleetClaim,
) -> Result<(), String> {
    use rusqlite::types::Value;

    let mut values = vec![
        Value::Text(claim_id.as_str().to_owned()),
        Value::Text(serde_json::to_string(after).map_err(text)?),
    ];
    let mut assignments = String::from("payload_json = ?2");
    let mut assign = |column: &str, value: Value| {
        values.push(value);
        assignments.push_str(", ");
        assignments.push_str(column);
        assignments.push_str(" = ?");
        assignments.push_str(&values.len().to_string());
    };
    if before.scope.target_text() != after.scope.target_text() {
        assign("target", Value::Text(after.scope.target_text().to_string()));
    }
    if before.scope.path_text() != after.scope.path_text() {
        assign(
            "scope_path",
            Value::Text(after.scope.path_text().to_string()),
        );
    }
    if claim_state_tag(&before.state) != claim_state_tag(&after.state) {
        assign(
            "state",
            Value::Text(claim_state_tag(&after.state).to_owned()),
        );
    }
    if before.fence != after.fence {
        assign("fence", Value::Integer(u64_to_i64(after.fence)?));
    }
    if before.expires_ms != after.expires_ms {
        assign("expires_ms", Value::Integer(u64_to_i64(after.expires_ms)?));
    }
    if before.holder.tool != after.holder.tool {
        assign("holder_tool", Value::Text(after.holder.tool.clone()));
    }
    let updated = transaction
        .execute(
            &format!("UPDATE fleet_claims SET {assignments} WHERE claim_id = ?1"),
            rusqlite::params_from_iter(values.iter()),
        )
        .map_err(text)?;
    if updated == 0 {
        upsert_claim_row(transaction, claim_id, after)?;
    }
    Ok(())
}

pub(super) fn delete_resource_lease_row(
    transaction: &Transaction<'_>,
    lease_id: &ContentId,
) -> Result<(), String> {
    delete_row_by_id(
        transaction,
        "DELETE FROM fleet_resource_leases WHERE lease_id = ?1",
        lease_id,
    )
}

pub(super) fn upsert_resource_lease_row(
    transaction: &Transaction<'_>,
    lease_id: &ContentId,
    lease: &ResourceLease,
) -> Result<(), String> {
    let payload_json = serde_json::to_string(lease).map_err(text)?;
    transaction
        .execute(
            "INSERT INTO fleet_resource_leases (
                lease_id, state, fence, expires_ms, holder_tool, payload_json
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(lease_id) DO UPDATE SET
                state = excluded.state,
                fence = excluded.fence,
                expires_ms = excluded.expires_ms,
                holder_tool = excluded.holder_tool,
                payload_json = excluded.payload_json",
            rusqlite::params![
                lease_id.as_str(),
                resource_lease_state_tag(&lease.state),
                u64_to_i64(lease.fence)?,
                u64_to_i64(lease.expires_ms)?,
                lease.holder.tool,
                payload_json,
            ],
        )
        .map_err(text)?;
    Ok(())
}
