//! Pure live policy patching for Fleet runtime configuration (`no_std + alloc`).
//!
//! Validates and applies bounded, monotonic runtime overrides to machine slot
//! caps, reconciliation/remediation toggles, tick cadence, and workload
//! identity audience allowlists without touching filesystems, clocks, or
//! network I/O. Shells own persistence, disk reload, and serving the live state.

#[cfg(test)]
mod edge;
#[cfg(test)]
mod tests;

/// Hard upper bound on `max_slots` for any single machine override.
pub const MAX_MACHINE_SLOT_CAP: u32 = 128;

/// Hard upper bound on distinct machine slot overrides in a patch or live state.
pub const MAX_LIVE_POLICY_OVERRIDES: usize = 64;

/// Minimum allowed fleet control-loop tick interval, in milliseconds.
pub const MIN_TICK_MS: u64 = 1_000;

/// Maximum allowed fleet control-loop tick interval, in milliseconds.
pub const MAX_TICK_MS: u64 = 300_000;

/// Maximum number of workload identity audiences permitted in a live override.
pub const MAX_WORKLOAD_AUDIENCES: usize = 32;

/// Maximum ASCII byte length accepted for a machine label in a slot override.
pub const MAX_MACHINE_LABEL_BYTES: usize = 128;

/// Maximum UTF-8 byte length accepted for a single workload identity audience.
pub const MAX_WORKLOAD_AUDIENCE_BYTES: usize = 256;

/// Maximum UTF-8 byte length accepted for a watched VCS rollout checkout path.
pub const MAX_ROLLOUT_CHECKOUT_PATH_BYTES: usize = 4_096;

/// Validate a watched autonomous rollout VCS checkout path fail-closed.
///
/// Requires a bounded, non-empty absolute path starting with `/`, with no NUL
/// bytes, ASCII control characters, backslashes, or `..` parent-directory
/// path components.
#[must_use]
pub fn is_valid_rollout_checkout_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= MAX_ROLLOUT_CHECKOUT_PATH_BYTES
        && path.starts_with('/')
        && !path
            .bytes()
            .any(|byte| byte == 0 || byte.is_ascii_control())
        && !path.contains('\\')
        && !path.split('/').any(|segment| segment == "..")
}

pub fn deserialize_optional_checkout<'de, D>(
    deserializer: D,
) -> Result<Option<Option<alloc::string::String>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    serde::Deserialize::deserialize(deserializer).map(Some)
}

#[cfg(test)]
fn test_slot_override(machine: &str, max_slots: u32) -> LiveMachineSlotOverride {
    LiveMachineSlotOverride {
        machine: alloc::string::String::from(machine),
        max_slots,
    }
}

/// Execution mode for speculative build work admission during autonomous rollout ticks.
///
/// Defaults fail-closed to [`Self::DryRunPlanOnly`] so speculative build planning
/// produces deterministic ticket plans with zero Fleet work-queue mutations unless
/// explicitly opted in via [`Self::AdmitToFleetWork`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeculativeAdmissionMode {
    /// Generate and record deterministic speculative work tickets without
    /// mutating `Service`'s Fleet work queue.
    #[default]
    DryRunPlanOnly,
    /// Submit each non-duplicate ticket through `Service`'s internal
    /// `POST /v1/work/admit` work-admission path, recording any admission
    /// refusal fail-closed without panicking or losing dedup safety.
    AdmitToFleetWork,
}

impl SpeculativeAdmissionMode {
    /// Canonical `snake_case` wire representation used across config, HTTP, CLI, and MCP.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DryRunPlanOnly => "dry_run_plan_only",
            Self::AdmitToFleetWork => "admit_to_fleet_work",
        }
    }

    /// Strictly parse a canonical `snake_case` admission mode token fail-closed.
    #[must_use]
    pub fn parse_strict(value: &str) -> Option<Self> {
        match value {
            "dry_run_plan_only" => Some(Self::DryRunPlanOnly),
            "admit_to_fleet_work" => Some(Self::AdmitToFleetWork),
            _ => None,
        }
    }

    /// True when this mode equals the fail-closed [`Self::DryRunPlanOnly`] default.
    #[must_use]
    pub const fn is_dry_run_default(&self) -> bool {
        matches!(self, Self::DryRunPlanOnly)
    }
}

/// One machine slot capacity override submitted in a [`LivePolicyPatch`].
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct LiveMachineSlotOverride {
    pub machine: alloc::string::String,
    pub max_slots: u32,
}

/// Operator-supplied partial live configuration patch.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LivePolicyPatch {
    pub machine_slots: alloc::vec::Vec<LiveMachineSlotOverride>,
    pub autonomous_reconcile: Option<bool>,
    pub auto_remediate: Option<bool>,
    pub autonomous_rollout_enabled: Option<bool>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_checkout"
    )]
    pub autonomous_rollout_checkout: Option<Option<alloc::string::String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speculative_admission_mode: Option<SpeculativeAdmissionMode>,
    pub tick_ms: Option<u64>,
    pub workload_identity_audiences: Option<alloc::vec::Vec<alloc::string::String>>,
    pub reload_from_disk: bool,
}

/// Materialized live policy state after monotonically applying validated patches.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct LivePolicyState {
    pub generation: u64,
    pub machine_slot_overrides: alloc::collections::BTreeMap<alloc::string::String, u32>,
    pub autonomous_reconcile: bool,
    pub auto_remediate: bool,
    pub autonomous_rollout_enabled: bool,
    pub autonomous_rollout_checkout: Option<alloc::string::String>,
    pub speculative_admission_mode: SpeculativeAdmissionMode,
    pub tick_ms: Option<u64>,
    pub workload_identity_audiences: Option<alloc::vec::Vec<alloc::string::String>>,
    pub updated_ms: u64,
}

/// Validate a [`LivePolicyPatch`] against all named structural and policy bounds.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if any machine label is empty/invalid/duplicated,
/// `max_slots` exceeds [`MAX_MACHINE_SLOT_CAP`], the override count exceeds
/// [`MAX_LIVE_POLICY_OVERRIDES`], `tick_ms` lies outside
/// `MIN_TICK_MS..=MAX_TICK_MS`, or any workload identity audience is empty,
/// contains control characters, or exceeds configured bounds.
pub fn validate_live_policy_patch(patch: &LivePolicyPatch) -> Result<(), crate::types::Diagnostic> {
    if patch.machine_slots.len() > MAX_LIVE_POLICY_OVERRIDES {
        return Err(crate::support::refusal(
            "live_policy_invalid_patch",
            "machine_slots",
            "machine_slots exceeds MAX_LIVE_POLICY_OVERRIDES",
        ));
    }

    let mut seen_machines = crate::support::set();
    for entry in &patch.machine_slots {
        if !crate::support::bounded_token(&entry.machine, MAX_MACHINE_LABEL_BYTES) {
            return Err(crate::support::refusal(
                "live_policy_invalid_patch",
                "machine_slots.machine",
                "machine label must be a bounded non-empty ASCII token without control chars",
            ));
        }
        if !seen_machines.insert(entry.machine.as_str()) {
            return Err(crate::support::refusal(
                "live_policy_invalid_patch",
                "machine_slots.machine",
                "duplicate machine override in live policy patch",
            ));
        }
        if entry.max_slots > MAX_MACHINE_SLOT_CAP {
            return Err(crate::support::refusal(
                "live_policy_invalid_patch",
                "machine_slots.max_slots",
                "max_slots exceeds MAX_MACHINE_SLOT_CAP",
            ));
        }
    }

    if let Some(tick_ms) = patch.tick_ms
        && !(MIN_TICK_MS..=MAX_TICK_MS).contains(&tick_ms)
    {
        return Err(crate::support::refusal(
            "live_policy_invalid_patch",
            "tick_ms",
            "tick_ms must lie within MIN_TICK_MS..=MAX_TICK_MS",
        ));
    }

    if let Some(audiences) = &patch.workload_identity_audiences {
        validate_audiences(audiences)?;
    }

    if let Some(Some(checkout)) = &patch.autonomous_rollout_checkout
        && !is_valid_rollout_checkout_path(checkout)
    {
        return Err(crate::support::refusal(
            "live_policy_invalid_patch",
            "autonomous_rollout_checkout",
            "autonomous_rollout_checkout must be a bounded absolute path without `..` or NUL/control chars",
        ));
    }

    Ok(())
}

fn validate_audiences(audiences: &[alloc::string::String]) -> Result<(), crate::types::Diagnostic> {
    if audiences.len() > MAX_WORKLOAD_AUDIENCES {
        return Err(crate::support::refusal(
            "live_policy_invalid_patch",
            "workload_identity_audiences",
            "workload_identity_audiences exceeds MAX_WORKLOAD_AUDIENCES",
        ));
    }
    for audience in audiences {
        if !crate::support::bounded_line(audience, MAX_WORKLOAD_AUDIENCE_BYTES) {
            return Err(crate::support::refusal(
                "live_policy_invalid_patch",
                "workload_identity_audiences",
                "workload identity audience must be bounded single-line text without control chars",
            ));
        }
    }
    Ok(())
}

/// Apply a validated [`LivePolicyPatch`] to `current`, producing a new
/// [`LivePolicyState`] with a monotonically incremented `generation`.
///
/// # Errors
/// Returns a [`crate::types::Diagnostic`] if `patch` fails validation, incrementing
/// `generation` overflows `u64`, or merging `patch.machine_slots` into
/// `current.machine_slot_overrides` exceeds [`MAX_LIVE_POLICY_OVERRIDES`].
pub fn apply_live_policy_patch(
    current: &LivePolicyState,
    patch: &LivePolicyPatch,
    now_ms: u64,
) -> Result<LivePolicyState, crate::types::Diagnostic> {
    validate_live_policy_patch(patch)?;

    let next_generation = current.generation.checked_add(1).ok_or_else(|| {
        crate::support::refusal(
            "live_policy_generation_overflow",
            "generation",
            "live policy generation overflowed u64",
        )
    })?;

    let mut overrides = current.machine_slot_overrides.clone();
    for entry in &patch.machine_slots {
        overrides.insert(entry.machine.clone(), entry.max_slots);
    }
    if overrides.len() > MAX_LIVE_POLICY_OVERRIDES {
        return Err(crate::support::refusal(
            "live_policy_override_cap",
            "machine_slots",
            "merged machine_slot_overrides exceeds MAX_LIVE_POLICY_OVERRIDES",
        ));
    }

    Ok(LivePolicyState {
        generation: next_generation,
        machine_slot_overrides: overrides,
        autonomous_reconcile: patch
            .autonomous_reconcile
            .unwrap_or(current.autonomous_reconcile),
        auto_remediate: patch.auto_remediate.unwrap_or(current.auto_remediate),
        autonomous_rollout_enabled: patch
            .autonomous_rollout_enabled
            .unwrap_or(current.autonomous_rollout_enabled),
        autonomous_rollout_checkout: match &patch.autonomous_rollout_checkout {
            Some(next_checkout) => next_checkout.clone(),
            None => current.autonomous_rollout_checkout.clone(),
        },
        speculative_admission_mode: patch
            .speculative_admission_mode
            .unwrap_or(current.speculative_admission_mode),
        tick_ms: patch.tick_ms.or(current.tick_ms),
        workload_identity_audiences: patch
            .workload_identity_audiences
            .clone()
            .or_else(|| current.workload_identity_audiences.clone()),
        updated_ms: now_ms,
    })
}
