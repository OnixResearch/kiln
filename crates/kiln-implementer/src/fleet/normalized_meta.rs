//! Normalized fleet table metadata, state tags and delta helpers.

use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet_core::finalizers::{AttemptLifecyclePhase, FinalizerState, retry_delay_ms};
use kiln_fleet_core::scheduling::TaintEffect;
use kiln_fleet_core::{
    ClaimState, FleetClaim, ResourceLeaseState, SessionState, SwarmBudget, SwarmRun,
    SwarmRunConfig, SwarmRunPhase, VerifierVerdict,
};
use kiln_types::ContentId;
use rusqlite::Transaction;
use serde::{Deserialize, Serialize};

use super::{MAX_NORMALIZED_TABLE_ROWS, NORMALIZED_FLEET_TABLES};
use crate::text;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct NormalizedSyncCounts {
    pub(super) claims: usize,
    pub(super) sessions: usize,
    pub(super) decisions: usize,
    pub(super) swarms: usize,
    pub(super) disruption_budgets: usize,
    pub(super) machine_specs: usize,
    pub(super) machine_statuses: usize,
    pub(super) pauses: usize,
    pub(super) taints: usize,
    pub(super) finalizers: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(super) struct SwarmRunHeader {
    pub(super) identity: ContentId,
    pub(super) config: SwarmRunConfig,
    pub(super) budget: SwarmBudget,
    pub(super) phase: SwarmRunPhase,
    pub(super) board_next_seq: u64,
    pub(super) verdicts: Vec<VerifierVerdict>,
    pub(super) repair_round: u32,
    pub(super) approved_commit: Option<String>,
    pub(super) escalation_reason: Option<String>,
    pub(super) created_ms: u64,
    pub(super) updated_ms: u64,
}

impl SwarmRunHeader {
    pub(super) fn from_run(run: &SwarmRun) -> Self {
        Self {
            identity: run.identity.clone(),
            config: run.config.clone(),
            budget: run.budget,
            phase: run.phase,
            board_next_seq: run.board.next_seq,
            verdicts: run.verdicts.clone(),
            repair_round: run.repair_round,
            approved_commit: run.approved_commit.clone(),
            escalation_reason: run.escalation_reason.clone(),
            created_ms: run.created_ms,
            updated_ms: run.updated_ms,
        }
    }
}

pub(super) fn table_exists(transaction: &Transaction<'_>, name: &str) -> Result<bool, String> {
    match transaction.query_row(
        "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
        rusqlite::params![name],
        |row| row.get::<_, i64>(0),
    ) {
        Ok(_) => Ok(true),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
        Err(error) => Err(text(error)),
    }
}

pub(super) fn all_normalized_tables_exist(transaction: &Transaction<'_>) -> Result<bool, String> {
    for table in NORMALIZED_FLEET_TABLES {
        if !table_exists(transaction, table)? {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) fn ensure_normalized_tables_exist(transaction: &Transaction<'_>) -> Result<(), String> {
    for table in NORMALIZED_FLEET_TABLES {
        if !table_exists(transaction, table)? {
            return Err(format!(
                "fleet_normalized_schema: normalized table `{table}` does not exist"
            ));
        }
    }
    Ok(())
}

pub(super) fn upsert_fleet_meta(
    transaction: &Transaction<'_>,
    key: &str,
    value: &str,
) -> Result<(), String> {
    transaction
        .execute(
            "INSERT INTO fleet_meta (meta_key, meta_value) VALUES (?1, ?2)
             ON CONFLICT(meta_key) DO UPDATE SET meta_value = excluded.meta_value",
            rusqlite::params![key, value],
        )
        .map_err(text)?;
    Ok(())
}

pub(super) fn upsert_fleet_meta_if_changed(
    transaction: &Transaction<'_>,
    key: &str,
    value: &str,
) -> Result<bool, String> {
    if read_fleet_meta(transaction, key)?.as_deref() == Some(value) {
        return Ok(false);
    }
    upsert_fleet_meta(transaction, key, value)?;
    Ok(true)
}

pub(super) fn read_fleet_meta(
    transaction: &Transaction<'_>,
    key: &str,
) -> Result<Option<String>, String> {
    if !table_exists(transaction, "fleet_meta")? {
        return Ok(None);
    }
    match transaction.query_row(
        "SELECT meta_value FROM fleet_meta WHERE meta_key = ?1",
        rusqlite::params![key],
        |row| row.get::<_, String>(0),
    ) {
        Ok(value) => Ok(Some(value)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(error) => Err(text(error)),
    }
}

pub(super) fn read_meta_u64(
    transaction: &Transaction<'_>,
    key: &str,
) -> Result<Option<u64>, String> {
    let Some(raw) = read_fleet_meta(transaction, key)? else {
        return Ok(None);
    };
    let parsed = raw
        .parse::<u64>()
        .map_err(|error| format!("fleet_meta.{key}: invalid integer `{raw}`: {error}"))?;
    Ok(Some(parsed))
}

pub(super) const fn claim_state_tag(state: &ClaimState) -> &'static str {
    match state {
        ClaimState::Open => "open",
        ClaimState::Released { .. } => "released",
        ClaimState::Expired { .. } => "expired",
    }
}

pub(super) const fn resource_lease_state_tag(state: &ResourceLeaseState) -> &'static str {
    match state {
        ResourceLeaseState::Open => "open",
        ResourceLeaseState::Released { .. } => "released",
        ResourceLeaseState::Expired { .. } => "expired",
    }
}

pub(super) const fn session_state_tag(state: &SessionState) -> &'static str {
    match state {
        SessionState::Placing => "placing",
        SessionState::Starting => "starting",
        SessionState::Prompted => "prompted",
        SessionState::Working => "working",
        SessionState::Blocked { .. } => "blocked",
        SessionState::Ready { .. } => "ready",
        SessionState::HandoffReceived { .. } => "handoff_received",
        SessionState::Captured => "captured",
        SessionState::Failed { .. } => "failed",
        SessionState::Cancelled { .. } => "cancelled",
    }
}

pub(super) const fn swarm_phase_tag(phase: SwarmRunPhase) -> &'static str {
    match phase {
        SwarmRunPhase::Active => "active",
        SwarmRunPhase::ReadyForPublication => "ready_for_publication",
        SwarmRunPhase::Escalated => "escalated",
        SwarmRunPhase::Completed => "completed",
        SwarmRunPhase::Cancelled => "cancelled",
    }
}

pub(super) const fn taint_effect_tag(effect: TaintEffect) -> &'static str {
    match effect {
        TaintEffect::NoSchedule => "NoSchedule",
        TaintEffect::PreferNoSchedule => "PreferNoSchedule",
        TaintEffect::NoExecute => "NoExecute",
    }
}

pub(super) const fn finalizer_phase_tag(phase: &AttemptLifecyclePhase) -> &'static str {
    match phase {
        AttemptLifecyclePhase::Running => "running",
        AttemptLifecyclePhase::Terminating { .. } => "terminating",
        AttemptLifecyclePhase::FinalizerStuck { .. } => "finalizer_stuck",
        AttemptLifecyclePhase::Terminal { .. } => "terminal",
    }
}

pub(super) fn finalizer_index_fields(state: &FinalizerState) -> (String, i64, i64) {
    let status = finalizer_phase_tag(&state.phase).to_owned();
    let total_attempts: u32 = state
        .attempts
        .values()
        .copied()
        .fold(0_u32, u32::saturating_add);
    let max_attempts = state.attempts.values().copied().max().unwrap_or(0);
    let next_retry_u64 = match state.phase {
        AttemptLifecyclePhase::Terminating { started_ms, .. } if !state.pending.is_empty() => {
            if max_attempts == 0 {
                started_ms
            } else {
                started_ms.saturating_add(retry_delay_ms(max_attempts))
            }
        }
        _ => 0,
    };
    let attempt_count = i64::from(total_attempts);
    let next_retry_ms = i64::try_from(next_retry_u64).unwrap_or(i64::MAX);
    (status, attempt_count, next_retry_ms)
}

pub(super) fn check_normalized_bound(table: &str, count: usize) -> Result<(), String> {
    if count > MAX_NORMALIZED_TABLE_ROWS {
        return Err(format!(
            "fleet_normalized_bound: {table} row count {count} exceeds limit {MAX_NORMALIZED_TABLE_ROWS}"
        ));
    }
    Ok(())
}

/// The `fleet_claims` bound, shared by the full-state sync and the indexed
/// claim fastpath so both admit exactly the same states.
///
/// It ranges over open claims only: released and expired claims are history
/// that legitimately outgrows the table limit over a ledger's lifetime and
/// must never make later writes fail. Live claims are further capped far
/// below this by `MAX_OPEN_FLEET_CLAIMS`.
pub(super) fn check_open_claim_bound(
    claims: &BTreeMap<ContentId, FleetClaim>,
) -> Result<(), String> {
    let open = claims
        .values()
        .filter(|claim| claim.state == ClaimState::Open)
        .count();
    check_normalized_bound("fleet_claims (open)", open)
}

pub(super) fn diff_map_delta<K: Ord, V: PartialEq>(
    before: &BTreeMap<K, V>,
    after: &BTreeMap<K, V>,
    force_keys: Option<&BTreeSet<K>>,
    mut delete_one: impl FnMut(&K) -> Result<(), String>,
    mut upsert_one: impl FnMut(&K, &V) -> Result<(), String>,
) -> Result<bool, String> {
    let mut changed = false;
    for key in before.keys() {
        if !after.contains_key(key) {
            delete_one(key)?;
            changed = true;
        }
    }
    for (key, value) in after {
        let forced = force_keys.is_some_and(|keys| keys.contains(key));
        if forced || before.get(key) != Some(value) {
            upsert_one(key, value)?;
            changed = true;
        }
    }
    Ok(changed)
}

#[derive(Default)]
pub(super) struct CorruptedKeys {
    pub(super) claims: BTreeSet<ContentId>,
    pub(super) claim_waiters: BTreeSet<usize>,
    pub(super) resource_leases: BTreeSet<ContentId>,
    pub(super) sessions: BTreeSet<ContentId>,
    pub(super) decisions: BTreeSet<ContentId>,
    pub(super) swarms: BTreeSet<ContentId>,
    pub(super) swarm_members: BTreeSet<(ContentId, String)>,
    pub(super) swarm_posts: BTreeSet<(ContentId, u64)>,
    pub(super) machine_specs: BTreeSet<String>,
    pub(super) machine_statuses: BTreeSet<String>,
    pub(super) machine_pauses: BTreeSet<String>,
    pub(super) taint_hosts: BTreeSet<String>,
    pub(super) disruption_budgets: BTreeSet<usize>,
    pub(super) finalizers: BTreeSet<String>,
}
