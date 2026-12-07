//! Row-level delta sync of normalized fleet tables.

use std::collections::{BTreeMap, BTreeSet};

use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint};
use kiln_fleet_core::{BoardPost, ClaimWaiter, SwarmRun};
use kiln_types::ContentId;
use rusqlite::Transaction;

use super::FleetState;
use super::normalized_load::{apply_normalized_domain_rows, load_normalized_domain_rows};
use super::normalized_meta::{
    CorruptedKeys, NormalizedSyncCounts, SwarmRunHeader, diff_map_delta, swarm_phase_tag,
    taint_effect_tag,
};
use super::normalized_sync::sync_normalized_fleet_tables_with_corrupted;
use crate::{text, u64_to_i64};

// r[impl kiln.storage.normalized_tables] r[impl kiln.storage.fleet_full_normalization]
// r[impl kiln.storage.fleet_row_delta]
pub(super) fn sync_normalized_fleet_tables_delta(
    transaction: &Transaction<'_>,
    before: &FleetState,
    after: &FleetState,
) -> Result<NormalizedSyncCounts, String> {
    sync_normalized_fleet_tables_with_corrupted(transaction, before, after, None)
}

pub(super) fn reconcile_normalized_fleet_tables(
    transaction: &Transaction<'_>,
    target: &FleetState,
) -> Result<NormalizedSyncCounts, String> {
    let mut normalized = load_normalized_domain_rows(transaction)?;
    let corrupted = std::mem::take(&mut normalized.corrupted);
    let mut current = FleetState::default();
    apply_normalized_domain_rows(&mut current, normalized);
    sync_normalized_fleet_tables_with_corrupted(transaction, &current, target, Some(&corrupted))
}

#[derive(Clone, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct TaintRowKey {
    pub(super) key: String,
    pub(super) effect: &'static str,
    pub(super) value: String,
    pub(super) ordinal: i64,
}

pub(super) fn taint_row_key(ordinal: usize, taint: &MachineTaint) -> Result<TaintRowKey, String> {
    Ok(TaintRowKey {
        key: taint.key.clone(),
        effect: taint_effect_tag(taint.effect),
        value: taint.value.clone(),
        ordinal: i64::try_from(ordinal).map_err(text)?,
    })
}

pub(super) fn sync_taints_delta(
    transaction: &Transaction<'_>,
    before: &BTreeMap<String, Vec<MachineTaint>>,
    after: &BTreeMap<String, Vec<MachineTaint>>,
    forced_hosts: Option<&BTreeSet<String>>,
) -> Result<bool, String> {
    let mut hosts: BTreeSet<&String> = before.keys().collect();
    hosts.extend(after.keys());
    let mut changed = false;

    for host in hosts {
        let prev = before.get(host).map(Vec::as_slice).unwrap_or(&[]);
        let next = after.get(host).map(Vec::as_slice).unwrap_or(&[]);
        let forced = forced_hosts.is_some_and(|set| set.contains(host));
        if !forced && prev == next {
            continue;
        }
        changed = true;

        if forced {
            transaction
                .execute(
                    "DELETE FROM fleet_taints WHERE host = ?1",
                    rusqlite::params![host],
                )
                .map_err(text)?;
            if !next.is_empty() {
                let mut stmt = transaction
                    .prepare(
                        "INSERT INTO fleet_taints (
                            host, taint_key, taint_effect, taint_value, ordinal, payload_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )
                    .map_err(text)?;
                for (ordinal, taint) in next.iter().enumerate() {
                    let row_key = taint_row_key(ordinal, taint)?;
                    let payload_json = serde_json::to_string(taint).map_err(text)?;
                    stmt.execute(rusqlite::params![
                        host,
                        row_key.key,
                        row_key.effect,
                        row_key.value,
                        row_key.ordinal,
                        payload_json,
                    ])
                    .map_err(text)?;
                }
            }
            continue;
        }

        let mut prev_keys = BTreeSet::new();
        for (ordinal, taint) in prev.iter().enumerate() {
            prev_keys.insert(taint_row_key(ordinal, taint)?);
        }
        let mut next_entries = Vec::with_capacity(next.len());
        let mut next_keys = BTreeSet::new();
        for (ordinal, taint) in next.iter().enumerate() {
            let row_key = taint_row_key(ordinal, taint)?;
            next_keys.insert(row_key.clone());
            next_entries.push((row_key, taint));
        }

        for old_key in prev_keys.difference(&next_keys) {
            transaction
                .execute(
                    "DELETE FROM fleet_taints
                     WHERE host = ?1 AND taint_key = ?2 AND taint_effect = ?3
                       AND taint_value = ?4 AND ordinal = ?5",
                    rusqlite::params![
                        host,
                        old_key.key,
                        old_key.effect,
                        old_key.value,
                        old_key.ordinal,
                    ],
                )
                .map_err(text)?;
        }

        let mut insert_stmt: Option<rusqlite::Statement<'_>> = None;
        for (row_key, taint) in next_entries {
            if prev_keys.contains(&row_key) {
                continue;
            }
            if insert_stmt.is_none() {
                insert_stmt = Some(
                    transaction
                        .prepare(
                            "INSERT INTO fleet_taints (
                                host, taint_key, taint_effect, taint_value, ordinal, payload_json
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                             ON CONFLICT(host, taint_key, taint_effect, taint_value, ordinal)
                             DO UPDATE SET payload_json = excluded.payload_json",
                        )
                        .map_err(text)?,
                );
            }
            if let Some(stmt) = insert_stmt.as_mut() {
                let payload_json = serde_json::to_string(taint).map_err(text)?;
                stmt.execute(rusqlite::params![
                    host,
                    row_key.key,
                    row_key.effect,
                    row_key.value,
                    row_key.ordinal,
                    payload_json,
                ])
                .map_err(text)?;
            }
        }
    }
    Ok(changed)
}

pub(super) fn sync_swarms_delta(
    transaction: &Transaction<'_>,
    before: &BTreeMap<ContentId, SwarmRun>,
    after: &BTreeMap<ContentId, SwarmRun>,
    corrupted: Option<&CorruptedKeys>,
) -> Result<bool, String> {
    let mut changed = false;

    for swarm_id in before.keys() {
        if !after.contains_key(swarm_id) {
            let id_str = swarm_id.as_str();
            transaction
                .execute(
                    "DELETE FROM fleet_swarm_posts WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            transaction
                .execute(
                    "DELETE FROM fleet_swarm_members WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            transaction
                .execute(
                    "DELETE FROM fleet_swarms WHERE swarm_id = ?1",
                    rusqlite::params![id_str],
                )
                .map_err(text)?;
            changed = true;
        }
    }

    for (swarm_id, next_run) in after {
        let prev_opt = before.get(swarm_id);
        let forced_header = corrupted.is_some_and(|c| c.swarms.contains(swarm_id));
        let forced_members = corrupted
            .map(|c| {
                c.swarm_members
                    .iter()
                    .filter(|(id, _)| id == swarm_id)
                    .map(|(_, name)| name.clone())
                    .collect::<BTreeSet<String>>()
            })
            .filter(|set| !set.is_empty());
        let forced_posts = corrupted
            .map(|c| {
                c.swarm_posts
                    .iter()
                    .filter(|(id, _)| id == swarm_id)
                    .map(|(_, seq)| *seq)
                    .collect::<BTreeSet<u64>>()
            })
            .filter(|set| !set.is_empty());

        if !forced_header
            && forced_members.is_none()
            && forced_posts.is_none()
            && prev_opt == Some(next_run)
        {
            continue;
        }

        let next_header = SwarmRunHeader::from_run(next_run);
        let header_changed = forced_header
            || prev_opt.is_none_or(|prev| SwarmRunHeader::from_run(prev) != next_header);
        if header_changed {
            let payload_json = serde_json::to_string(&next_header).map_err(text)?;
            transaction
                .execute(
                    "INSERT INTO fleet_swarms (
                        swarm_id, phase, repair_round, board_next_seq, created_ms, updated_ms, payload_json
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(swarm_id) DO UPDATE SET
                        phase = excluded.phase,
                        repair_round = excluded.repair_round,
                        board_next_seq = excluded.board_next_seq,
                        created_ms = excluded.created_ms,
                        updated_ms = excluded.updated_ms,
                        payload_json = excluded.payload_json",
                    rusqlite::params![
                        swarm_id.as_str(),
                        swarm_phase_tag(next_run.phase),
                        i64::from(next_run.repair_round),
                        u64_to_i64(next_run.board.next_seq)?,
                        u64_to_i64(next_run.created_ms)?,
                        u64_to_i64(next_run.updated_ms)?,
                        payload_json,
                    ],
                )
                .map_err(text)?;
            changed = true;
        }

        let empty_members = BTreeMap::new();
        let prev_members = prev_opt.map_or(&empty_members, |prev| &prev.members);
        if diff_map_delta(
            prev_members,
            &next_run.members,
            forced_members.as_ref(),
            |member_name| {
                transaction
                    .execute(
                        "DELETE FROM fleet_swarm_members WHERE swarm_id = ?1 AND member_name = ?2",
                        rusqlite::params![swarm_id.as_str(), member_name],
                    )
                    .map_err(text)?;
                Ok(())
            },
            |member_name, member| {
                let payload_json = serde_json::to_string(member).map_err(text)?;
                transaction
                    .execute(
                        "INSERT INTO fleet_swarm_members (
                            swarm_id, member_name, role, state_label, last_read_seq, observed_ms, payload_json
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                         ON CONFLICT(swarm_id, member_name) DO UPDATE SET
                            role = excluded.role,
                            state_label = excluded.state_label,
                            last_read_seq = excluded.last_read_seq,
                            observed_ms = excluded.observed_ms,
                            payload_json = excluded.payload_json",
                        rusqlite::params![
                            swarm_id.as_str(),
                            member_name,
                            member.role.as_str(),
                            member.state.label(),
                            u64_to_i64(member.last_read_seq)?,
                            u64_to_i64(member.observed_ms)?,
                            payload_json,
                        ],
                    )
                    .map_err(text)?;
                Ok(())
            },
        )? {
            changed = true;
        }

        let prev_posts_slice = prev_opt.map_or(&[][..], |prev| prev.board.posts.as_slice());
        let next_posts_slice = next_run.board.posts.as_slice();
        if forced_posts.is_some() || prev_posts_slice != next_posts_slice {
            let prev_posts_map: BTreeMap<u64, &BoardPost> =
                prev_posts_slice.iter().map(|p| (p.seq, p)).collect();
            let next_posts_map: BTreeMap<u64, &BoardPost> =
                next_posts_slice.iter().map(|p| (p.seq, p)).collect();
            if diff_map_delta(
                &prev_posts_map,
                &next_posts_map,
                forced_posts.as_ref(),
                |seq| {
                    transaction
                        .execute(
                            "DELETE FROM fleet_swarm_posts WHERE swarm_id = ?1 AND seq = ?2",
                            rusqlite::params![swarm_id.as_str(), u64_to_i64(*seq)?],
                        )
                        .map_err(text)?;
                    Ok(())
                },
                |seq, post| {
                    let payload_json = serde_json::to_string(post).map_err(text)?;
                    transaction
                        .execute(
                            "INSERT INTO fleet_swarm_posts (
                                swarm_id, seq, sender, kind, posted_ms, payload_json
                             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                             ON CONFLICT(swarm_id, seq) DO UPDATE SET
                                sender = excluded.sender,
                                kind = excluded.kind,
                                posted_ms = excluded.posted_ms,
                                payload_json = excluded.payload_json",
                            rusqlite::params![
                                swarm_id.as_str(),
                                u64_to_i64(*seq)?,
                                post.sender,
                                post.kind.as_str(),
                                u64_to_i64(post.posted_ms)?,
                                payload_json,
                            ],
                        )
                        .map_err(text)?;
                    Ok(())
                },
            )? {
                changed = true;
            }
        }
    }

    Ok(changed)
}

pub(super) fn sync_disruption_budgets_delta(
    transaction: &Transaction<'_>,
    before: &[FleetDisruptionBudget],
    after: &[FleetDisruptionBudget],
    forced_ordinals: Option<&BTreeSet<usize>>,
) -> Result<bool, String> {
    let mut changed = false;
    if after.len() < before.len() {
        let cutoff = i64::try_from(after.len()).map_err(text)?;
        let deleted = transaction
            .execute(
                "DELETE FROM fleet_disruption_budgets WHERE ordinal >= ?1",
                rusqlite::params![cutoff],
            )
            .map_err(text)?;
        if deleted > 0 {
            changed = true;
        }
    }
    for (ordinal, budget) in after.iter().enumerate() {
        let forced = forced_ordinals.is_some_and(|set| set.contains(&ordinal));
        if !forced && before.get(ordinal) == Some(budget) {
            continue;
        }
        let payload_json = serde_json::to_string(budget).map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_disruption_budgets (
                    ordinal, budget_name, max_unavailable, payload_json
                 ) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(ordinal) DO UPDATE SET
                    budget_name = excluded.budget_name,
                    max_unavailable = excluded.max_unavailable,
                    payload_json = excluded.payload_json",
                rusqlite::params![
                    i64::try_from(ordinal).map_err(text)?,
                    budget.name,
                    i64::try_from(budget.max_unavailable).map_err(text)?,
                    payload_json,
                ],
            )
            .map_err(text)?;
        changed = true;
    }
    Ok(changed)
}

pub(super) fn sync_claim_waiters_delta(
    transaction: &Transaction<'_>,
    before: &[ClaimWaiter],
    after: &[ClaimWaiter],
    forced_ordinals: Option<&BTreeSet<usize>>,
) -> Result<bool, String> {
    let mut changed = false;
    if after.len() < before.len() {
        let cutoff = i64::try_from(after.len()).map_err(text)?;
        let deleted = transaction
            .execute(
                "DELETE FROM fleet_claim_waiters WHERE ordinal >= ?1",
                rusqlite::params![cutoff],
            )
            .map_err(text)?;
        if deleted > 0 {
            changed = true;
        }
    }
    for (ordinal, waiter) in after.iter().enumerate() {
        let forced = forced_ordinals.is_some_and(|set| set.contains(&ordinal));
        if !forced && before.get(ordinal) == Some(waiter) {
            continue;
        }
        let payload_json = serde_json::to_string(waiter).map_err(text)?;
        transaction
            .execute(
                "INSERT INTO fleet_claim_waiters (
                    ordinal, waiter_id, claim_id, requested_at_ms, auto_carve_at_ms, payload_json
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(ordinal) DO UPDATE SET
                    waiter_id = excluded.waiter_id,
                    claim_id = excluded.claim_id,
                    requested_at_ms = excluded.requested_at_ms,
                    auto_carve_at_ms = excluded.auto_carve_at_ms,
                    payload_json = excluded.payload_json",
                rusqlite::params![
                    i64::try_from(ordinal).map_err(text)?,
                    waiter.id.as_str(),
                    waiter.claim_identity.as_str(),
                    u64_to_i64(waiter.requested_at_ms)?,
                    u64_to_i64(waiter.auto_carve_at_ms)?,
                    payload_json,
                ],
            )
            .map_err(text)?;
        changed = true;
    }
    Ok(changed)
}
