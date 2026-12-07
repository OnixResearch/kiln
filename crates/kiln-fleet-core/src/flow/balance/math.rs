/// Exact non-negative rational `num / den` (`den > 0`), compared with exact
/// 256-bit widening integer cross-multiplication (zero floats, zero overflow).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Rational {
    num: u128,
    den: u128,
}

impl Rational {
    pub(super) const fn new(num: u128, den: u128) -> Self {
        Self {
            num,
            den: if den == 0 { 1 } else { den },
        }
    }

    const fn cmp_exact(self, other: Self) -> core::cmp::Ordering {
        let lhs = mul_u128_wide(self.num, other.den);
        let rhs = mul_u128_wide(other.num, self.den);
        if lhs.0 < rhs.0 {
            core::cmp::Ordering::Less
        } else if lhs.0 > rhs.0 {
            core::cmp::Ordering::Greater
        } else if lhs.1 < rhs.1 {
            core::cmp::Ordering::Less
        } else if lhs.1 > rhs.1 {
            core::cmp::Ordering::Greater
        } else {
            core::cmp::Ordering::Equal
        }
    }

    const fn max_exact(self, other: Self) -> Self {
        match self.cmp_exact(other) {
            core::cmp::Ordering::Less => other,
            core::cmp::Ordering::Equal | core::cmp::Ordering::Greater => self,
        }
    }
}

impl Ord for Rational {
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.cmp_exact(*other)
    }
}

impl PartialOrd for Rational {
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

const fn mul_u128_wide(a: u128, b: u128) -> (u128, u128) {
    const LOW_MASK: u128 = 0xffff_ffff_ffff_ffff;
    let a_lo = a & LOW_MASK;
    let a_hi = a >> 64;
    let b_lo = b & LOW_MASK;
    let b_hi = b >> 64;

    let lo_lo = a_lo.saturating_mul(b_lo);
    let lo_hi = a_lo.saturating_mul(b_hi);
    let hi_lo = a_hi.saturating_mul(b_lo);
    let hi_hi = a_hi.saturating_mul(b_hi);

    let mid = (lo_lo >> 64)
        .saturating_add(lo_hi & LOW_MASK)
        .saturating_add(hi_lo & LOW_MASK);
    let lo = (lo_lo & LOW_MASK) | (mid << 64);
    let hi = hi_hi
        .saturating_add(lo_hi >> 64)
        .saturating_add(hi_lo >> 64)
        .saturating_add(mid >> 64);
    (hi, lo)
}

#[derive(Clone, Debug)]
pub(super) struct TenantState {
    pub(super) display_name: alloc::string::String,
    pub(super) quota: super::TenantQuota,
    pub(super) active_attempts: usize,
    pub(super) active_gpu_slots: usize,
    pub(super) queued_work: usize,
}

pub(super) fn normalize_tenant_key(raw: &str) -> alloc::string::String {
    raw.trim().to_ascii_lowercase()
}

pub(super) fn dominant_share_rational(
    active_attempts: usize,
    active_gpu_slots: usize,
    weight: u32,
    capacity: super::FleetCapacity,
    needs_gpu: bool,
) -> Rational {
    let w = u128::from(weight.clamp(super::DEFAULT_TENANT_WEIGHT, super::MAX_TENANT_WEIGHT));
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

pub(super) fn dominant_share_pct(
    active_attempts: usize,
    active_gpu_slots: usize,
    capacity: super::FleetCapacity,
) -> u8 {
    let att_pct = (active_attempts as u128)
        .saturating_mul(100)
        .checked_div(capacity.total_attempt_slots as u128)
        .map_or_else(|| if active_attempts > 0 { 100 } else { 0 }, |v| v.min(100));
    let gpu_pct = (active_gpu_slots as u128)
        .saturating_mul(100)
        .checked_div(capacity.total_gpu_slots as u128)
        .map_or_else(
            || if active_gpu_slots > 0 { 100 } else { 0 },
            |v| v.min(100),
        );
    let max_pct = att_pct.max(gpu_pct).min(100);
    u8::try_from(max_pct).unwrap_or(100)
}

pub(super) fn build_tenant_map(
    candidates: &[super::FairWorkCandidate],
    quotas: &[super::TenantQuota],
    usage: &[super::TenantUsage],
) -> alloc::collections::BTreeMap<alloc::string::String, TenantState> {
    let mut map: alloc::collections::BTreeMap<alloc::string::String, TenantState> =
        alloc::collections::BTreeMap::new();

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
                quota: super::TenantQuota::default_for(row.tenant.clone()),
                active_attempts: row.active_attempts,
                active_gpu_slots: row.active_gpu_slots,
                queued_work: 0,
            });
    }

    for candidate in candidates.iter().take(super::MAX_FAIRNESS_CANDIDATES) {
        let key = normalize_tenant_key(&candidate.tenant);
        map.entry(key)
            .and_modify(|st| {
                st.queued_work = st.queued_work.saturating_add(1);
            })
            .or_insert_with(|| TenantState {
                display_name: candidate.tenant.clone(),
                quota: super::TenantQuota::default_for(candidate.tenant.clone()),
                active_attempts: 0,
                active_gpu_slots: 0,
                queued_work: 1,
            });
    }

    map
}

pub(super) fn candidate_fits_capacity(
    candidate: &super::FairWorkCandidate,
    used_attempts: usize,
    used_gpus: usize,
    capacity: super::FleetCapacity,
) -> bool {
    used_attempts < capacity.total_attempt_slots
        && (!candidate.needs_gpu || used_gpus < capacity.total_gpu_slots)
}

pub(super) fn candidate_within_quota(
    candidate: &super::FairWorkCandidate,
    state: &TenantState,
) -> bool {
    state.active_attempts < state.quota.max_active_attempts
        && (!candidate.needs_gpu || state.active_gpu_slots < state.quota.max_gpu_slots)
}

pub(super) fn quota_refusal_reason(
    candidate: &super::FairWorkCandidate,
    state: &TenantState,
) -> alloc::string::String {
    if candidate.needs_gpu && state.active_gpu_slots >= state.quota.max_gpu_slots {
        alloc::format!(
            "tenant `{}` reached max_gpu_slots ({}/{})",
            state.display_name,
            state.active_gpu_slots,
            state.quota.max_gpu_slots
        )
    } else {
        alloc::format!(
            "tenant `{}` reached max_active_attempts ({}/{})",
            state.display_name,
            state.active_attempts,
            state.quota.max_active_attempts
        )
    }
}
