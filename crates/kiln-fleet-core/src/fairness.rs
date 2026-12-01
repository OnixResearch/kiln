//! Pure `#![no_std]` + `alloc` multi-tenant DRF (Dominant Resource Fairness) and
//! Kueue-style idle-borrowing fair work scheduler for Kiln Fleet.
//!
//! Uses exact integer rational arithmetic (`u128` with 256-bit widening
//! cross-multiplication) and **zero floating-point operations** so scheduling
//! order is 100% deterministic across platforms.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::cmp::Ordering;

use serde::{Deserialize, Serialize};

use crate::wire_types::{FairnessStatusDto, TenantUsageDto};

/// Default tenant share weight when not explicitly configured.
pub const DEFAULT_TENANT_WEIGHT: u32 = 1;
/// Maximum tenant share weight accepted by the scheduler.
pub const MAX_TENANT_WEIGHT: u32 = 1_000;
/// Default per-tenant active attempt cap for unlisted tenants.
pub const DEFAULT_MAX_ACTIVE_ATTEMPTS: usize = 4;
/// Default per-tenant active GPU slot cap for unlisted tenants.
pub const DEFAULT_MAX_GPU_SLOTS: usize = 1;
/// Default idle-borrowing policy for unlisted tenants.
pub const DEFAULT_BORROW_IDLE: bool = true;
/// Upper bound on candidates processed in a single scheduling pass.
pub const MAX_FAIRNESS_CANDIDATES: usize = 4_096;

const _: () = {
    assert!(DEFAULT_TENANT_WEIGHT >= 1);
    assert!(DEFAULT_TENANT_WEIGHT <= MAX_TENANT_WEIGHT);
    assert!(DEFAULT_MAX_ACTIVE_ATTEMPTS >= 1);
    assert!(DEFAULT_MAX_GPU_SLOTS >= 1);
    assert!(MAX_FAIRNESS_CANDIDATES >= 1);
};

/// Configured fair-share quota for one tenant.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TenantQuota {
    pub tenant: String,
    pub weight: u32,
    pub max_active_attempts: usize,
    pub max_gpu_slots: usize,
    pub borrow_idle: bool,
}

impl TenantQuota {
    /// Construct the default fair-share quota for an unlisted tenant.
    #[must_use]
    pub fn default_for(tenant: impl Into<String>) -> Self {
        Self {
            tenant: tenant.into(),
            weight: DEFAULT_TENANT_WEIGHT,
            max_active_attempts: DEFAULT_MAX_ACTIVE_ATTEMPTS,
            max_gpu_slots: DEFAULT_MAX_GPU_SLOTS,
            borrow_idle: DEFAULT_BORROW_IDLE,
        }
    }

    /// Return the clamped positive weight (`1..=MAX_TENANT_WEIGHT`).
    #[must_use]
    pub const fn effective_weight(&self) -> u32 {
        if self.weight == 0 {
            DEFAULT_TENANT_WEIGHT
        } else if self.weight > MAX_TENANT_WEIGHT {
            MAX_TENANT_WEIGHT
        } else {
            self.weight
        }
    }
}

/// Live active resource usage for one tenant prior to scheduling.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TenantUsage {
    pub tenant: String,
    pub active_attempts: usize,
    pub active_gpu_slots: usize,
}

/// Aggregate fleet slot capacity across all schedulable hosts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FleetCapacity {
    pub total_attempt_slots: usize,
    pub total_gpu_slots: usize,
}

/// One queued work item considered for fair-share admission.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FairWorkCandidate {
    pub work_id: String,
    pub tenant: String,
    pub repository: String,
    pub priority: u8,
    pub needs_gpu: bool,
}

/// Scheduling outcome for one [`FairWorkCandidate`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FairWorkDecision {
    Admit,
    BorrowIdle,
    DeferQuota { reason: String },
    DeferCapacity,
}

impl FairWorkDecision {
    /// Return `true` when this candidate is admitted (either within quota or
    /// via idle borrowing).
    #[must_use]
    pub const fn is_admitted(&self) -> bool {
        matches!(self, Self::Admit | Self::BorrowIdle)
    }
}

/// Ranked scheduling entry produced by [`rank_work_fair_share`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FairScheduleEntry {
    pub work_id: String,
    pub tenant: String,
    pub repository: String,
    pub priority: u8,
    pub needs_gpu: bool,
    pub decision: FairWorkDecision,
    pub dominant_share_pct: u8,
}

/// Complete deterministic fair-share schedule plan and fleet fairness status.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FairSchedulePlan {
    pub entries: Vec<FairScheduleEntry>,
    pub admitted_count: usize,
    pub borrowed_count: usize,
    pub deferred_quota_count: usize,
    pub deferred_capacity_count: usize,
    pub status: FairnessStatusDto,
}

/// Exact non-negative rational `num / den` (`den > 0`), compared with exact
/// 256-bit widening integer cross-multiplication (zero floats, zero overflow).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Rational {
    num: u128,
    den: u128,
}

impl Rational {
    const fn new(num: u128, den: u128) -> Self {
        Self {
            num,
            den: if den == 0 { 1 } else { den },
        }
    }

    const fn cmp_exact(self, other: Self) -> Ordering {
        let lhs = mul_u128_wide(self.num, other.den);
        let rhs = mul_u128_wide(other.num, self.den);
        if lhs.0 < rhs.0 {
            Ordering::Less
        } else if lhs.0 > rhs.0 {
            Ordering::Greater
        } else if lhs.1 < rhs.1 {
            Ordering::Less
        } else if lhs.1 > rhs.1 {
            Ordering::Greater
        } else {
            Ordering::Equal
        }
    }

    const fn max_exact(self, other: Self) -> Self {
        match self.cmp_exact(other) {
            Ordering::Less => other,
            Ordering::Equal | Ordering::Greater => self,
        }
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cmp_exact(*other)
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

const fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    const LOW_MASK: u128 = 0xffff_ffff_ffff_ffff;
    let a_lo = a & LOW_MASK;
    let a_hi = a >> 64;
    let b_lo = b & LOW_MASK;
    let b_hi = b >> 64;

    let lo_lo = a_lo * b_lo;
    let lo_hi = a_lo * b_hi;
    let hi_lo = a_hi * b_lo;
    let hi_hi = a_hi * b_hi;

    let mid = (lo_lo >> 64) + (lo_hi & LOW_MASK) + (hi_lo & LOW_MASK);
    let lo = (lo_lo & LOW_MASK) | (mid << 64);
    let hi = hi_hi + (lo_hi >> 64) + (hi_lo >> 64) + (mid >> 64);
    (hi, lo)
}

#[derive(Clone, Debug)]
struct TenantState {
    display_name: String,
    quota: TenantQuota,
    active_attempts: usize,
    active_gpu_slots: usize,
    queued_work: usize,
}

fn normalize_tenant_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn dominant_share_rational(
    active_attempts: usize,
    active_gpu_slots: usize,
    weight: u32,
    capacity: FleetCapacity,
    needs_gpu: bool,
) -> Rational {
    let w = u128::from(weight.clamp(DEFAULT_TENANT_WEIGHT, MAX_TENANT_WEIGHT));
    let att_total = capacity.total_attempt_slots.max(1) as u128;
    let att_share = Rational::new(active_attempts as u128, att_total.saturating_mul(w));
    if needs_gpu && capacity.total_gpu_slots > 0 {
        let gpu_total = capacity.total_gpu_slots as u128;
        let gpu_share = Rational::new(active_gpu_slots as u128, gpu_total.saturating_mul(w));
        att_share.max_exact(gpu_share)
    } else {
        att_share
    }
}

fn dominant_share_pct(
    active_attempts: usize,
    active_gpu_slots: usize,
    capacity: FleetCapacity,
) -> u8 {
    let att_pct: u128 = if capacity.total_attempt_slots == 0 {
        if active_attempts > 0 { 100 } else { 0 }
    } else {
        ((active_attempts as u128).saturating_mul(100) / (capacity.total_attempt_slots as u128))
            .min(100)
    };
    let gpu_pct: u128 = if capacity.total_gpu_slots == 0 {
        if active_gpu_slots > 0 { 100 } else { 0 }
    } else {
        ((active_gpu_slots as u128).saturating_mul(100) / (capacity.total_gpu_slots as u128))
            .min(100)
    };
    let max_pct = att_pct.max(gpu_pct).min(100);
    u8::try_from(max_pct).unwrap_or(100)
}

fn build_tenant_map(
    candidates: &[FairWorkCandidate],
    quotas: &[TenantQuota],
    usage: &[TenantUsage],
) -> BTreeMap<String, TenantState> {
    let mut map: BTreeMap<String, TenantState> = BTreeMap::new();

    for quota in quotas {
        let key = normalize_tenant_key(&quota.tenant);
        let mut normalized_quota = quota.clone();
        normalized_quota.weight = quota.effective_weight();
        map.entry(key)
            .and_modify(|st| {
                st.quota = normalized_quota.clone();
            })
            .or_insert_with(|| TenantState {
                display_name: quota.tenant.clone(),
                quota: normalized_quota,
                active_attempts: 0,
                active_gpu_slots: 0,
                queued_work: 0,
            });
    }

    for row in usage {
        let key = normalize_tenant_key(&row.tenant);
        map.entry(key)
            .and_modify(|st| {
                st.active_attempts = st.active_attempts.saturating_add(row.active_attempts);
                st.active_gpu_slots = st.active_gpu_slots.saturating_add(row.active_gpu_slots);
            })
            .or_insert_with(|| TenantState {
                display_name: row.tenant.clone(),
                quota: TenantQuota::default_for(row.tenant.clone()),
                active_attempts: row.active_attempts,
                active_gpu_slots: row.active_gpu_slots,
                queued_work: 0,
            });
    }

    for candidate in candidates.iter().take(MAX_FAIRNESS_CANDIDATES) {
        let key = normalize_tenant_key(&candidate.tenant);
        map.entry(key)
            .and_modify(|st| {
                st.queued_work = st.queued_work.saturating_add(1);
            })
            .or_insert_with(|| TenantState {
                display_name: candidate.tenant.clone(),
                quota: TenantQuota::default_for(candidate.tenant.clone()),
                active_attempts: 0,
                active_gpu_slots: 0,
                queued_work: 1,
            });
    }

    map
}

/// Build a [`FairnessStatusDto`] snapshot of current fleet usage, quotas, and
/// queued work per tenant for `GET /v1/fairness`.
#[must_use]
pub fn build_fairness_status(
    candidates: &[FairWorkCandidate],
    quotas: &[TenantQuota],
    usage: &[TenantUsage],
    capacity: FleetCapacity,
) -> FairnessStatusDto {
    let tenants_map = build_tenant_map(candidates, quotas, usage);
    let mut total_active_attempts: usize = 0;
    let mut total_active_gpu_slots: usize = 0;
    let mut tenants = Vec::with_capacity(tenants_map.len());

    for st in tenants_map.values() {
        total_active_attempts = total_active_attempts.saturating_add(st.active_attempts);
        total_active_gpu_slots = total_active_gpu_slots.saturating_add(st.active_gpu_slots);
        tenants.push(TenantUsageDto {
            tenant: st.display_name.clone(),
            weight: st.quota.effective_weight(),
            active_attempts: st.active_attempts,
            max_active_attempts: st.quota.max_active_attempts,
            active_gpu_slots: st.active_gpu_slots,
            max_gpu_slots: st.quota.max_gpu_slots,
            queued_work: st.queued_work,
            dominant_share_pct: dominant_share_pct(
                st.active_attempts,
                st.active_gpu_slots,
                capacity,
            ),
        });
    }

    FairnessStatusDto {
        total_attempt_slots: capacity.total_attempt_slots,
        active_attempts: total_active_attempts,
        total_gpu_slots: capacity.total_gpu_slots,
        active_gpu_slots: total_active_gpu_slots,
        tenants,
    }
}

fn candidate_fits_capacity(
    candidate: &FairWorkCandidate,
    used_attempts: usize,
    used_gpus: usize,
    capacity: FleetCapacity,
) -> bool {
    used_attempts < capacity.total_attempt_slots
        && (!candidate.needs_gpu || used_gpus < capacity.total_gpu_slots)
}

fn candidate_within_quota(candidate: &FairWorkCandidate, state: &TenantState) -> bool {
    state.active_attempts < state.quota.max_active_attempts
        && (!candidate.needs_gpu || state.active_gpu_slots < state.quota.max_gpu_slots)
}

fn quota_refusal_reason(candidate: &FairWorkCandidate, state: &TenantState) -> String {
    if candidate.needs_gpu && state.active_gpu_slots >= state.quota.max_gpu_slots {
        format!(
            "tenant `{}` reached max_gpu_slots ({}/{})",
            state.display_name, state.active_gpu_slots, state.quota.max_gpu_slots
        )
    } else {
        format!(
            "tenant `{}` reached max_active_attempts ({}/{})",
            state.display_name, state.active_attempts, state.quota.max_active_attempts
        )
    }
}

/// Rank and admit queued work candidates using progressive Dominant Resource
/// Fairness (DRF) with Kueue-style idle borrowing.
///
/// 1. **Phase 1 (Within-Quota DRF)**: Iteratively selects the candidate that
///    fits fleet capacity and stays within its tenant's quota with the smallest
///    weighted dominant share (`active_attempts / weight`, plus GPU share when
///    `needs_gpu`), breaking ties by `(priority, work_id)`. Virtual tenant usage
///    increments after each admission so a tenant with dozens of P1 items cannot
///    starve an idle teammate.
/// 2. **Phase 2 (Idle Borrowing)**: Once every within-quota candidate that can
///    fit fleet capacity has been admitted (no starving tenant remains),
///    remaining idle capacity may be lent (`FairWorkDecision::BorrowIdle`) to
///    tenants with `borrow_idle == true`, again ordered by progressive dominant
///    share and `(priority, work_id)`.
/// 3. **Phase 3 (Deferrals)**: Remaining candidates are classified as
///    `DeferQuota` (hard quota cap exceeded without borrowing permission) or
///    `DeferCapacity` (fleet slots exhausted).
#[must_use]
pub fn rank_work_fair_share(
    candidates: &[FairWorkCandidate],
    quotas: &[TenantQuota],
    usage: &[TenantUsage],
    capacity: FleetCapacity,
) -> FairSchedulePlan {
    let status = build_fairness_status(candidates, quotas, usage, capacity);
    let mut tenant_states = build_tenant_map(candidates, quotas, usage);

    let mut used_attempts: usize = tenant_states
        .values()
        .fold(0usize, |acc, st| acc.saturating_add(st.active_attempts));
    let mut used_gpus: usize = tenant_states
        .values()
        .fold(0usize, |acc, st| acc.saturating_add(st.active_gpu_slots));

    let bounded_len = candidates.len().min(MAX_FAIRNESS_CANDIDATES);
    let mut remaining: Vec<(&FairWorkCandidate, String)> = candidates
        .iter()
        .take(bounded_len)
        .map(|cand| (cand, normalize_tenant_key(&cand.tenant)))
        .collect();

    let mut entries = Vec::with_capacity(remaining.len());
    let mut admitted_count: usize = 0;
    let mut borrowed_count: usize = 0;
    let mut deferred_quota_count: usize = 0;
    let mut deferred_capacity_count: usize = 0;

    // Phase 1: Fair-share within-quota admission.
    while !remaining.is_empty() {
        let mut best: Option<(usize, Rational, u8, &str)> = None;
        for (idx, (cand, key)) in remaining.iter().enumerate() {
            if !candidate_fits_capacity(cand, used_attempts, used_gpus, capacity) {
                continue;
            }
            let Some(st) = tenant_states.get(key) else {
                continue;
            };
            if !candidate_within_quota(cand, st) {
                continue;
            }
            let share = dominant_share_rational(
                st.active_attempts,
                st.active_gpu_slots,
                st.quota.effective_weight(),
                capacity,
                cand.needs_gpu,
            );
            let is_better = match best {
                None => true,
                Some((_, best_share, best_prio, best_id)) => {
                    share
                        .cmp(&best_share)
                        .then_with(|| cand.priority.cmp(&best_prio))
                        .then_with(|| cand.work_id.as_str().cmp(best_id))
                        == Ordering::Less
                }
            };
            if is_better {
                best = Some((idx, share, cand.priority, cand.work_id.as_str()));
            }
        }

        let Some((chosen_idx, _, _, _)) = best else {
            break;
        };
        let (cand, key) = remaining.swap_remove(chosen_idx);
        used_attempts = used_attempts.saturating_add(1);
        if cand.needs_gpu {
            used_gpus = used_gpus.saturating_add(1);
        }
        let share_pct = if let Some(st) = tenant_states.get_mut(&key) {
            st.active_attempts = st.active_attempts.saturating_add(1);
            if cand.needs_gpu {
                st.active_gpu_slots = st.active_gpu_slots.saturating_add(1);
            }
            dominant_share_pct(st.active_attempts, st.active_gpu_slots, capacity)
        } else {
            0
        };
        admitted_count = admitted_count.saturating_add(1);
        entries.push(FairScheduleEntry {
            work_id: cand.work_id.clone(),
            tenant: cand.tenant.clone(),
            repository: cand.repository.clone(),
            priority: cand.priority,
            needs_gpu: cand.needs_gpu,
            decision: FairWorkDecision::Admit,
            dominant_share_pct: share_pct,
        });
    }

    // Phase 2: Kueue-style idle borrowing (no within-quota eligible tenant remains).
    while !remaining.is_empty() {
        let mut best: Option<(usize, Rational, u8, &str)> = None;
        for (idx, (cand, key)) in remaining.iter().enumerate() {
            if !candidate_fits_capacity(cand, used_attempts, used_gpus, capacity) {
                continue;
            }
            let Some(st) = tenant_states.get(key) else {
                continue;
            };
            if !st.quota.borrow_idle {
                continue;
            }
            let share = dominant_share_rational(
                st.active_attempts,
                st.active_gpu_slots,
                st.quota.effective_weight(),
                capacity,
                cand.needs_gpu,
            );
            let is_better = match best {
                None => true,
                Some((_, best_share, best_prio, best_id)) => {
                    share
                        .cmp(&best_share)
                        .then_with(|| cand.priority.cmp(&best_prio))
                        .then_with(|| cand.work_id.as_str().cmp(best_id))
                        == Ordering::Less
                }
            };
            if is_better {
                best = Some((idx, share, cand.priority, cand.work_id.as_str()));
            }
        }

        let Some((chosen_idx, _, _, _)) = best else {
            break;
        };
        let (cand, key) = remaining.swap_remove(chosen_idx);
        used_attempts = used_attempts.saturating_add(1);
        if cand.needs_gpu {
            used_gpus = used_gpus.saturating_add(1);
        }
        let share_pct = if let Some(st) = tenant_states.get_mut(&key) {
            st.active_attempts = st.active_attempts.saturating_add(1);
            if cand.needs_gpu {
                st.active_gpu_slots = st.active_gpu_slots.saturating_add(1);
            }
            dominant_share_pct(st.active_attempts, st.active_gpu_slots, capacity)
        } else {
            0
        };
        borrowed_count = borrowed_count.saturating_add(1);
        entries.push(FairScheduleEntry {
            work_id: cand.work_id.clone(),
            tenant: cand.tenant.clone(),
            repository: cand.repository.clone(),
            priority: cand.priority,
            needs_gpu: cand.needs_gpu,
            decision: FairWorkDecision::BorrowIdle,
            dominant_share_pct: share_pct,
        });
    }

    // Phase 3: Deterministic ordering and classification of deferred candidates.
    remaining.sort_by(|(a, key_a), (b, key_b)| {
        let share_a = tenant_states.get(key_a).map_or(Rational::new(0, 1), |st| {
            dominant_share_rational(
                st.active_attempts,
                st.active_gpu_slots,
                st.quota.effective_weight(),
                capacity,
                a.needs_gpu,
            )
        });
        let share_b = tenant_states.get(key_b).map_or(Rational::new(0, 1), |st| {
            dominant_share_rational(
                st.active_attempts,
                st.active_gpu_slots,
                st.quota.effective_weight(),
                capacity,
                b.needs_gpu,
            )
        });
        share_a
            .cmp(&share_b)
            .then_with(|| a.priority.cmp(&b.priority))
            .then_with(|| a.work_id.cmp(&b.work_id))
    });

    for (cand, key) in remaining {
        let (decision, share_pct) = if let Some(st) = tenant_states.get(&key) {
            let pct = dominant_share_pct(st.active_attempts, st.active_gpu_slots, capacity);
            let within_quota = candidate_within_quota(cand, st);
            if !within_quota && !st.quota.borrow_idle {
                deferred_quota_count = deferred_quota_count.saturating_add(1);
                (
                    FairWorkDecision::DeferQuota {
                        reason: quota_refusal_reason(cand, st),
                    },
                    pct,
                )
            } else {
                deferred_capacity_count = deferred_capacity_count.saturating_add(1);
                (FairWorkDecision::DeferCapacity, pct)
            }
        } else {
            deferred_capacity_count = deferred_capacity_count.saturating_add(1);
            (FairWorkDecision::DeferCapacity, 0)
        };
        entries.push(FairScheduleEntry {
            work_id: cand.work_id.clone(),
            tenant: cand.tenant.clone(),
            repository: cand.repository.clone(),
            priority: cand.priority,
            needs_gpu: cand.needs_gpu,
            decision,
            dominant_share_pct: share_pct,
        });
    }

    FairSchedulePlan {
        entries,
        admitted_count,
        borrowed_count,
        deferred_quota_count,
        deferred_capacity_count,
        status,
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::ToString;
    use alloc::vec;

    use super::*;

    fn cand(id: &str, tenant: &str, priority: u8, needs_gpu: bool) -> FairWorkCandidate {
        FairWorkCandidate {
            work_id: id.to_string(),
            tenant: tenant.to_string(),
            repository: "onixresearch/kiln".to_string(),
            priority,
            needs_gpu,
        }
    }

    #[test]
    fn anti_starvation_heavy_p1_user_cannot_starve_idle_teammate() {
        let mut candidates = Vec::new();
        for idx in 0..50 {
            candidates.push(cand(&format!("alice-{idx:02}"), "alice", 1, false));
        }
        candidates.push(cand("bob-01", "bob", 50, false));
        candidates.push(cand("bob-02", "bob", 50, false));

        let plan = rank_work_fair_share(
            &candidates,
            &[],
            &[],
            FleetCapacity {
                total_attempt_slots: 4,
                total_gpu_slots: 1,
            },
        );

        assert_eq!(plan.admitted_count, 4);
        assert_eq!(plan.borrowed_count, 0);
        let admitted_ids: Vec<&str> = plan
            .entries
            .iter()
            .filter(|e| e.decision.is_admitted())
            .map(|e| e.work_id.as_str())
            .collect();
        // Round-robin fair share: alice-00 (share 0, P1), bob-01 (share 0 < 1),
        // alice-01 (share 1 == 1, P1), bob-02 (share 1 < 2).
        assert_eq!(
            admitted_ids,
            vec!["alice-00", "bob-01", "alice-01", "bob-02"]
        );
        assert_eq!(plan.deferred_capacity_count, 48);
    }

    #[test]
    fn weighted_share_grants_proportional_slots_and_exact_u128_order() {
        let candidates = vec![
            cand("heavy-1", "heavy", 10, false),
            cand("heavy-2", "heavy", 10, false),
            cand("heavy-3", "heavy", 10, false),
            cand("light-1", "light", 10, false),
            cand("light-2", "light", 10, false),
        ];
        let quotas = vec![
            TenantQuota {
                tenant: "heavy".to_string(),
                weight: 2,
                max_active_attempts: 4,
                max_gpu_slots: 1,
                borrow_idle: false,
            },
            TenantQuota {
                tenant: "light".to_string(),
                weight: 1,
                max_active_attempts: 4,
                max_gpu_slots: 1,
                borrow_idle: false,
            },
        ];
        let plan = rank_work_fair_share(
            &candidates,
            &quotas,
            &[],
            FleetCapacity {
                total_attempt_slots: 3,
                total_gpu_slots: 0,
            },
        );
        let admitted: Vec<&str> = plan
            .entries
            .iter()
            .filter(|e| e.decision == FairWorkDecision::Admit)
            .map(|e| e.tenant.as_str())
            .collect();
        // Step 1: 0/2 == 0/1 -> heavy-1 (work_id tie-break).
        // Step 2: 1/2 > 0/1 -> light-1.
        // Step 3: 1/2 < 1/1 -> heavy-2.
        assert_eq!(admitted, vec!["heavy", "light", "heavy"]);
    }

    #[test]
    fn idle_borrowing_and_hard_cap_refusal_work_accurately() {
        let candidates = vec![
            cand("a1", "alice", 10, false),
            cand("a2", "alice", 10, false),
            cand("a3", "alice", 10, false),
            cand("a4", "alice", 10, false),
            cand("b1", "bob", 10, false),
            cand("b2", "bob", 10, false),
            cand("b3", "bob", 10, false),
        ];
        let quotas = vec![
            TenantQuota {
                tenant: "alice".to_string(),
                weight: 1,
                max_active_attempts: 2,
                max_gpu_slots: 1,
                borrow_idle: true,
            },
            TenantQuota {
                tenant: "bob".to_string(),
                weight: 1,
                max_active_attempts: 1,
                max_gpu_slots: 1,
                borrow_idle: false,
            },
        ];
        let plan = rank_work_fair_share(
            &candidates,
            &quotas,
            &[],
            FleetCapacity {
                total_attempt_slots: 5,
                total_gpu_slots: 1,
            },
        );

        // Phase 1 admits alice x2 + bob x1 = 3.
        // Phase 2 borrows 2 idle slots for alice (bob has borrow_idle = false).
        // Phase 3 defers bob's remaining 2 candidates with DeferQuota.
        assert_eq!(plan.admitted_count, 3);
        assert_eq!(plan.borrowed_count, 2);
        assert_eq!(plan.deferred_quota_count, 2);
        assert_eq!(plan.deferred_capacity_count, 0);

        let bob_deferred: Vec<&FairScheduleEntry> = plan
            .entries
            .iter()
            .filter(|e| {
                e.tenant == "bob" && matches!(e.decision, FairWorkDecision::DeferQuota { .. })
            })
            .collect();
        assert_eq!(bob_deferred.len(), 2);
    }

    #[test]
    fn gpu_dominant_share_prefers_lower_gpu_consumer_and_handles_zero_capacity() {
        let candidates = vec![
            cand("gpu-alice", "alice", 1, true),
            cand("gpu-bob", "bob", 50, true),
        ];
        // Alice already holds 1/2 GPUs (50% dominant share); Bob holds 2/10 attempts (20% dominant share).
        let usage = vec![
            TenantUsage {
                tenant: "alice".to_string(),
                active_attempts: 1,
                active_gpu_slots: 1,
            },
            TenantUsage {
                tenant: "bob".to_string(),
                active_attempts: 2,
                active_gpu_slots: 0,
            },
        ];
        let quotas = vec![
            TenantQuota {
                tenant: "alice".to_string(),
                weight: 1,
                max_active_attempts: 4,
                max_gpu_slots: 2,
                borrow_idle: true,
            },
            TenantQuota {
                tenant: "bob".to_string(),
                weight: 1,
                max_active_attempts: 4,
                max_gpu_slots: 2,
                borrow_idle: true,
            },
        ];
        let plan = rank_work_fair_share(
            &candidates,
            &quotas,
            &usage,
            FleetCapacity {
                total_attempt_slots: 10,
                total_gpu_slots: 2,
            },
        );
        assert_eq!(plan.admitted_count, 1);
        assert_eq!(
            plan.entries.first().map(|e| e.work_id.as_str()),
            Some("gpu-bob")
        );
        assert_eq!(
            plan.entries.get(1).map(|e| &e.decision),
            Some(&FairWorkDecision::DeferCapacity)
        );
        assert_eq!(plan.status.active_attempts, 3);
        assert_eq!(plan.status.active_gpu_slots, 1);

        // Zero capacity defers everything cleanly without division by zero.
        let zero_plan = rank_work_fair_share(
            &candidates,
            &quotas,
            &[],
            FleetCapacity {
                total_attempt_slots: 0,
                total_gpu_slots: 0,
            },
        );
        assert_eq!(zero_plan.admitted_count, 0);
        assert_eq!(zero_plan.deferred_capacity_count, 2);
    }

    #[test]
    fn deterministic_tie_breaking_and_weight_zero_guard() {
        let candidates = vec![
            cand("w-charlie", "t1", 20, false),
            cand("w-alpha", "t1", 20, false),
            cand("w-bravo", "t1", 10, false),
        ];
        let quotas = vec![TenantQuota {
            tenant: "t1".to_string(),
            weight: 0, // Clamped safely to DEFAULT_TENANT_WEIGHT (1).
            max_active_attempts: 3,
            max_gpu_slots: 1,
            borrow_idle: false,
        }];
        let plan = rank_work_fair_share(
            &candidates,
            &quotas,
            &[],
            FleetCapacity {
                total_attempt_slots: 3,
                total_gpu_slots: 0,
            },
        );
        let order: Vec<&str> = plan.entries.iter().map(|e| e.work_id.as_str()).collect();
        assert_eq!(order, vec!["w-bravo", "w-alpha", "w-charlie"]);
        assert_eq!(
            plan.status.tenants.first().map(|t| t.weight),
            Some(DEFAULT_TENANT_WEIGHT)
        );
    }

    #[test]
    fn rational_widening_cross_multiplication_never_overflows() {
        let big_a = Rational::new(u128::MAX - 1, u128::MAX);
        let big_b = Rational::new(u128::MAX - 2, u128::MAX);
        assert_eq!(big_a.cmp(&big_b), Ordering::Greater);
        assert_eq!(big_a.cmp(&big_a), Ordering::Equal);
    }
}
