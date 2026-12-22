//! Pure placement over the inventory and observed occupancy.
//!
//! Kiln decides which attempt runs next; this adapter decides where. A
//! machine is placeable only when its occupancy was observed this round, so
//! an unreachable machine never receives work on assumed capacity.

use std::collections::{BTreeMap, BTreeSet};

use kiln_types::ContentId;
use serde::{Deserialize, Serialize};

use crate::client::{HerdrAgent, HerdrFailure};
use crate::gres::ComputeOfferV1;
use crate::inventory::{AgentKind, HerdrInventory, HerdrMachine};

/// Prefix of every agent name and worktree label this adapter creates.
pub const AGENT_NAME_PREFIX: &str = "kiln-";
/// Hex characters of the attempt identity used in names and paths.
pub const ATTEMPT_SHORT_HEX: usize = 12;
/// herdr's agent-name bound: `[a-z][a-z0-9_-]{0,31}`.
pub const MAX_AGENT_NAME_BYTES: usize = 32;
/// Maximum permille bound for normalized resource utilization (`100.0%`).
pub const MAX_PRESSURE_PERMILLE: u16 = 1_000;
/// Default hard CPU load-per-core ceiling (`95.0%`) above which a host refuses new placement.
pub const DEFAULT_MAX_CPU_PERMILLE: u16 = 950;
/// Default hard memory ceiling (`95.0%`) above which a host refuses new placement.
pub const DEFAULT_MAX_MEMORY_PERMILLE: u16 = 950;
/// Default hard GPU utilization/VRAM ceiling (`95.0%`) above which a host refuses new placement.
pub const DEFAULT_MAX_GPU_PERMILLE: u16 = 950;
/// Default freshness window for host pressure readings (`60s`).
pub const DEFAULT_PRESSURE_TTL_MS: u64 = 60_000;
/// Maximum tolerated forward clock skew for host pressure timestamps (`5s`).
pub const MAX_CLOCK_SKEW_MS: u64 = 5_000;
/// Default hysteresis margin required before proactively rebalancing queued work.
pub const DEFAULT_REBALANCE_SCORE_MARGIN: u32 = 150;
/// Fallback pressure score assigned to unobserved hosts when peers report fresh pressure.
pub const UNOBSERVED_PRESSURE_FALLBACK_PERMILLE: u32 = 500;

/// Kiln-created agents per admitted kind on one machine.
pub type KindCounts = BTreeMap<AgentKind, u32>;

/// Observed load of one machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MachineLoad {
    Available(KindCounts),
    Unavailable(HerdrFailure),
}

/// Bounded host CPU, memory, optional scalar GPU pressure, and optional
/// `molten.compute.offer.v1` accelerator GRES offer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostPressure {
    /// Normalized 1-minute load average per logical CPU core (`0..=1000`).
    pub cpu_permille: u16,
    /// Used memory fraction `(MemTotal - MemAvailable) / MemTotal` (`0..=1000`).
    pub memory_permille: u16,
    /// Optional worst GPU compute/VRAM utilization across host GPUs (`0..=1000`).
    /// When `compute_offer` is present, derived cleanly from its attached accelerators.
    pub gpu_permille: Option<u16>,
    /// Observation timestamp in Unix epoch milliseconds.
    pub observed_at_ms: u64,
    /// Optional structured `molten.compute.offer.v1` accelerator GRES offer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compute_offer: Option<ComputeOfferV1>,
}

impl HostPressure {
    /// Attach a `molten.compute.offer.v1` offer and synchronize backward-compatible
    /// scalar `gpu_permille` from the offer's attached compute accelerators.
    #[must_use]
    pub fn with_compute_offer(mut self, offer: ComputeOfferV1) -> Self {
        self.gpu_permille = offer.derived_gpu_permille().or(self.gpu_permille);
        self.compute_offer = Some(offer);
        self
    }

    /// Effective GPU utilization permille (`0..=1000`), derived from `compute_offer`
    /// when attached compute accelerators are advertised, falling back to `gpu_permille`.
    #[must_use]
    pub fn effective_gpu_permille(&self) -> Option<u16> {
        self.compute_offer
            .as_ref()
            .and_then(ComputeOfferV1::derived_gpu_permille)
            .or(self.gpu_permille)
    }

    /// Validate that every permille reading is within `0..=1000` and that any
    /// attached `molten.compute.offer.v1` offer passes structural validation.
    ///
    /// # Errors
    /// Returns a diagnostic when any metric exceeds [`MAX_PRESSURE_PERMILLE`] or
    /// the embedded compute offer is invalid.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.cpu_permille > MAX_PRESSURE_PERMILLE {
            return Err("cpu_permille exceeds 1000");
        }
        if self.memory_permille > MAX_PRESSURE_PERMILLE {
            return Err("memory_permille exceeds 1000");
        }
        if self
            .gpu_permille
            .is_some_and(|gpu| gpu > MAX_PRESSURE_PERMILLE)
        {
            return Err("gpu_permille exceeds 1000");
        }
        if let Some(offer) = &self.compute_offer {
            offer.validate()?;
        }
        Ok(())
    }

    /// Whether this snapshot is valid and fresh at `now_ms` within `stale_after_ms`.
    #[must_use]
    pub fn is_fresh(&self, now_ms: u64, stale_after_ms: u64) -> bool {
        if self.validate().is_err() {
            return false;
        }
        if self.observed_at_ms > now_ms.saturating_add(MAX_CLOCK_SKEW_MS) {
            return false;
        }
        now_ms.saturating_sub(self.observed_at_ms) <= stale_after_ms
    }

    /// Whether any resource exceeds its hard ceiling in `policy`.
    #[must_use]
    pub fn exceeds_ceiling(&self, policy: &PressurePolicy) -> bool {
        self.cpu_permille > policy.max_cpu_permille
            || self.memory_permille > policy.max_memory_permille
            || self
                .effective_gpu_permille()
                .is_some_and(|gpu| gpu > policy.max_gpu_permille)
    }

    /// Deterministic integer pressure score (`0..=1000`).
    #[must_use]
    pub fn composite_score_permille(&self) -> u32 {
        let cpu = u32::from(self.cpu_permille);
        let mem = u32::from(self.memory_permille);
        match self.effective_gpu_permille() {
            Some(gpu) => (cpu + mem + u32::from(gpu)) / 3,
            None => (cpu + mem) / 2,
        }
    }
}

/// Named placement ceilings, freshness window, and rebalance hysteresis.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PressurePolicy {
    pub max_cpu_permille: u16,
    pub max_memory_permille: u16,
    pub max_gpu_permille: u16,
    pub stale_after_ms: u64,
    pub rebalance_margin: u32,
    pub require_fresh_pressure: bool,
}

impl Default for PressurePolicy {
    fn default() -> Self {
        Self {
            max_cpu_permille: DEFAULT_MAX_CPU_PERMILLE,
            max_memory_permille: DEFAULT_MAX_MEMORY_PERMILLE,
            max_gpu_permille: DEFAULT_MAX_GPU_PERMILLE,
            stale_after_ms: DEFAULT_PRESSURE_TTL_MS,
            rebalance_margin: DEFAULT_REBALANCE_SCORE_MARGIN,
            require_fresh_pressure: false,
        }
    }
}

impl PressurePolicy {
    /// Validate policy bounds before admission.
    ///
    /// # Errors
    /// Returns a diagnostic when a ceiling exceeds `1000` or the TTL is zero.
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.max_cpu_permille > MAX_PRESSURE_PERMILLE
            || self.max_memory_permille > MAX_PRESSURE_PERMILLE
            || self.max_gpu_permille > MAX_PRESSURE_PERMILLE
        {
            return Err("pressure ceiling exceeds 1000 permille");
        }
        if self.stale_after_ms == 0 {
            return Err("stale_after_ms must be greater than zero");
        }
        Ok(())
    }
}

/// Observed load and optional host resource pressure of every inventory machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Occupancy {
    pub machines: BTreeMap<String, MachineLoad>,
    pub pressure: BTreeMap<String, HostPressure>,
}

/// One chosen machine, kind and slot index (zero-based within the kind).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Placement {
    pub machine: String,
    pub kind: AgentKind,
    pub slot: u32,
}

/// Reason why a queued reservation should be automatically rebalanced.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RebalanceReason {
    Draining,
    Unavailable,
    NoFreeSlot,
    Overloaded,
    BetterHeadroom,
}

/// Pure decision to re-home one queued reservation to another host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RebalanceDecision {
    pub from: String,
    pub to: String,
    pub kind: AgentKind,
    pub slot: u32,
    pub reason: RebalanceReason,
    pub from_score: Option<u32>,
    pub to_score: u32,
}

/// First [`ATTEMPT_SHORT_HEX`] lowercase hex characters of an attempt identity.
///
/// # Errors
/// Returns a diagnostic when the identity is not a BLAKE3 hex identity.
pub fn attempt_short(attempt: &ContentId) -> Result<String, String> {
    attempt
        .validate()
        .map_err(|_| "attempt identity is not a BLAKE3 identity".to_owned())?;
    attempt
        .as_str()
        .get(..ATTEMPT_SHORT_HEX)
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| "attempt identity is too short".to_owned())
}

/// Agent name `kiln-<attempt12>` for one attempt.
///
/// # Errors
/// Returns a diagnostic when the identity is invalid.
pub fn agent_name(attempt: &ContentId) -> Result<String, String> {
    let name = format!("{AGENT_NAME_PREFIX}{}", attempt_short(attempt)?);
    if valid_agent_name(&name) {
        Ok(name)
    } else {
        Err("derived agent name is invalid".to_owned())
    }
}

/// herdr's agent-name grammar `[a-z][a-z0-9_-]{0,31}`.
#[must_use]
pub fn valid_agent_name(value: &str) -> bool {
    kiln_types::is_valid_lowercase_token(value, MAX_AGENT_NAME_BYTES, false, b"_-")
}

/// Whether a live agent name is one this adapter creates.
#[must_use]
pub fn kiln_agent_name(value: &str) -> bool {
    valid_agent_name(value) && value.starts_with(AGENT_NAME_PREFIX)
}

/// Count Kiln-created agents of admitted kinds. Foreign agents, agents of
/// unadmitted kinds and names whose agent has exited are not counted.
#[must_use]
pub fn count_occupancy(agents: &[HerdrAgent]) -> KindCounts {
    let mut counts = KindCounts::new();
    for agent in agents {
        let ours = agent.name.as_deref().is_some_and(kiln_agent_name);
        if let (true, Some(kind)) = (ours, agent.admitted_kind()) {
            let count = counts.entry(kind).or_insert(0);
            *count = count.saturating_add(1);
        }
    }
    counts
}

// r[impl kiln.fleet.transport]
/// Choose a machine and slot deterministically.
///
/// Candidates are inventory machines whose occupancy is `Available` and that
/// have a free slot for at least one kind in `kind_preferences`. The least
/// loaded candidate (fewest Kiln agents of any kind) wins, ties broken by
/// label; on it, the earliest preferred kind with a free slot is used.
//
// Deviation from the design's `place(kind_preferences, occupancy)`: the
// inventory is passed explicitly because slot counts live there.
#[must_use]
pub fn place(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kind_preferences: &[AgentKind],
) -> Option<Placement> {
    inventory
        .machines
        .iter()
        .filter_map(|machine| {
            let Some(MachineLoad::Available(counts)) = occupancy.machines.get(&machine.label)
            else {
                return None;
            };
            let (kind, slot) = first_free_slot(machine, counts, kind_preferences)?;
            let load = total_agent_count(counts);
            Some((load, machine.label.as_str(), kind, slot))
        })
        .min_by(|left, right| (left.0, left.1).cmp(&(right.0, right.1)))
        .map(|(_, machine, kind, slot)| Placement {
            machine: machine.to_owned(),
            kind,
            slot,
        })
}

/// Choose a machine and slot deterministically using both slot occupancy and
/// fresh host CPU/memory/GPU pressure telemetry.
///
/// Hosts whose fresh telemetry exceeds any ceiling in `policy`, or whose
/// telemetry fails validation, are refused fail-closed. When no host has fresh
/// telemetry and `policy.require_fresh_pressure` is `false`, placement reduces
/// to slot utilization with deterministic tie-breaking.
#[must_use]
pub fn place_with_policy(
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kind_preferences: &[AgentKind],
    now_ms: u64,
    policy: &PressurePolicy,
) -> Option<Placement> {
    if policy.validate().is_err() {
        return None;
    }
    let any_fresh = occupancy
        .pressure
        .values()
        .any(|reading| reading.is_fresh(now_ms, policy.stale_after_ms));
    inventory
        .machines
        .iter()
        .filter_map(|machine| {
            let (score, total_agents, kind, slot) = score_machine(
                machine,
                occupancy,
                kind_preferences,
                now_ms,
                policy,
                any_fresh,
            )?;
            Some((score, total_agents, machine.label.as_str(), kind, slot))
        })
        .min_by(|left, right| (left.0, left.1, left.2).cmp(&(right.0, right.1, right.2)))
        .map(|(_, _, machine, kind, slot)| Placement {
            machine: machine.to_owned(),
            kind,
            slot,
        })
}

/// Decide whether a queued reservation pinned to `current_machine` should be
/// automatically moved to a healthier host for `repository`.
///
/// Mandatory rebalance triggers when `current_machine` is draining,
/// unavailable, has no free slot, or exceeds a hard resource ceiling.
/// Proactive rebalance triggers only when a peer improves the composite score
/// by at least `policy.rebalance_margin` (hysteresis).
#[must_use]
#[allow(clippy::too_many_arguments)]
pub fn evaluate_queued_rebalance(
    current_machine: &str,
    repository: &str,
    inventory: &HerdrInventory,
    occupancy: &Occupancy,
    kind_preferences: &[AgentKind],
    draining_machines: &BTreeSet<String>,
    now_ms: u64,
    policy: &PressurePolicy,
) -> Option<RebalanceDecision> {
    if policy.validate().is_err() {
        return None;
    }
    let any_fresh = occupancy
        .pressure
        .values()
        .any(|reading| reading.is_fresh(now_ms, policy.stale_after_ms));

    let current_entry = inventory
        .machines
        .iter()
        .find(|machine| machine.label == current_machine);

    let (mandatory_reason, current_score) = if draining_machines.contains(current_machine) {
        (Some(RebalanceReason::Draining), None)
    } else if let Some(machine) = current_entry {
        match occupancy.machines.get(current_machine) {
            Some(MachineLoad::Available(counts)) => {
                if let Some(pressure) = occupancy.pressure.get(current_machine) {
                    if pressure.validate().is_err()
                        || (pressure.is_fresh(now_ms, policy.stale_after_ms)
                            && pressure.exceeds_ceiling(policy))
                    {
                        (Some(RebalanceReason::Overloaded), None)
                    } else if first_free_slot(machine, counts, kind_preferences).is_none() {
                        (Some(RebalanceReason::NoFreeSlot), None)
                    } else {
                        let score = score_machine(
                            machine,
                            occupancy,
                            kind_preferences,
                            now_ms,
                            policy,
                            any_fresh,
                        )
                        .map(|(score, _, _, _)| score);
                        (None, score)
                    }
                } else if first_free_slot(machine, counts, kind_preferences).is_none() {
                    (Some(RebalanceReason::NoFreeSlot), None)
                } else {
                    let score = score_machine(
                        machine,
                        occupancy,
                        kind_preferences,
                        now_ms,
                        policy,
                        any_fresh,
                    )
                    .map(|(score, _, _, _)| score);
                    (None, score)
                }
            }
            _ => (Some(RebalanceReason::Unavailable), None),
        }
    } else {
        (Some(RebalanceReason::Unavailable), None)
    };

    let best_peer = inventory
        .machines
        .iter()
        .filter(|machine| {
            machine.label != current_machine
                && !draining_machines.contains(machine.label.as_str())
                && machine.checkout(repository).is_some()
        })
        .filter_map(|machine| {
            let (score, total_agents, kind, slot) = score_machine(
                machine,
                occupancy,
                kind_preferences,
                now_ms,
                policy,
                any_fresh,
            )?;
            Some((score, total_agents, machine.label.as_str(), kind, slot))
        })
        .min_by(|left, right| (left.0, left.1, left.2).cmp(&(right.0, right.1, right.2)))?;

    let (peer_score, _, peer_label, peer_kind, peer_slot) = best_peer;

    let reason = if let Some(reason) = mandatory_reason {
        reason
    } else {
        let current = current_score?;
        if peer_score.saturating_add(policy.rebalance_margin) <= current {
            RebalanceReason::BetterHeadroom
        } else {
            return None;
        }
    };

    Some(RebalanceDecision {
        from: current_machine.to_owned(),
        to: peer_label.to_owned(),
        kind: peer_kind,
        slot: peer_slot,
        reason,
        from_score: current_score,
        to_score: peer_score,
    })
}

/// Parse Linux `/proc/loadavg`, `/proc/meminfo`, logical CPU count, and
/// optional `nvidia-smi --query-gpu=utilization.gpu,memory.used,memory.total --format=csv,noheader,nounits`
/// output into a validated [`HostPressure`].
///
/// # Errors
/// Returns a diagnostic if any required field is missing, zero, or out of bounds.
pub fn parse_linux_proc_pressure(
    loadavg: &str,
    meminfo: &str,
    logical_cpus: u32,
    nvidia_smi_csv: Option<&str>,
    observed_at_ms: u64,
) -> Result<HostPressure, String> {
    if logical_cpus == 0 {
        return Err("logical_cpus must be greater than zero".to_owned());
    }
    let first_load = loadavg
        .split_whitespace()
        .next()
        .ok_or_else(|| "missing 1-minute load average".to_owned())?;
    let load_milli = parse_decimal_millis(first_load)?;
    let cpu_raw = load_milli / u64::from(logical_cpus);
    let cpu_permille = u16::try_from(cpu_raw.min(u64::from(MAX_PRESSURE_PERMILLE)))
        .unwrap_or(MAX_PRESSURE_PERMILLE);

    let mut mem_total_kb: Option<u64> = None;
    let mut mem_available_kb: Option<u64> = None;
    for line in meminfo.lines() {
        let mut parts = line.split_whitespace();
        match (parts.next(), parts.next()) {
            (Some("MemTotal:"), Some(val)) => {
                mem_total_kb = Some(
                    val.parse::<u64>()
                        .map_err(|_| "invalid MemTotal value".to_owned())?,
                );
            }
            (Some("MemAvailable:"), Some(val)) => {
                mem_available_kb = Some(
                    val.parse::<u64>()
                        .map_err(|_| "invalid MemAvailable value".to_owned())?,
                );
            }
            _ => {}
        }
    }
    let total = mem_total_kb.ok_or_else(|| "missing MemTotal in meminfo".to_owned())?;
    let available = mem_available_kb.ok_or_else(|| "missing MemAvailable in meminfo".to_owned())?;
    if total == 0 {
        return Err("MemTotal must be greater than zero".to_owned());
    }
    if available > total {
        return Err("MemAvailable exceeds MemTotal".to_owned());
    }
    let used = total.saturating_sub(available);
    let mem_raw = used
        .saturating_mul(u64::from(MAX_PRESSURE_PERMILLE))
        .checked_div(total)
        .unwrap_or(u64::from(MAX_PRESSURE_PERMILLE));
    let memory_permille = u16::try_from(mem_raw.min(u64::from(MAX_PRESSURE_PERMILLE)))
        .unwrap_or(MAX_PRESSURE_PERMILLE);

    let gpu_permille = match nvidia_smi_csv {
        Some(csv) if !csv.trim().is_empty() => {
            let mut max_gpu: Option<u16> = None;
            for line in csv.lines().map(str::trim).filter(|line| !line.is_empty()) {
                let cols: Vec<&str> = line.split(',').map(str::trim).collect();
                let [util_col, used_col, total_col, ..] = cols.as_slice() else {
                    return Err("malformed nvidia-smi CSV row".to_owned());
                };
                let util_pct = util_col
                    .parse::<u16>()
                    .map_err(|_| "invalid GPU utilization percentage".to_owned())?;
                if util_pct > 100 {
                    return Err("GPU utilization exceeds 100 percent".to_owned());
                }
                let vram_used = used_col
                    .parse::<u64>()
                    .map_err(|_| "invalid GPU memory used".to_owned())?;
                let vram_total = total_col
                    .parse::<u64>()
                    .map_err(|_| "invalid GPU memory total".to_owned())?;
                if vram_total == 0 || vram_used > vram_total {
                    return Err("invalid GPU memory bounds".to_owned());
                }
                let util_permille = util_pct.saturating_mul(10);
                let vram_permille = u16::try_from(
                    vram_used.saturating_mul(u64::from(MAX_PRESSURE_PERMILLE)) / vram_total,
                )
                .unwrap_or(MAX_PRESSURE_PERMILLE);
                let row_max = util_permille.max(vram_permille);
                max_gpu = Some(max_gpu.map_or(row_max, |prev| prev.max(row_max)));
            }
            max_gpu
        }
        _ => None,
    };

    let pressure = HostPressure {
        cpu_permille,
        memory_permille,
        gpu_permille,
        observed_at_ms,
        compute_offer: None,
    };
    pressure.validate().map_err(|reason| reason.to_owned())?;
    Ok(pressure)
}

fn parse_decimal_millis(raw: &str) -> Result<u64, String> {
    if raw.is_empty() || raw.starts_with('-') {
        return Err("invalid negative or empty load average".to_owned());
    }
    let mut parts = raw.split('.');
    let whole_str = parts
        .next()
        .ok_or_else(|| "invalid load average".to_owned())?;
    let frac_str = parts.next();
    if parts.next().is_some() {
        return Err("invalid load average format".to_owned());
    }
    let whole = whole_str
        .parse::<u64>()
        .map_err(|_| "invalid load average integer part".to_owned())?;
    let frac_milli = match frac_str {
        None | Some("") => 0_u64,
        Some(frac) => {
            if !frac.bytes().all(|byte| byte.is_ascii_digit()) {
                return Err("invalid load average fractional part".to_owned());
            }
            let mut scaled = 0_u64;
            let mut mult = 100_u64;
            for byte in frac.bytes().take(3) {
                scaled = scaled.saturating_add(u64::from(byte - b'0') * mult);
                mult /= 10;
            }
            scaled
        }
    };
    Ok(whole.saturating_mul(1_000).saturating_add(frac_milli))
}

fn first_free_slot(
    machine: &HerdrMachine,
    counts: &KindCounts,
    kind_preferences: &[AgentKind],
) -> Option<(AgentKind, u32)> {
    let used = |kind: AgentKind| counts.get(&kind).copied().unwrap_or(0);
    kind_preferences
        .iter()
        .map(|kind| (*kind, used(*kind)))
        .find(|(kind, used)| *used < machine.slots(*kind))
}

fn total_agent_count(counts: &KindCounts) -> u32 {
    counts
        .values()
        .fold(0_u32, |sum, count| sum.saturating_add(*count))
}

fn score_machine(
    machine: &HerdrMachine,
    occupancy: &Occupancy,
    kind_preferences: &[AgentKind],
    now_ms: u64,
    policy: &PressurePolicy,
    any_fresh: bool,
) -> Option<(u32, u32, AgentKind, u32)> {
    let Some(MachineLoad::Available(counts)) = occupancy.machines.get(&machine.label) else {
        return None;
    };
    let (kind, slot) = first_free_slot(machine, counts, kind_preferences)?;
    let pressure_score = match occupancy.pressure.get(&machine.label) {
        Some(reading) => {
            if reading.validate().is_err() {
                return None;
            }
            if reading.is_fresh(now_ms, policy.stale_after_ms) {
                if reading.exceeds_ceiling(policy) {
                    return None;
                }
                reading.composite_score_permille()
            } else if policy.require_fresh_pressure {
                return None;
            } else if any_fresh {
                UNOBSERVED_PRESSURE_FALLBACK_PERMILLE
            } else {
                0
            }
        }
        None => {
            if policy.require_fresh_pressure {
                return None;
            }
            if any_fresh {
                UNOBSERVED_PRESSURE_FALLBACK_PERMILLE
            } else {
                0
            }
        }
    };
    let total_agents = total_agent_count(counts);
    let total_slots = machine
        .agents
        .iter()
        .map(|entry| entry.slots)
        .fold(0_u32, u32::saturating_add)
        .max(1);
    let slot_permille = total_agents.saturating_mul(u32::from(MAX_PRESSURE_PERMILLE)) / total_slots;
    let score = slot_permille.saturating_add(pressure_score);
    Some((score, total_agents, kind, slot))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::client::{AgentStatus, FailureClass};
    use crate::inventory::{AgentSlots, HerdrEnvironment, HerdrMachine, INVENTORY_SCHEMA};

    fn machine(label: &str, agents: &[(AgentKind, u32)]) -> HerdrMachine {
        HerdrMachine {
            label: label.to_owned(),
            herdr_machine: Some(label.to_owned()),
            ssh_target: Some(format!("brittonr@{label}")),
            worktree_root: "/home/kiln/worktrees".to_owned(),
            repositories: BTreeMap::new(),
            agents: agents
                .iter()
                .map(|(kind, slots)| AgentSlots {
                    kind: *kind,
                    slots: *slots,
                    args: Vec::new(),
                })
                .collect(),
        }
    }

    fn inventory(machines: Vec<HerdrMachine>) -> HerdrInventory {
        HerdrInventory {
            schema: INVENTORY_SCHEMA.to_owned(),
            executable: PathBuf::from("/bin/herdr"),
            backend: None,
            session: "kiln".to_owned(),
            environment: HerdrEnvironment {
                home: "/home/kiln".to_owned(),
                path: "/bin".to_owned(),
                xdg_runtime_dir: None,
                xdg_config_home: None,
                ssh_auth_sock: None,
            },
            timeout_ms: 1_000,
            start_timeout_ms: 1_000,
            max_output_bytes: 4_096,
            machines,
        }
    }

    fn available(entries: &[(&str, &[(AgentKind, u32)])]) -> Occupancy {
        Occupancy {
            machines: entries
                .iter()
                .map(|(label, counts)| {
                    (
                        (*label).to_owned(),
                        MachineLoad::Available(counts.iter().copied().collect()),
                    )
                })
                .collect(),
            pressure: BTreeMap::new(),
        }
    }

    fn agent(name: Option<&str>, kind: Option<&str>) -> HerdrAgent {
        HerdrAgent {
            name: name.map(str::to_owned),
            kind: kind.map(str::to_owned),
            status: AgentStatus::Idle,
            pane_id: "w1:p1".to_owned(),
            workspace_id: "w1".to_owned(),
        }
    }

    #[test]
    // r[verify kiln.fleet.transport]
    fn least_loaded_machine_wins_and_ties_break_by_label() {
        let inventory = inventory(vec![
            machine("aspen3", &[(AgentKind::Omp, 2)]),
            machine("aspen1", &[(AgentKind::Omp, 2), (AgentKind::Codex, 1)]),
            machine("aspen2", &[(AgentKind::Omp, 2)]),
        ]);
        let tie = available(&[("aspen1", &[]), ("aspen2", &[]), ("aspen3", &[])]);
        assert_eq!(
            place(&inventory, &tie, &[AgentKind::Omp]),
            Some(Placement {
                machine: "aspen1".to_owned(),
                kind: AgentKind::Omp,
                slot: 0,
            })
        );
        let loaded = available(&[
            ("aspen1", &[(AgentKind::Codex, 1)]),
            ("aspen2", &[(AgentKind::Omp, 1)]),
            ("aspen3", &[]),
        ]);
        assert_eq!(
            place(&inventory, &loaded, &[AgentKind::Omp]).map(|placement| placement.machine),
            Some("aspen3".to_owned())
        );
        let busy = available(&[
            ("aspen1", &[(AgentKind::Omp, 1)]),
            ("aspen2", &[(AgentKind::Omp, 1)]),
            ("aspen3", &[(AgentKind::Omp, 2)]),
        ]);
        assert_eq!(
            place(&inventory, &busy, &[AgentKind::Omp]),
            Some(Placement {
                machine: "aspen1".to_owned(),
                kind: AgentKind::Omp,
                slot: 1,
            })
        );
    }

    #[test]
    // r[verify kiln.fleet.transport]
    fn preferences_choose_the_kind_on_the_chosen_machine() {
        let inventory = inventory(vec![machine(
            "aspen1",
            &[(AgentKind::Omp, 1), (AgentKind::Claude, 1)],
        )]);
        let full_omp = available(&[("aspen1", &[(AgentKind::Omp, 1)])]);
        assert_eq!(
            place(&inventory, &full_omp, &[AgentKind::Omp, AgentKind::Claude]),
            Some(Placement {
                machine: "aspen1".to_owned(),
                kind: AgentKind::Claude,
                slot: 0,
            })
        );
        let empty = available(&[("aspen1", &[])]);
        assert_eq!(
            place(&inventory, &empty, &[AgentKind::Claude, AgentKind::Omp])
                .map(|placement| placement.kind),
            Some(AgentKind::Claude)
        );
    }

    #[test]
    // r[verify kiln.fleet.transport]
    fn no_placement_without_free_observed_slots() {
        let inventory = inventory(vec![
            machine("aspen1", &[(AgentKind::Omp, 1)]),
            machine("aspen2", &[(AgentKind::Omp, 1)]),
        ]);
        let full = available(&[
            ("aspen1", &[(AgentKind::Omp, 1)]),
            ("aspen2", &[(AgentKind::Omp, 1)]),
        ]);
        assert_eq!(place(&inventory, &full, &[AgentKind::Omp]), None);

        let empty = available(&[("aspen1", &[]), ("aspen2", &[])]);
        assert_eq!(place(&inventory, &empty, &[AgentKind::Codex]), None);
        assert_eq!(place(&inventory, &empty, &[]), None);

        let mut unreachable = available(&[("aspen2", &[(AgentKind::Omp, 1)])]);
        unreachable.machines.insert(
            "aspen1".to_owned(),
            MachineLoad::Unavailable(HerdrFailure {
                class: FailureClass::Unavailable,
                code: Some("server_not_running".to_owned()),
                detail: "no herdr server".to_owned(),
            }),
        );
        assert_eq!(place(&inventory, &unreachable, &[AgentKind::Omp]), None);
        assert_eq!(
            place(&inventory, &Occupancy::default(), &[AgentKind::Omp]),
            None
        );
    }

    #[test]
    fn occupancy_counts_only_kiln_agents_of_admitted_kinds() {
        let counts = count_occupancy(&[
            agent(Some("kiln-0123456789ab"), Some("omp")),
            agent(Some("kiln-ba9876543210"), Some("omp")),
            agent(Some("kiln-aaaaaaaaaaaa"), Some("codex")),
            agent(Some("reviewer"), Some("omp")),
            agent(None, Some("claude")),
            agent(Some("kiln-bbbbbbbbbbbb"), Some("gemini")),
            agent(Some("kiln-cccccccccccc"), None),
        ]);
        assert_eq!(
            counts,
            KindCounts::from([(AgentKind::Omp, 2), (AgentKind::Codex, 1)])
        );
    }

    #[test]
    fn agent_names_follow_herdr_grammar() {
        let attempt = ContentId::from_blake3_hex("0123456789ABCDEF".repeat(4))
            .unwrap_or_else(|_| unreachable!());
        assert_eq!(agent_name(&attempt).as_deref(), Ok("kiln-0123456789ab"));
        assert!(valid_agent_name("kiln-0123456789ab"));
        assert!(valid_agent_name("a"));
        assert!(!valid_agent_name(""));
        assert!(!valid_agent_name("Kiln-x"));
        assert!(!valid_agent_name("1kiln"));
        assert!(!valid_agent_name("kiln x"));
        assert!(!valid_agent_name(&"k".repeat(MAX_AGENT_NAME_BYTES + 1)));
        assert!(kiln_agent_name("kiln-x"));
        assert!(!kiln_agent_name("reviewer"));
    }

    fn machine_with_repo(label: &str, repo: &str, agents: &[(AgentKind, u32)]) -> HerdrMachine {
        let mut m = machine(label, agents);
        m.repositories
            .insert(repo.to_owned(), format!("/srv/repos/{repo}"));
        m
    }

    fn pressure(cpu: u16, mem: u16, gpu: Option<u16>, observed_at_ms: u64) -> HostPressure {
        HostPressure {
            cpu_permille: cpu,
            memory_permille: mem,
            gpu_permille: gpu,
            observed_at_ms,
            compute_offer: None,
        }
    }

    #[test]
    fn parse_linux_proc_pressure_valid_and_negative_inputs() {
        let meminfo = "MemTotal:       65536000 kB\nMemFree:         8000000 kB\nMemAvailable:   49152000 kB\n";
        let gpu_csv = "20, 4096, 24576\n75, 18432, 24576\n";
        assert_eq!(
            parse_linux_proc_pressure(
                "4.00 3.50 3.10 2/400 1234",
                meminfo,
                16,
                Some(gpu_csv),
                10_000,
            ),
            Ok(pressure(250, 250, Some(750), 10_000))
        );
        assert_eq!(
            parse_linux_proc_pressure("32.00 1.0 1.0", meminfo, 16, None, 10_000),
            Ok(pressure(1_000, 250, None, 10_000))
        );

        // Negative cases
        assert!(parse_linux_proc_pressure("1.00", meminfo, 0, None, 10_000).is_err());
        assert!(parse_linux_proc_pressure("-1.00", meminfo, 4, None, 10_000).is_err());
        assert!(parse_linux_proc_pressure("1.2.3", meminfo, 4, None, 10_000).is_err());
        assert!(
            parse_linux_proc_pressure(
                "1.00",
                "MemTotal: 0 kB\nMemAvailable: 0 kB\n",
                4,
                None,
                10_000
            )
            .is_err()
        );
        assert!(
            parse_linux_proc_pressure(
                "1.00",
                "MemTotal: 100 kB\nMemAvailable: 200 kB\n",
                4,
                None,
                10_000,
            )
            .is_err()
        );
        assert!(
            parse_linux_proc_pressure("1.00", meminfo, 4, Some("105, 100, 1000"), 10_000).is_err()
        );
        assert!(
            parse_linux_proc_pressure("1.00", meminfo, 4, Some("50, 2000, 1000"), 10_000).is_err()
        );
        assert!(parse_linux_proc_pressure("1.00", meminfo, 4, Some("malformed"), 10_000).is_err());
    }

    #[test]
    fn place_with_policy_prefers_cooler_host_and_refuses_saturated_or_malformed() {
        let inv = inventory(vec![
            machine("aspen1", &[(AgentKind::Omp, 2)]),
            machine("aspen2", &[(AgentKind::Omp, 2)]),
            machine("aspen3", &[(AgentKind::Omp, 2)]),
        ]);
        let policy = PressurePolicy::default();
        let now = 100_000;

        // Equal slots (0 agents each): aspen1 has higher CPU/RAM, aspen2 is cool -> aspen2 wins.
        let mut occ = available(&[("aspen1", &[]), ("aspen2", &[]), ("aspen3", &[])]);
        occ.pressure
            .insert("aspen1".to_owned(), pressure(700, 600, None, now));
        occ.pressure
            .insert("aspen2".to_owned(), pressure(150, 200, Some(100), now));
        occ.pressure
            .insert("aspen3".to_owned(), pressure(500, 500, None, now));
        assert_eq!(
            place_with_policy(&inv, &occ, &[AgentKind::Omp], now, &policy).map(|p| p.machine),
            Some("aspen2".to_owned())
        );

        // aspen1 has 0 agents but exceeds CPU ceiling (970 > 950); aspen2 has 1 agent & cool -> aspen2 wins.
        let mut occ_ceil = available(&[
            ("aspen1", &[]),
            ("aspen2", &[(AgentKind::Omp, 1)]),
            ("aspen3", &[(AgentKind::Omp, 2)]),
        ]);
        occ_ceil
            .pressure
            .insert("aspen1".to_owned(), pressure(970, 400, None, now));
        occ_ceil
            .pressure
            .insert("aspen2".to_owned(), pressure(200, 200, None, now));
        assert_eq!(
            place_with_policy(&inv, &occ_ceil, &[AgentKind::Omp], now, &policy).map(|p| p.machine),
            Some("aspen2".to_owned())
        );

        // GPU ceiling saturation on aspen2 (980 > 950) leaves no valid host -> fail closed (None).
        occ_ceil
            .pressure
            .insert("aspen2".to_owned(), pressure(200, 200, Some(980), now));
        assert_eq!(
            place_with_policy(&inv, &occ_ceil, &[AgentKind::Omp], now, &policy),
            None
        );

        // Malformed pressure (> 1000) is refused fail-closed even when slots are free.
        let mut malformed = available(&[("aspen1", &[])]);
        malformed
            .pressure
            .insert("aspen1".to_owned(), pressure(1_050, 100, None, now));
        assert_eq!(
            place_with_policy(&inv, &malformed, &[AgentKind::Omp], now, &policy),
            None
        );

        // Stale pressure is rejected when require_fresh_pressure is true.
        let mut stale = available(&[("aspen1", &[])]);
        stale.pressure.insert(
            "aspen1".to_owned(),
            pressure(100, 100, None, now - DEFAULT_PRESSURE_TTL_MS - 1),
        );
        let strict = PressurePolicy {
            require_fresh_pressure: true,
            ..PressurePolicy::default()
        };
        assert_eq!(
            place_with_policy(&inv, &stale, &[AgentKind::Omp], now, &strict),
            None
        );
        assert_eq!(
            place_with_policy(&inv, &stale, &[AgentKind::Omp], now, &policy).map(|p| p.machine),
            Some("aspen1".to_owned())
        );
    }

    #[test]
    fn evaluate_queued_rebalance_handles_draining_overloaded_and_hysteresis() {
        let repo = "onixresearch/kiln";
        let inv = inventory(vec![
            machine_with_repo("aspen1", repo, &[(AgentKind::Omp, 2)]),
            machine_with_repo("aspen2", repo, &[(AgentKind::Omp, 2)]),
            machine("aspen3", &[(AgentKind::Omp, 2)]), // no repo checkout -> ineligible
        ]);
        let policy = PressurePolicy::default();
        let now = 200_000;

        // 1. Draining current host triggers mandatory rebalance to aspen2 (never aspen3).
        let mut occ = available(&[("aspen1", &[]), ("aspen2", &[]), ("aspen3", &[])]);
        let draining = BTreeSet::from(["aspen1".to_owned()]);
        let decision = evaluate_queued_rebalance(
            "aspen1",
            repo,
            &inv,
            &occ,
            &[AgentKind::Omp],
            &draining,
            now,
            &policy,
        );
        assert_eq!(
            decision.map(|d| (d.to, d.reason)),
            Some(("aspen2".to_owned(), RebalanceReason::Draining))
        );

        // 2. Overloaded current host triggers mandatory rebalance.
        occ.pressure
            .insert("aspen1".to_owned(), pressure(980, 500, None, now));
        occ.pressure
            .insert("aspen2".to_owned(), pressure(250, 250, None, now));
        let decision = evaluate_queued_rebalance(
            "aspen1",
            repo,
            &inv,
            &occ,
            &[AgentKind::Omp],
            &BTreeSet::new(),
            now,
            &policy,
        );
        assert_eq!(
            decision.map(|d| (d.to, d.reason)),
            Some(("aspen2".to_owned(), RebalanceReason::Overloaded))
        );

        // 3. Hysteresis: small score difference (< 150 margin) does NOT thrash.
        occ.pressure
            .insert("aspen1".to_owned(), pressure(300, 300, None, now));
        occ.pressure
            .insert("aspen2".to_owned(), pressure(250, 250, None, now));
        assert_eq!(
            evaluate_queued_rebalance(
                "aspen1",
                repo,
                &inv,
                &occ,
                &[AgentKind::Omp],
                &BTreeSet::new(),
                now,
                &policy,
            ),
            None
        );

        // 4. Large score difference (>= 150 margin) triggers proactive BetterHeadroom rebalance.
        occ.pressure
            .insert("aspen1".to_owned(), pressure(700, 700, None, now));
        occ.pressure
            .insert("aspen2".to_owned(), pressure(150, 150, None, now));
        let decision = evaluate_queued_rebalance(
            "aspen1",
            repo,
            &inv,
            &occ,
            &[AgentKind::Omp],
            &BTreeSet::new(),
            now,
            &policy,
        );
        assert_eq!(
            decision.map(|d| (d.to, d.reason)),
            Some(("aspen2".to_owned(), RebalanceReason::BetterHeadroom))
        );
    }
}
