//! Pure `#![no_std]` parent fan-out run state machine for reviewed runbooks.
//!
//! Tracks deterministic child expansion, bounded concurrency, budget caps,
//! partial-failure isolation (`Success` / `Failure` / `Unknown` / `Skipped`),
//! admission-only controls (`pause` / `continue` / `cancel`), and fleet write
//! scope overlap checks.

pub const FANOUT_RUN_SCHEMA: &str = "kiln.runbook-fanout.v1";
pub const MAX_FANOUT_TARGETS: usize = 64;
pub const MAX_FANOUT_GLOBS: usize = 16;
pub const MAX_FANOUT_CONCURRENCY: u16 = 32;
pub const MAX_FANOUT_BUDGET_UNITS: u64 = 10_000;
pub const MAX_FANOUT_UNIT_COST: u64 = 1_000;
pub const MAX_FANOUT_REASON_BYTES: usize = 256;
pub const MAX_FANOUT_RUNS: usize = 128;

pub const STOP_REASON_BUDGET_EXHAUSTED: &str = "fanout_budget_exhausted";
pub const STOP_REASON_CANCELLED: &str = "fanout_cancelled";

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanoutMode {
    ReadOnly,
    Mutating,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanoutClaimPolicy {
    #[default]
    Refuse,
    Skip,
    Serialize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanoutAdmissionState {
    Open,
    Paused,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanoutPhase {
    Active,
    Paused,
    Completed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FanoutChildStatus {
    Pending,
    Active,
    Success,
    Failure,
    Unknown,
    Skipped,
}

impl FanoutChildStatus {
    #[must_use]
    pub const fn is_terminal_in_fanout(self) -> bool {
        matches!(
            self,
            Self::Success | Self::Failure | Self::Unknown | Self::Skipped
        )
    }

    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Active)
    }

    #[must_use]
    pub const fn is_pending(self) -> bool {
        matches!(self, Self::Pending)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanoutBudget {
    pub ceiling_units: u64,
    pub drawn_units: u64,
    pub unit_cost: u64,
    pub admitted_runs: u32,
}

impl FanoutBudget {
    pub fn new(ceiling_units: u64, unit_cost: u64) -> crate::types::CoreResult<Self> {
        let budget = Self {
            ceiling_units,
            drawn_units: 0,
            unit_cost,
            admitted_runs: 0,
        };
        budget.validate()?;
        Ok(budget)
    }

    pub fn validate(&self) -> crate::types::CoreResult<()> {
        if self.ceiling_units == 0 || self.ceiling_units > MAX_FANOUT_BUDGET_UNITS {
            return Err(crate::refusal(
                "fanout_budget_invalid",
                "budget.ceiling_units",
                "fan-out budget ceiling is outside allowed bounds",
            ));
        }
        if self.unit_cost == 0 || self.unit_cost > MAX_FANOUT_UNIT_COST {
            return Err(crate::refusal(
                "fanout_budget_invalid",
                "budget.unit_cost",
                "fan-out unit cost is outside allowed bounds",
            ));
        }
        if self.drawn_units > self.ceiling_units {
            return Err(crate::refusal(
                "fanout_budget_invalid",
                "budget.drawn_units",
                "fan-out drawn units exceed budget ceiling",
            ));
        }
        Ok(())
    }

    #[must_use]
    pub fn can_admit(&self) -> bool {
        self.drawn_units
            .checked_add(self.unit_cost)
            .is_some_and(|next| next <= self.ceiling_units)
    }

    #[must_use]
    pub fn remaining_units(&self) -> u64 {
        self.ceiling_units.saturating_sub(self.drawn_units)
    }

    pub fn record_admit(&mut self) -> crate::types::CoreResult<()> {
        let next_drawn = self
            .drawn_units
            .checked_add(self.unit_cost)
            .filter(|&next| next <= self.ceiling_units)
            .ok_or_else(|| {
                crate::refusal(
                    STOP_REASON_BUDGET_EXHAUSTED,
                    "budget.drawn_units",
                    "fan-out budget ceiling exhausted",
                )
            })?;
        let next_runs = self.admitted_runs.checked_add(1).ok_or_else(|| {
            crate::refusal(
                "fanout_budget_invalid",
                "budget.admitted_runs",
                "fan-out admitted run counter overflowed",
            )
        })?;
        self.drawn_units = next_drawn;
        self.admitted_runs = next_runs;
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanoutChild {
    pub index: u16,
    pub target: alloc::string::String,
    pub repository: alloc::string::String,
    pub project_id: alloc::string::String,
    pub resolved_reference: alloc::string::String,
    pub source_revision: alloc::string::String,
    pub source: crate::source::SourceResolution,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub write_scope: Option<crate::fleet_scope::FleetScope>,
    pub status: FanoutChildStatus,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub run_id: Option<alloc::string::String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub outcome_detail: Option<alloc::string::String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub reason: Option<alloc::string::String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub admitted_at_ms: Option<u64>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub completed_at_ms: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanoutCounts {
    pub total: usize,
    pub pending: usize,
    pub active: usize,
    pub success: usize,
    pub failure: usize,
    pub unknown: usize,
    pub skipped: usize,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FanOutRun {
    pub schema: alloc::string::String,
    pub id: alloc::string::String,
    pub ordinal: u64,
    pub runbook_id: alloc::string::String,
    pub mode: FanoutMode,
    pub principal_id: alloc::string::String,
    pub request_id: alloc::string::String,
    pub target_selectors: alloc::vec::Vec<alloc::string::String>,
    pub max_concurrency: u16,
    pub budget: FanoutBudget,
    pub claim_policy: FanoutClaimPolicy,
    pub admission: FanoutAdmissionState,
    pub phase: FanoutPhase,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub stop_reason: Option<alloc::string::String>,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub lattice_bundle_id: Option<alloc::string::String>,
    pub lattice_bundle_identity: alloc::string::String,
    pub lattice_workflow_name: alloc::string::String,
    pub lattice_workflow_revision: alloc::string::String,
    pub params_identity: alloc::string::String,
    #[serde(default = "crate::defaults::map")]
    pub params: alloc::collections::BTreeMap<alloc::string::String, serde_json::Value>,
    #[serde(default = "crate::defaults::map")]
    pub env_bindings: alloc::collections::BTreeMap<
        alloc::string::String,
        alloc::collections::BTreeMap<alloc::string::String, alloc::string::String>,
    >,
    pub children: alloc::vec::Vec<FanoutChild>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(
        default = "crate::defaults::none",
        skip_serializing_if = "Option::is_none"
    )]
    pub completed_at_ms: Option<u64>,
}
