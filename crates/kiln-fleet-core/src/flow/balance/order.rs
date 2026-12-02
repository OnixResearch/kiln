/// Build a [`crate::wire_types::FairnessStatusDto`] snapshot of current fleet usage, quotas, and
/// queued work per tenant for `GET /v1/fairness`.
#[must_use]
pub fn build_fairness_status(
    candidates: &[super::FairWorkCandidate],
    quotas: &[super::TenantQuota],
    usage: &[super::TenantUsage],
    capacity: super::FleetCapacity,
) -> crate::wire_types::FairnessStatusDto {
    let tenants_map = super::math::build_tenant_map(candidates, quotas, usage);
    let mut total_active_attempts: usize = 0;
    let mut total_active_gpu_slots: usize = 0;
    let mut tenants = alloc::vec::Vec::with_capacity(tenants_map.len());

    for st in tenants_map.values() {
        total_active_attempts = total_active_attempts.saturating_add(st.active_attempts);
        total_active_gpu_slots = total_active_gpu_slots.saturating_add(st.active_gpu_slots);
        tenants.push(crate::wire_types::TenantUsageDto {
            tenant: st.display_name.clone(),
            weight: st.quota.effective_weight(),
            active_attempts: st.active_attempts,
            max_active_attempts: st.quota.max_active_attempts,
            active_gpu_slots: st.active_gpu_slots,
            max_gpu_slots: st.quota.max_gpu_slots,
            queued_work: st.queued_work,
            dominant_share_pct: super::math::dominant_share_pct(
                st.active_attempts,
                st.active_gpu_slots,
                capacity,
            ),
        });
    }

    crate::wire_types::FairnessStatusDto {
        total_attempt_slots: capacity.total_attempt_slots,
        active_attempts: total_active_attempts,
        total_gpu_slots: capacity.total_gpu_slots,
        active_gpu_slots: total_active_gpu_slots,
        tenants,
    }
}

struct SchedulingPass<'a> {
    tenant_states: alloc::collections::BTreeMap<alloc::string::String, super::math::TenantState>,
    remaining: alloc::vec::Vec<(&'a super::FairWorkCandidate, alloc::string::String)>,
    entries: alloc::vec::Vec<super::FairScheduleEntry>,
    used_attempts: usize,
    used_gpus: usize,
    capacity: super::FleetCapacity,
}

impl<'a> SchedulingPass<'a> {
    fn run_phase(&mut self, is_borrowing: bool) -> usize {
        let mut count: usize = 0;
        while !self.remaining.is_empty() {
            let Some(chosen_idx) = self.pick_best_index(is_borrowing) else {
                break;
            };
            let (cand, key) = self.remaining.swap_remove(chosen_idx);
            self.used_attempts = self.used_attempts.saturating_add(1);
            if cand.needs_gpu {
                self.used_gpus = self.used_gpus.saturating_add(1);
            }
            let share_pct = if let Some(st) = self.tenant_states.get_mut(&key) {
                st.active_attempts = st.active_attempts.saturating_add(1);
                if cand.needs_gpu {
                    st.active_gpu_slots = st.active_gpu_slots.saturating_add(1);
                }
                super::math::dominant_share_pct(
                    st.active_attempts,
                    st.active_gpu_slots,
                    self.capacity,
                )
            } else {
                0
            };
            let decision = if is_borrowing {
                super::FairWorkDecision::BorrowIdle
            } else {
                super::FairWorkDecision::Admit
            };
            count = count.saturating_add(1);
            self.entries.push(super::FairScheduleEntry {
                work_id: cand.work_id.clone(),
                tenant: cand.tenant.clone(),
                repository: cand.repository.clone(),
                priority: cand.priority,
                needs_gpu: cand.needs_gpu,
                decision,
                dominant_share_pct: share_pct,
            });
        }
        count
    }

    fn pick_best_index(&self, is_borrowing: bool) -> Option<usize> {
        let mut best: Option<(usize, super::math::Rational, u8, &str)> = None;
        for (idx, (cand, key)) in self.remaining.iter().enumerate() {
            if !super::math::candidate_fits_capacity(
                cand,
                self.used_attempts,
                self.used_gpus,
                self.capacity,
            ) {
                continue;
            }
            let Some(st) = self.tenant_states.get(key) else {
                continue;
            };
            let is_eligible = if is_borrowing {
                st.quota.borrow_idle
            } else {
                super::math::candidate_within_quota(cand, st)
            };
            if !is_eligible {
                continue;
            }
            let share = super::math::dominant_share_rational(
                st.active_attempts,
                st.active_gpu_slots,
                st.quota.effective_weight(),
                self.capacity,
                cand.needs_gpu,
            );
            let is_better = match best {
                None => true,
                Some((_, best_share, best_prio, best_id)) => {
                    share
                        .cmp(&best_share)
                        .then_with(|| cand.priority.cmp(&best_prio))
                        .then_with(|| cand.work_id.as_str().cmp(best_id))
                        == core::cmp::Ordering::Less
                }
            };
            if is_better {
                best = Some((idx, share, cand.priority, cand.work_id.as_str()));
            }
        }
        best.map(|(idx, _, _, _)| idx)
    }

    fn defer_remaining(&mut self) -> (usize, usize) {
        let states = &self.tenant_states;
        let capacity = self.capacity;
        self.remaining.sort_by(|(a, key_a), (b, key_b)| {
            let share_a = states
                .get(key_a)
                .map_or(super::math::Rational::new(0, 1), |st| {
                    super::math::dominant_share_rational(
                        st.active_attempts,
                        st.active_gpu_slots,
                        st.quota.effective_weight(),
                        capacity,
                        a.needs_gpu,
                    )
                });
            let share_b = states
                .get(key_b)
                .map_or(super::math::Rational::new(0, 1), |st| {
                    super::math::dominant_share_rational(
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

        let mut deferred_quota_count: usize = 0;
        let mut deferred_capacity_count: usize = 0;
        for (cand, key) in core::mem::take(&mut self.remaining) {
            let (decision, share_pct) = if let Some(st) = self.tenant_states.get(&key) {
                let pct = super::math::dominant_share_pct(
                    st.active_attempts,
                    st.active_gpu_slots,
                    self.capacity,
                );
                let is_within_quota = super::math::candidate_within_quota(cand, st);
                if !is_within_quota && !st.quota.borrow_idle {
                    deferred_quota_count = deferred_quota_count.saturating_add(1);
                    (
                        super::FairWorkDecision::DeferQuota {
                            reason: super::math::quota_refusal_reason(cand, st),
                        },
                        pct,
                    )
                } else {
                    deferred_capacity_count = deferred_capacity_count.saturating_add(1);
                    (super::FairWorkDecision::DeferCapacity, pct)
                }
            } else {
                deferred_capacity_count = deferred_capacity_count.saturating_add(1);
                (super::FairWorkDecision::DeferCapacity, 0)
            };
            self.entries.push(super::FairScheduleEntry {
                work_id: cand.work_id.clone(),
                tenant: cand.tenant.clone(),
                repository: cand.repository.clone(),
                priority: cand.priority,
                needs_gpu: cand.needs_gpu,
                decision,
                dominant_share_pct: share_pct,
            });
        }
        (deferred_quota_count, deferred_capacity_count)
    }
}

/// Rank and admit queued work candidates using progressive Dominant Resource
/// Fairness (DRF) with Kueue-style idle borrowing.
#[must_use]
pub fn rank_work_fair_share(
    candidates: &[super::FairWorkCandidate],
    quotas: &[super::TenantQuota],
    usage: &[super::TenantUsage],
    capacity: super::FleetCapacity,
) -> super::FairSchedulePlan {
    let status = build_fairness_status(candidates, quotas, usage, capacity);
    let tenant_states = super::math::build_tenant_map(candidates, quotas, usage);
    let used_attempts = tenant_states
        .values()
        .fold(0usize, |acc, st| acc.saturating_add(st.active_attempts));
    let used_gpus = tenant_states
        .values()
        .fold(0usize, |acc, st| acc.saturating_add(st.active_gpu_slots));
    let bounded_len = candidates.len().min(super::MAX_FAIRNESS_CANDIDATES);
    let remaining: alloc::vec::Vec<_> = candidates
        .iter()
        .take(bounded_len)
        .map(|cand| (cand, super::math::normalize_tenant_key(&cand.tenant)))
        .collect();
    let entries = alloc::vec::Vec::with_capacity(remaining.len());

    let mut pass = SchedulingPass {
        tenant_states,
        remaining,
        entries,
        used_attempts,
        used_gpus,
        capacity,
    };
    let admitted_count = pass.run_phase(false);
    let borrowed_count = pass.run_phase(true);
    let (deferred_quota_count, deferred_capacity_count) = pass.defer_remaining();

    super::FairSchedulePlan {
        entries: pass.entries,
        admitted_count,
        borrowed_count,
        deferred_quota_count,
        deferred_capacity_count,
        status,
    }
}
