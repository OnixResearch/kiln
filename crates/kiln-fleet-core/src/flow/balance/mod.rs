//! Pure `#![no_std]` + `alloc` multi-tenant DRF (Dominant Resource Fairness) and
//! Kueue-style idle-borrowing fair work scheduler for Kiln Fleet.
//!
//! Uses exact integer rational arithmetic (`u128` with 256-bit widening
//! cross-multiplication) and **zero floating-point operations** so scheduling
//! order is 100% deterministic across platforms.

mod math;
mod order;
#[cfg(test)]
mod tests;

pub use order::{build_fairness_status, rank_work_fair_share};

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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TenantQuota {
    pub tenant: alloc::string::String,
    pub weight: u32,
    pub max_active_attempts: usize,
    pub max_gpu_slots: usize,
    pub borrow_idle: bool,
}

impl TenantQuota {
    /// Construct the default fair-share quota for an unlisted tenant.
    #[must_use]
    pub fn default_for(tenant: impl Into<alloc::string::String>) -> Self {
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TenantUsage {
    pub tenant: alloc::string::String,
    pub active_attempts: usize,
    pub active_gpu_slots: usize,
}

/// Aggregate fleet slot capacity across all schedulable hosts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FleetCapacity {
    pub total_attempt_slots: usize,
    pub total_gpu_slots: usize,
}

/// One queued work item considered for fair-share admission.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FairWorkCandidate {
    pub work_id: alloc::string::String,
    pub tenant: alloc::string::String,
    pub repository: alloc::string::String,
    pub priority: u8,
    pub needs_gpu: bool,
}

/// Scheduling outcome for one [`FairWorkCandidate`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FairWorkDecision {
    Admit,
    BorrowIdle,
    DeferQuota { reason: alloc::string::String },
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
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FairScheduleEntry {
    pub work_id: alloc::string::String,
    pub tenant: alloc::string::String,
    pub repository: alloc::string::String,
    pub priority: u8,
    pub needs_gpu: bool,
    pub decision: FairWorkDecision,
    pub dominant_share_pct: u8,
}

/// Complete deterministic fair-share schedule plan and fleet fairness status.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct FairSchedulePlan {
    pub entries: alloc::vec::Vec<FairScheduleEntry>,
    pub admitted_count: usize,
    pub borrowed_count: usize,
    pub deferred_quota_count: usize,
    pub deferred_capacity_count: usize,
    pub status: crate::wire_types::FairnessStatusDto,
}
