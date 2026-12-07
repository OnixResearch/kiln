//! Loading normalized fleet table rows back into domain state.

use std::collections::BTreeMap;

use kiln_fleet_core::drift::{MachineObservedStatus, MachineSpec};
use kiln_fleet_core::finalizers::FinalizerState;
use kiln_fleet_core::scheduling::{FleetDisruptionBudget, MachineTaint, PauseState};
use kiln_fleet_core::{
    BoardPost, ClaimWaiter, Decision, FleetClaim, FleetSession, ResourceLease, SwarmBoard,
    SwarmMember, SwarmRun,
};
use kiln_types::ContentId;
use rusqlite::Transaction;

use super::normalized_meta::{
    CorruptedKeys, SwarmRunHeader, claim_state_tag, finalizer_phase_tag, read_meta_u64,
    resource_lease_state_tag, session_state_tag, swarm_phase_tag, taint_effect_tag,
};
use super::{FleetState, META_KEY_HEAD_RV, META_KEY_NEXT_FENCE, NormalizedParityMismatch};
use crate::{diagnostic, i64_to_u64, text};

pub(super) struct NormalizedDomainRows {
    pub(super) claims: BTreeMap<ContentId, FleetClaim>,
    pub(super) claim_waiters: Vec<ClaimWaiter>,
    pub(super) resource_leases: BTreeMap<ContentId, ResourceLease>,
    pub(super) sessions: BTreeMap<ContentId, FleetSession>,
    pub(super) session_placing: BTreeMap<ContentId, u64>,
    pub(super) decisions: BTreeMap<ContentId, Decision>,
    pub(super) swarms: BTreeMap<ContentId, SwarmRun>,
    pub(super) machine_specs: BTreeMap<String, MachineSpec>,
    pub(super) machine_statuses: BTreeMap<String, MachineObservedStatus>,
    pub(super) machine_pauses: BTreeMap<String, PauseState>,
    pub(super) machine_taints: BTreeMap<String, Vec<MachineTaint>>,
    pub(super) disruption_budgets: Vec<FleetDisruptionBudget>,
    pub(super) finalizers: BTreeMap<String, FinalizerState>,
    pub(super) head_rv: Option<u64>,
    pub(super) next_fence: Option<u64>,
    pub(super) index_mismatches: Vec<NormalizedParityMismatch>,
    pub(super) corrupted: CorruptedKeys,
}

pub(super) fn load_normalized_domain_rows(
    transaction: &Transaction<'_>,
) -> Result<NormalizedDomainRows, String> {
    let mut index_mismatches = Vec::new();
    let mut corrupted = CorruptedKeys::default();

    let mut claims = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT claim_id, target, scope_path, state, fence, expires_ms, holder_tool, payload_json
                 FROM fleet_claims
                 ORDER BY claim_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let claim_id_raw: String = row.get(0).map_err(text)?;
            let target: String = row.get(1).map_err(text)?;
            let scope_path: String = row.get(2).map_err(text)?;
            let state_tag: String = row.get(3).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let expires_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let holder_tool: String = row.get(6).map_err(text)?;
            let payload_json: String = row.get(7).map_err(text)?;
            let claim: FleetClaim = serde_json::from_str(&payload_json).map_err(text)?;
            if claim_id_raw != claim.identity.as_str()
                || target != claim.scope.target_text()
                || scope_path != claim.scope.path_text()
                || state_tag != claim_state_tag(&claim.state)
                || fence != claim.fence
                || expires_ms != claim.expires_ms
                || holder_tool != claim.holder.tool
            {
                corrupted.claims.insert(claim.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_claims".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for claim `{claim_id_raw}`"
                    ),
                });
            }
            claims.insert(claim.identity.clone(), claim);
        }
    }

    let mut claim_waiters = Vec::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT ordinal, waiter_id, claim_id, requested_at_ms, auto_carve_at_ms, payload_json
                 FROM fleet_claim_waiters
                 ORDER BY ordinal ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let ordinal = usize::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
            let waiter_id_raw: String = row.get(1).map_err(text)?;
            let claim_id_raw: String = row.get(2).map_err(text)?;
            let requested_at_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let auto_carve_at_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let waiter: ClaimWaiter = serde_json::from_str(&payload_json).map_err(text)?;
            if ordinal != claim_waiters.len()
                || waiter_id_raw != waiter.id.as_str()
                || claim_id_raw != waiter.claim_identity.as_str()
                || requested_at_ms != waiter.requested_at_ms
                || auto_carve_at_ms != waiter.auto_carve_at_ms
            {
                corrupted.claim_waiters.insert(ordinal);
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_claim_waiters".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for waiter `{waiter_id_raw}`"
                    ),
                });
            }
            claim_waiters.push(waiter);
        }
    }

    let mut resource_leases = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT lease_id, state, fence, expires_ms, holder_tool, payload_json
                 FROM fleet_resource_leases
                 ORDER BY lease_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let lease_id_raw: String = row.get(0).map_err(text)?;
            let state_tag: String = row.get(1).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let expires_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let holder_tool: String = row.get(4).map_err(text)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let lease: ResourceLease = serde_json::from_str(&payload_json).map_err(text)?;
            if lease_id_raw != lease.identity.as_str()
                || state_tag != resource_lease_state_tag(&lease.state)
                || fence != lease.fence
                || expires_ms != lease.expires_ms
                || holder_tool != lease.holder.tool
            {
                corrupted.resource_leases.insert(lease.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_resource_leases".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for resource lease `{lease_id_raw}`"
                    ),
                });
            }
            resource_leases.insert(lease.identity.clone(), lease);
        }
    }

    let mut sessions = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT session_id, attempt_id, fence, work_id, machine, kind, state_tag, ended, observed_ms, payload_json
                 FROM fleet_sessions
                 ORDER BY session_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let session_id_raw: String = row.get(0).map_err(text)?;
            let attempt_id_raw: String = row.get(1).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let work_id_raw: String = row.get(3).map_err(text)?;
            let machine: String = row.get(4).map_err(text)?;
            let kind: String = row.get(5).map_err(text)?;
            let state_tag: String = row.get(6).map_err(text)?;
            let ended: i64 = row.get(7).map_err(text)?;
            let observed_ms = i64_to_u64(row.get::<_, i64>(8).map_err(text)?)?;
            let payload_json: String = row.get(9).map_err(text)?;
            let session: FleetSession = serde_json::from_str(&payload_json).map_err(text)?;
            if session_id_raw != session.identity.as_str()
                || attempt_id_raw != session.attempt.as_str()
                || fence != session.fence
                || work_id_raw != session.work.as_str()
                || machine != session.machine
                || kind != session.kind
                || state_tag != session_state_tag(&session.state)
                || ended != i64::from(session.state.is_ended())
                || observed_ms != session.observed_ms
            {
                corrupted.sessions.insert(session.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_sessions".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for session `{session_id_raw}`"
                    ),
                });
            }
            sessions.insert(session.identity.clone(), session);
        }
    }

    let mut session_placing = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT attempt_id, fence
                 FROM fleet_session_placing
                 ORDER BY attempt_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let attempt_id_raw: String = row.get(0).map_err(text)?;
            let fence = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let attempt_id = ContentId::from_blake3_hex(attempt_id_raw).map_err(diagnostic)?;
            session_placing.insert(attempt_id, fence);
        }
    }

    let mut decisions = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT decision_id, session_id, attempt_id, is_open, raised_ms, closed_ms, payload_json
                 FROM fleet_decisions
                 ORDER BY decision_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let decision_id_raw: String = row.get(0).map_err(text)?;
            let session_id_raw: String = row.get(1).map_err(text)?;
            let attempt_id_raw: String = row.get(2).map_err(text)?;
            let is_open: i64 = row.get(3).map_err(text)?;
            let raised_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let closed_ms = row
                .get::<_, Option<i64>>(5)
                .map_err(text)?
                .map(i64_to_u64)
                .transpose()?;
            let payload_json: String = row.get(6).map_err(text)?;
            let decision: Decision = serde_json::from_str(&payload_json).map_err(text)?;
            if decision_id_raw != decision.identity.as_str()
                || session_id_raw != decision.session.as_str()
                || attempt_id_raw != decision.attempt.as_str()
                || is_open != i64::from(decision.is_open())
                || raised_ms != decision.raised_ms
                || closed_ms != decision.closed_ms
            {
                corrupted.decisions.insert(decision.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_decisions".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for decision `{decision_id_raw}`"
                    ),
                });
            }
            decisions.insert(decision.identity.clone(), decision);
        }
    }

    let mut swarms = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, phase, repair_round, board_next_seq, created_ms, updated_ms, payload_json
                 FROM fleet_swarms
                 ORDER BY swarm_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let phase: String = row.get(1).map_err(text)?;
            let repair_round = u32::try_from(row.get::<_, i64>(2).map_err(text)?).map_err(text)?;
            let board_next_seq = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let created_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let payload_json: String = row.get(6).map_err(text)?;
            let header: SwarmRunHeader = serde_json::from_str(&payload_json).map_err(text)?;
            if swarm_id_raw != header.identity.as_str()
                || phase != swarm_phase_tag(header.phase)
                || repair_round != header.repair_round
                || board_next_seq != header.board_next_seq
                || created_ms != header.created_ms
                || updated_ms != header.updated_ms
            {
                corrupted.swarms.insert(header.identity.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarms".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}`"
                    ),
                });
            }
            let run = SwarmRun {
                identity: header.identity.clone(),
                config: header.config,
                budget: header.budget,
                phase: header.phase,
                members: BTreeMap::new(),
                board: SwarmBoard {
                    next_seq: header.board_next_seq,
                    posts: Vec::new(),
                },
                verdicts: header.verdicts,
                repair_round: header.repair_round,
                approved_commit: header.approved_commit,
                escalation_reason: header.escalation_reason,
                created_ms: header.created_ms,
                updated_ms: header.updated_ms,
            };
            swarms.insert(header.identity, run);
        }
    }
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, member_name, role, state_label, last_read_seq, observed_ms, payload_json
                 FROM fleet_swarm_members
                 ORDER BY swarm_id ASC, member_name ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let member_name: String = row.get(1).map_err(text)?;
            let role: String = row.get(2).map_err(text)?;
            let state_label: String = row.get(3).map_err(text)?;
            let last_read_seq = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let observed_ms = i64_to_u64(row.get::<_, i64>(5).map_err(text)?)?;
            let payload_json: String = row.get(6).map_err(text)?;
            let member: SwarmMember = serde_json::from_str(&payload_json).map_err(text)?;
            let swarm_id = ContentId::from_blake3_hex(swarm_id_raw.clone()).map_err(diagnostic)?;
            if member_name != member.name
                || role != member.role.as_str()
                || state_label != member.state.label()
                || last_read_seq != member.last_read_seq
                || observed_ms != member.observed_ms
            {
                corrupted
                    .swarm_members
                    .insert((swarm_id.clone(), member.name.clone()));
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_members".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}` member `{member_name}`"
                    ),
                });
            }
            if let Some(run) = swarms.get_mut(&swarm_id) {
                run.members.insert(member.name.clone(), member);
            } else {
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_members".to_owned(),
                    detail: format!(
                        "orphan member `{member_name}` references missing swarm `{swarm_id_raw}`"
                    ),
                });
            }
        }
    }
    {
        let mut stmt = transaction
            .prepare(
                "SELECT swarm_id, seq, sender, kind, posted_ms, payload_json
                 FROM fleet_swarm_posts
                 ORDER BY swarm_id ASC, seq ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let swarm_id_raw: String = row.get(0).map_err(text)?;
            let seq = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let sender: String = row.get(2).map_err(text)?;
            let kind: String = row.get(3).map_err(text)?;
            let posted_ms = i64_to_u64(row.get::<_, i64>(4).map_err(text)?)?;
            let payload_json: String = row.get(5).map_err(text)?;
            let post: BoardPost = serde_json::from_str(&payload_json).map_err(text)?;
            let swarm_id = ContentId::from_blake3_hex(swarm_id_raw.clone()).map_err(diagnostic)?;
            if seq != post.seq
                || sender != post.sender
                || kind != post.kind.as_str()
                || posted_ms != post.posted_ms
            {
                corrupted.swarm_posts.insert((swarm_id.clone(), post.seq));
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_posts".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for swarm `{swarm_id_raw}` seq `{seq}`"
                    ),
                });
            }
            if let Some(run) = swarms.get_mut(&swarm_id) {
                run.board.posts.push(post);
            } else {
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_swarm_posts".to_owned(),
                    detail: format!(
                        "orphan post seq `{seq}` references missing swarm `{swarm_id_raw}`"
                    ),
                });
            }
        }
    }

    let mut machine_specs = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, spec_generation, target_rev, payload_json
                 FROM fleet_machine_specs
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let spec_generation = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let target_rev: String = row.get(2).map_err(text)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let spec: MachineSpec = serde_json::from_str(&payload_json).map_err(text)?;
            if host != spec.machine
                || spec_generation != spec.spec_generation
                || target_rev != spec.target_rev
            {
                corrupted.machine_specs.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_machine_specs".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_specs.insert(host, spec);
        }
    }

    let mut machine_statuses = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, observed_generation, observed_rev, updated_ms, payload_json
                 FROM fleet_machine_statuses
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let observed_generation = i64_to_u64(row.get::<_, i64>(1).map_err(text)?)?;
            let observed_rev: Option<String> = row.get(2).map_err(text)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(3).map_err(text)?)?;
            let payload_json: String = row.get(4).map_err(text)?;
            let status: MachineObservedStatus =
                serde_json::from_str(&payload_json).map_err(text)?;
            if host != status.machine
                || observed_generation != status.observed_generation
                || observed_rev != status.observed_rev
                || updated_ms != status.reported_ms
            {
                corrupted.machine_statuses.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_machine_statuses".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_statuses.insert(host, status);
        }
    }

    let mut machine_pauses = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, paused, updated_ms, payload_json
                 FROM fleet_pauses
                 ORDER BY host ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let paused: i64 = row.get(1).map_err(text)?;
            let updated_ms = i64_to_u64(row.get::<_, i64>(2).map_err(text)?)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let pause: PauseState = serde_json::from_str(&payload_json).map_err(text)?;
            let (expected_paused, expected_updated_ms) = match pause {
                PauseState::Active => (0_i64, 0_u64),
                PauseState::Paused { since_ms, .. } => (1_i64, since_ms),
            };
            if paused != expected_paused || updated_ms != expected_updated_ms {
                corrupted.machine_pauses.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_pauses".to_owned(),
                    detail: format!("indexed columns disagree with payload_json for host `{host}`"),
                });
            }
            machine_pauses.insert(host, pause);
        }
    }

    let mut machine_taints: BTreeMap<String, Vec<MachineTaint>> = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT host, taint_key, taint_effect, taint_value, payload_json
                 FROM fleet_taints
                 ORDER BY host ASC, ordinal ASC, taint_key ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let host: String = row.get(0).map_err(text)?;
            let taint_key: String = row.get(1).map_err(text)?;
            let taint_effect: String = row.get(2).map_err(text)?;
            let taint_value: String = row.get(3).map_err(text)?;
            let payload_json: String = row.get(4).map_err(text)?;
            let taint: MachineTaint = serde_json::from_str(&payload_json).map_err(text)?;
            if taint_key != taint.key
                || taint_effect != taint_effect_tag(taint.effect)
                || taint_value != taint.value
            {
                corrupted.taint_hosts.insert(host.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_taints".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for host `{host}` taint `{taint_key}`"
                    ),
                });
            }
            machine_taints.entry(host).or_default().push(taint);
        }
    }

    let mut disruption_budgets = Vec::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT ordinal, budget_name, max_unavailable, payload_json
                 FROM fleet_disruption_budgets
                 ORDER BY ordinal ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let ordinal = usize::try_from(row.get::<_, i64>(0).map_err(text)?).map_err(text)?;
            let budget_name: String = row.get(1).map_err(text)?;
            let max_unavailable =
                usize::try_from(row.get::<_, i64>(2).map_err(text)?).map_err(text)?;
            let payload_json: String = row.get(3).map_err(text)?;
            let budget: FleetDisruptionBudget =
                serde_json::from_str(&payload_json).map_err(text)?;
            if ordinal != disruption_budgets.len()
                || budget_name != budget.name
                || max_unavailable != budget.max_unavailable
            {
                corrupted.disruption_budgets.insert(ordinal);
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_disruption_budgets".to_owned(),
                    detail: format!(
                        "indexed columns disagree with payload_json for budget `{budget_name}`"
                    ),
                });
            }
            disruption_budgets.push(budget);
        }
    }

    let mut finalizers = BTreeMap::new();
    {
        let mut stmt = transaction
            .prepare(
                "SELECT attempt_id, status, payload_json
                 FROM fleet_finalizers
                 ORDER BY attempt_id ASC",
            )
            .map_err(text)?;
        let mut rows = stmt.query([]).map_err(text)?;
        while let Some(row) = rows.next().map_err(text)? {
            let attempt_id: String = row.get(0).map_err(text)?;
            let status: String = row.get(1).map_err(text)?;
            let payload_json: String = row.get(2).map_err(text)?;
            let finalizer: FinalizerState = serde_json::from_str(&payload_json).map_err(text)?;
            if status != finalizer_phase_tag(&finalizer.phase) {
                corrupted.finalizers.insert(attempt_id.clone());
                index_mismatches.push(NormalizedParityMismatch {
                    domain: "fleet_finalizers".to_owned(),
                    detail: format!(
                        "indexed status `{status}` disagrees with payload_json for attempt `{attempt_id}`"
                    ),
                });
            }
            finalizers.insert(attempt_id, finalizer);
        }
    }

    let head_rv = read_meta_u64(transaction, META_KEY_HEAD_RV)?;
    let next_fence = read_meta_u64(transaction, META_KEY_NEXT_FENCE)?;

    Ok(NormalizedDomainRows {
        claims,
        claim_waiters,
        resource_leases,
        sessions,
        session_placing,
        decisions,
        swarms,
        machine_specs,
        machine_statuses,
        machine_pauses,
        machine_taints,
        disruption_budgets,
        finalizers,
        head_rv,
        next_fence,
        index_mismatches,
        corrupted,
    })
}

pub(super) fn apply_normalized_domain_rows(
    state: &mut FleetState,
    normalized: NormalizedDomainRows,
) {
    state.claims.claims = normalized.claims;
    state.claims.waiters = normalized.claim_waiters;
    state.claims.resource_leases = normalized.resource_leases;
    if let Some(next_fence) = normalized.next_fence {
        state.claims.next_fence = next_fence;
    }
    state.sessions.sessions = normalized.sessions;
    state.sessions.placing = normalized.session_placing;
    state.decisions.decisions = normalized.decisions;
    state.swarms.runs = normalized.swarms;
    state.machine_specs = normalized.machine_specs;
    state.machine_statuses = normalized.machine_statuses;
    state.machine_pauses = normalized.machine_pauses;
    state.machine_taints = normalized.machine_taints;
    state.disruption_budgets = normalized.disruption_budgets;
    state.finalizers = normalized.finalizers;
    if let Some(head_rv) = normalized.head_rv
        && head_rv > state.watch.head_rv
    {
        state.watch.head_rv = head_rv;
    }
}
