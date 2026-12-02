//! Pure `no_std + alloc` fleet cockpit snapshot models, JSON parsers, and filter predicates.
//!
//! Shared across `kiln-ui-core`, `kiln cockpit` (`kiln-cli`), and WASM/web shells so
//! `/v1/{machines,claims,work,machines/*/windows}` parsing and filtering live in one place.

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// Maximum JSON nesting depth accepted by the bounded `no_std` parser.
pub const MAX_JSON_DEPTH: usize = 64;
/// Divisor converting permille (`0..=1000`) telemetry into whole percentages.
pub const PERMILLE_DIVISOR: u64 = 10;
/// Upper bound applied when clamping percentage telemetry.
pub const MAX_PRESSURE_PCT: u64 = 100;
/// Herdr sidebar attention rank for a blocked pane (highest urgency).
pub const HERDR_ATTENTION_RANK_BLOCKED: u8 = 0;
/// Herdr sidebar attention rank for an actively working pane.
pub const HERDR_ATTENTION_RANK_WORKING: u8 = 1;
/// Herdr sidebar attention rank for a finished/unseen idle pane.
pub const HERDR_ATTENTION_RANK_DONE: u8 = 2;
/// Herdr sidebar attention rank for a seen idle pane.
pub const HERDR_ATTENTION_RANK_IDLE: u8 = 3;
/// Herdr sidebar attention rank for an unknown or shell pane (lowest urgency).
pub const HERDR_ATTENTION_RANK_SHELL: u8 = 4;

/// Active section / view inside the Kiln Steering Cockpit.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CockpitSection {
    Machines,
    Claims,
    Work,
    Panes,
    Egglog,
}

impl CockpitSection {
    /// Canonical lowercase CLI/wire identifier for this section.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Claims => "claims",
            Self::Work => "work",
            Self::Panes => "panes",
            Self::Egglog => "egglog",
        }
    }

    /// Parse a CLI or query view name into a [`CockpitSection`].
    ///
    /// # Errors
    /// Returns a diagnostic describing the expected section names if `raw` is unknown.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "machines" => Ok(Self::Machines),
            "claims" => Ok(Self::Claims),
            "work" => Ok(Self::Work),
            "panes" => Ok(Self::Panes),
            "egglog" => Ok(Self::Egglog),
            other => Err(format!(
                "unknown view '{other}' (expected machines, claims, work, panes, or egglog)"
            )),
        }
    }

    /// Advance to the next section in tab order.
    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Machines => Self::Claims,
            Self::Claims => Self::Work,
            Self::Work => Self::Panes,
            Self::Panes => Self::Egglog,
            Self::Egglog => Self::Machines,
        }
    }
}

/// Normalized machine telemetry row parsed from `/v1/machines` or `/api/fleet/machines`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct MachineSnapshot {
    pub name: String,
    pub health: String,
    pub draining: bool,
    pub cpu_pct: Option<u64>,
    pub mem_pct: Option<u64>,
    pub gpu_pct: Option<u64>,
    pub overloaded: bool,
    /// Optional drift state (`in_sync`, `drifted`, `degraded`, `unknown`).
    #[serde(default)]
    pub drift_state: Option<String>,
    /// Optional pause reason when explicitly paused.
    #[serde(default)]
    pub pause_reason: Option<String>,
    /// Number of active static taints on this machine.
    #[serde(default)]
    pub taint_count: usize,
}

impl MachineSnapshot {
    /// Returns `true` when `filter` matches this machine's name, health, or drift state.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        matches_filter(&self.name, filter)
            || matches_filter(&self.health, filter)
            || self
                .drift_state
                .as_deref()
                .is_some_and(|drift| matches_filter(drift, filter))
    }
}

/// Normalized attempt finalizer row parsed from `/v1/finalizers` or `/v1/snapshot`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FinalizerSnapshot {
    pub attempt: String,
    pub phase: String,
    pub pending_count: usize,
    pub stuck_key: Option<String>,
    pub last_error: Option<String>,
}

/// One typed watch delta frame parsed from `/v1/watch`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WatchDelta {
    pub rv: u64,
    pub kind: String,
    pub resource: String,
    pub key: String,
}

/// Parsed response from `/v1/watch?since=<rv>`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WatchBatch {
    pub head_rv: u64,
    pub events: Vec<WatchDelta>,
    pub resync_required: bool,
}

/// Normalized lease/claim row parsed from `/v1/claims` or `/api/fleet/claims`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ClaimSnapshot {
    pub identity: String,
    pub scope: String,
    pub holder: String,
    pub fence: u64,
    pub purpose: String,
    #[serde(default)]
    pub expires_ms: Option<u64>,
    #[serde(default)]
    pub state: Option<String>,
}

impl ClaimSnapshot {
    /// Returns `true` when `filter` matches this claim's scope, holder, or purpose.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        matches_filter(&self.scope, filter)
            || matches_filter(&self.holder, filter)
            || matches_filter(&self.purpose, filter)
    }
}

/// Normalized queue work item parsed from `/v1/work` or `/api/fleet/work`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkSnapshot {
    pub repository: String,
    pub title: String,
    pub priority: u64,
    pub blocked: bool,
    pub interactive: bool,
    #[serde(default)]
    pub exhausted: bool,
    #[serde(default)]
    pub attempt_count: u32,
    #[serde(default)]
    pub dispatch_target: String,
    #[serde(default)]
    pub deferral_reason: Option<String>,
    #[serde(default)]
    pub permitted_paths: Vec<String>,
    #[serde(default)]
    pub source_kind: String,
}

impl WorkSnapshot {
    /// Returns `true` when `filter` matches this work item's repository, title,
    /// dispatch target, source kind, or deferral reason.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        matches_filter(&self.repository, filter)
            || matches_filter(&self.title, filter)
            || matches_filter(&self.dispatch_target, filter)
            || matches_filter(&self.source_kind, filter)
            || self
                .deferral_reason
                .as_deref()
                .is_some_and(|reason| matches_filter(reason, filter))
    }
}

/// Normalized Herdr terminal pane row parsed from `/v1/machines/<host>/windows`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PaneSnapshot {
    pub machine: String,
    pub pane_id: String,
    pub title: String,
    pub command: String,
    #[serde(default)]
    pub workspace_id: Option<String>,
    #[serde(default)]
    pub tab_id: Option<String>,
    #[serde(default)]
    pub agent_status: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub pane_label: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub seen: Option<bool>,
    #[serde(default)]
    pub terminal_title_stripped: Option<String>,
    #[serde(default)]
    pub scroll_offset_from_bottom: Option<u32>,
    #[serde(default)]
    pub scroll_max_offset: Option<u32>,
    #[serde(default)]
    pub viewport_rows: Option<u16>,
}

/// Map Herdr pane status (`blocked`/`working`/`done`/`idle`/`unknown`) and
/// optional `seen` flag to Herdr's canonical `(dot, label)` status pair.
#[must_use]
pub fn herdr_state_dot_and_label(
    agent_status: Option<&str>,
    seen: Option<bool>,
) -> (&'static str, &'static str) {
    let Some(status) = agent_status.map(str::trim) else {
        return ("·", "idle");
    };
    if status.eq_ignore_ascii_case("blocked") {
        ("●", "blocked")
    } else if status.eq_ignore_ascii_case("working") {
        ("●", "working")
    } else if status.eq_ignore_ascii_case("done") {
        ("●", "done")
    } else if status.eq_ignore_ascii_case("idle") {
        if seen == Some(false) {
            ("●", "done")
        } else {
            ("○", "idle")
        }
    } else {
        ("·", "idle")
    }
}

/// Map Herdr pane status and optional `seen` flag to ascending attention rank
/// (`blocked -> working -> done -> idle -> shell`).
#[must_use]
pub fn herdr_attention_rank(agent_status: Option<&str>, seen: Option<bool>) -> u8 {
    let Some(status) = agent_status.map(str::trim) else {
        return HERDR_ATTENTION_RANK_SHELL;
    };
    if status.eq_ignore_ascii_case("blocked") {
        HERDR_ATTENTION_RANK_BLOCKED
    } else if status.eq_ignore_ascii_case("working") {
        HERDR_ATTENTION_RANK_WORKING
    } else if status.eq_ignore_ascii_case("done") {
        HERDR_ATTENTION_RANK_DONE
    } else if status.eq_ignore_ascii_case("idle") {
        if seen == Some(false) {
            HERDR_ATTENTION_RANK_DONE
        } else {
            HERDR_ATTENTION_RANK_IDLE
        }
    } else {
        HERDR_ATTENTION_RANK_SHELL
    }
}

impl PaneSnapshot {
    /// Returns `true` when `filter` matches this pane's host, identifiers,
    /// title, command, status, agent, label, cwd, or stripped terminal title.
    #[must_use]
    pub fn matches(&self, filter: &str) -> bool {
        matches_filter(&self.machine, filter)
            || matches_filter(&self.pane_id, filter)
            || matches_filter(&self.title, filter)
            || matches_filter(&self.command, filter)
            || self
                .workspace_id
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .tab_id
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .agent_status
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .agent
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .pane_label
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .cwd
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
            || self
                .terminal_title_stripped
                .as_deref()
                .is_some_and(|v| matches_filter(v, filter))
    }

    /// Herdr canonical `(dot, label)` status indicator for this pane.
    #[must_use]
    pub fn herdr_state_dot_and_label(&self) -> (&'static str, &'static str) {
        herdr_state_dot_and_label(self.agent_status.as_deref(), self.seen)
    }

    /// Herdr attention sort rank (`blocked -> working -> done -> idle -> shell`).
    #[must_use]
    pub fn herdr_attention_rank(&self) -> u8 {
        herdr_attention_rank(self.agent_status.as_deref(), self.seen)
    }
}

/// Combined fleet snapshot displayed by the Steering Cockpit.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct CockpitSnapshot {
    pub machines: Vec<MachineSnapshot>,
    pub claims: Vec<ClaimSnapshot>,
    pub work: Vec<WorkSnapshot>,
    pub panes: Vec<PaneSnapshot>,
    pub dispatch_state: String,
    pub error: Option<String>,
    pub observed_at_ms: u64,
    #[serde(default)]
    pub head_rv: u64,
    #[serde(default)]
    pub finalizers: Vec<FinalizerSnapshot>,
    #[serde(default)]
    pub work_ready_unclaimed: u32,
    #[serde(default)]
    pub work_total_ranked: u32,
    #[serde(default)]
    pub work_truncated: bool,
}

impl CockpitSnapshot {
    /// Return machines matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_machines(&self, filter: &str) -> Vec<&MachineSnapshot> {
        self.machines.iter().filter(|m| m.matches(filter)).collect()
    }

    /// Return claims matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_claims(&self, filter: &str) -> Vec<&ClaimSnapshot> {
        self.claims.iter().filter(|c| c.matches(filter)).collect()
    }

    /// Return work items matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_work(&self, filter: &str) -> Vec<&WorkSnapshot> {
        self.work.iter().filter(|w| w.matches(filter)).collect()
    }

    /// Return panes matching `filter` (case-insensitive ASCII substring).
    #[must_use]
    pub fn filtered_panes(&self, filter: &str) -> Vec<&PaneSnapshot> {
        self.panes.iter().filter(|p| p.matches(filter)).collect()
    }
}

/// Case-insensitive ASCII substring filter predicate (empty filter matches everything).
#[must_use]
pub fn matches_filter(haystack: &str, filter: &str) -> bool {
    if filter.is_empty() {
        return true;
    }
    let needle = filter.as_bytes();
    let hay = haystack.as_bytes();
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

fn clamp_permille_pct(pressure: Option<&JsonValue>, key: &str) -> Option<u64> {
    pressure
        .and_then(|p| p.get(key))
        .and_then(JsonValue::as_u64)
        .map(|v| (v / PERMILLE_DIVISOR).min(MAX_PRESSURE_PCT))
}

fn parse_machines_from_value(value: &JsonValue) -> Vec<MachineSnapshot> {
    let Some(rows) = value.get("machines").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|m| m.as_object().is_some())
        .map(|m| {
            let name = m
                .get("machine")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let health = m
                .get("health")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let draining = m
                .get("draining")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let pressure = m.get("pressure").filter(|p| p.as_object().is_some());
            let cpu_pct = clamp_permille_pct(pressure, "cpu_permille");
            let mem_pct = clamp_permille_pct(pressure, "memory_permille");
            let gpu_pct = clamp_permille_pct(pressure, "gpu_permille");
            let overloaded = pressure
                .and_then(|p| p.get("overloaded"))
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let drift_state = m
                .get("drift")
                .and_then(|d| d.get("state"))
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let pause_reason = m
                .get("pause")
                .and_then(|c| c.get("Paused"))
                .and_then(|c| c.get("reason"))
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let taint_count = m
                .get("taints")
                .and_then(JsonValue::as_array)
                .map_or(0, |arr| arr.len());
            MachineSnapshot {
                name,
                health,
                draining,
                cpu_pct,
                mem_pct,
                gpu_pct,
                overloaded,
                drift_state,
                pause_reason,
                taint_count,
            }
        })
        .collect()
}

/// Parse `/v1/machines` or `/api/fleet/machines` JSON into typed [`MachineSnapshot`]s.
#[must_use]
pub fn parse_machines_json(raw: &str) -> Vec<MachineSnapshot> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    parse_machines_from_value(&value)
}

fn parse_finalizers_from_value(value: &JsonValue) -> Vec<FinalizerSnapshot> {
    let Some(map) = value.get("finalizers").and_then(JsonValue::as_object) else {
        return Vec::new();
    };
    map.iter()
        .filter_map(|(attempt, state)| {
            let phase_obj = state.get("phase")?;
            let phase = phase_obj
                .get("phase")
                .and_then(JsonValue::as_str)
                .unwrap_or("unknown")
                .to_string();
            let pending_count = state
                .get("pending")
                .and_then(JsonValue::as_array)
                .map_or(0, |arr| arr.len());
            let stuck_key = phase_obj
                .get("stuck_key")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let last_error = phase_obj
                .get("last_error")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            Some(FinalizerSnapshot {
                attempt: attempt.clone(),
                phase,
                pending_count,
                stuck_key,
                last_error,
            })
        })
        .collect()
}

/// Parse `/v1/finalizers` JSON into typed [`FinalizerSnapshot`] rows.
#[must_use]
pub fn parse_finalizers_json(raw: &str) -> Vec<FinalizerSnapshot> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    parse_finalizers_from_value(&value)
}

/// Parse `/v1/watch?since=<rv>` JSON (including `410` `resync_required` payloads).
#[must_use]
pub fn parse_watch_json(raw: &str) -> Option<WatchBatch> {
    let value = parse_json(raw).ok()?;
    if value.get("code").and_then(JsonValue::as_str) == Some("resync_required") {
        let head_rv = value
            .get("current_head_rv")
            .and_then(JsonValue::as_u64)
            .unwrap_or(0);
        return Some(WatchBatch {
            head_rv,
            events: Vec::new(),
            resync_required: true,
        });
    }
    let head_rv = value.get("head_rv").and_then(JsonValue::as_u64)?;
    let events = value
        .get("events")
        .and_then(JsonValue::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|e| {
                    Some(WatchDelta {
                        rv: e.get("rv").and_then(JsonValue::as_u64)?,
                        kind: e.get("kind").and_then(JsonValue::as_str)?.to_string(),
                        resource: e.get("resource").and_then(JsonValue::as_str)?.to_string(),
                        key: e.get("key").and_then(JsonValue::as_str)?.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(WatchBatch {
        head_rv,
        events,
        resync_required: false,
    })
}

/// Parse a unified `/v1/snapshot` response into a complete [`CockpitSnapshot`] in one pass.
#[must_use]
pub fn parse_unified_snapshot_json(raw: &str, observed_at_ms: u64) -> Option<CockpitSnapshot> {
    let value = parse_json(raw).ok()?;
    let machines_val = value.get("machines")?;
    let mut machines = parse_machines_from_value(machines_val);
    // Enrich drift state from top-level `drift` map if not already inline on each machine.
    if let Some(drift_map) = value.get("drift").and_then(JsonValue::as_object) {
        for machine in &mut machines {
            if machine.drift_state.is_none()
                && let Some(entry) = drift_map.get(&machine.name)
                && let Some(state) = entry
                    .get("drift")
                    .and_then(|d| d.get("state"))
                    .and_then(JsonValue::as_str)
            {
                machine.drift_state = Some(state.to_string());
            }
        }
    }
    let claims = value
        .get("claims")
        .map(parse_claims_from_value)
        .unwrap_or_default();
    let work_val = value.get("work");
    let work = work_val.map(parse_work_from_value).unwrap_or_default();
    let (work_ready_unclaimed, work_total_ranked, work_truncated) =
        work_val.map_or((0, 0, false), parse_work_summary_from_value);
    let finalizers = parse_finalizers_from_value(&value);
    let head_rv = value
        .get("head_rv")
        .and_then(JsonValue::as_u64)
        .unwrap_or(0);
    Some(CockpitSnapshot {
        machines,
        claims,
        work,
        panes: Vec::new(),
        dispatch_state: "running".to_string(),
        error: None,
        observed_at_ms,
        head_rv,
        finalizers,
        work_ready_unclaimed,
        work_total_ranked,
        work_truncated,
    })
}

fn parse_claims_from_value(value: &JsonValue) -> Vec<ClaimSnapshot> {
    let Some(rows) = value.get("claims").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|c| c.as_object().is_some())
        .map(|c| {
            let identity = c
                .get("identity")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let scope = c
                .pointer("/scope/target/repository")
                .or_else(|| c.pointer("/scope/target/machine"))
                .and_then(JsonValue::as_str)
                .unwrap_or("scope")
                .to_string();
            let tool = c
                .pointer("/holder/tool")
                .and_then(JsonValue::as_str)
                .unwrap_or("agent");
            let host = c
                .pointer("/holder/host")
                .and_then(JsonValue::as_str)
                .unwrap_or("host");
            let fence = c.get("fence").and_then(JsonValue::as_u64).unwrap_or(0);
            let purpose = c
                .get("purpose")
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let expires_ms = c.get("expires_ms").and_then(JsonValue::as_u64);
            let state = match c.get("state") {
                Some(JsonValue::Str(s)) => Some(s.clone()),
                Some(JsonValue::Object(map)) => map.keys().next().cloned(),
                _ => None,
            };
            ClaimSnapshot {
                identity,
                scope,
                holder: format!("{tool}@{host}"),
                fence,
                purpose,
                expires_ms,
                state,
            }
        })
        .collect()
}

/// Parse `/v1/claims` or `/api/fleet/claims` JSON into typed [`ClaimSnapshot`]s.
#[must_use]
pub fn parse_claims_json(raw: &str) -> Vec<ClaimSnapshot> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    parse_claims_from_value(&value)
}

fn parse_work_summary_from_value(value: &JsonValue) -> (u32, u32, bool) {
    let ready_unclaimed = value
        .get("ready_unclaimed")
        .and_then(JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0);
    let total_ranked = value
        .get("total_ranked")
        .and_then(JsonValue::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or_else(|| {
            value
                .get("ranked")
                .and_then(JsonValue::as_array)
                .and_then(|arr| u32::try_from(arr.len()).ok())
                .unwrap_or(0)
        });
    let truncated = value
        .get("truncated")
        .and_then(JsonValue::as_bool)
        .unwrap_or(false);
    (ready_unclaimed, total_ranked, truncated)
}

/// Parse `/v1/work` summary counts `(ready_unclaimed, total_ranked, truncated)`.
#[must_use]
pub fn parse_work_summary_json(raw: &str) -> (u32, u32, bool) {
    let Ok(value) = parse_json(raw) else {
        return (0, 0, false);
    };
    parse_work_summary_from_value(&value)
}

fn parse_work_from_value(value: &JsonValue) -> Vec<WorkSnapshot> {
    let mut out = Vec::new();
    for (key, blocked) in [("ranked", false), ("blocked", true)] {
        if let Some(rows) = value.get(key).and_then(JsonValue::as_array) {
            for w in rows {
                if w.as_object().is_none() {
                    continue;
                }
                let repository = w
                    .get("repository")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("repo")
                    .to_string();
                let title = w
                    .get("title")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("(untitled)")
                    .to_string();
                let priority = w.get("priority").and_then(JsonValue::as_u64).unwrap_or(0);
                let interactive = w
                    .get("interactive")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let exhausted = w
                    .get("exhausted")
                    .and_then(JsonValue::as_bool)
                    .unwrap_or(false);
                let attempt_count = w
                    .get("attempt_count")
                    .and_then(JsonValue::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0);
                let dispatch_target = w
                    .get("dispatch_target")
                    .and_then(JsonValue::as_str)
                    .unwrap_or("")
                    .to_string();
                let deferral_reason = w
                    .get("deferral_reason")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string);
                let permitted_paths = w
                    .get("permitted_paths")
                    .and_then(JsonValue::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(JsonValue::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                let source_kind = w
                    .get("source_kind")
                    .and_then(JsonValue::as_str)
                    .map(ToString::to_string)
                    .or_else(|| {
                        w.get("sources")
                            .and_then(JsonValue::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(|src| src.get("kind"))
                            .and_then(JsonValue::as_str)
                            .map(ToString::to_string)
                    })
                    .unwrap_or_default();
                out.push(WorkSnapshot {
                    repository,
                    title,
                    priority,
                    blocked,
                    interactive,
                    exhausted,
                    attempt_count,
                    dispatch_target,
                    deferral_reason,
                    permitted_paths,
                    source_kind,
                });
            }
        }
    }
    out
}

/// Parse `/v1/work` or `/api/fleet/work` JSON into typed [`WorkSnapshot`]s.
#[must_use]
pub fn parse_work_json(raw: &str) -> Vec<WorkSnapshot> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    parse_work_from_value(&value)
}

/// Parse `/v1/machines/<host>/windows` JSON into typed [`PaneSnapshot`]s.
#[must_use]
pub fn parse_windows_json(machine: &str, raw: &str) -> Vec<PaneSnapshot> {
    let Ok(value) = parse_json(raw) else {
        return Vec::new();
    };
    let Some(rows) = value.get("windows").and_then(JsonValue::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .filter(|w| w.as_object().is_some())
        .map(|w| {
            let pane_id = w
                .get("pane_id")
                .or_else(|| w.get("id"))
                .and_then(JsonValue::as_str)
                .unwrap_or("pane")
                .to_string();
            let workspace_id = w
                .get("workspace_id")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let tab_id = w
                .get("tab_id")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let agent_status = w
                .get("agent_status")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let agent = w
                .get("agent")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let pane_label = w
                .get("pane_label")
                .or_else(|| w.get("label"))
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let cwd = w
                .get("cwd")
                .or_else(|| w.get("foreground_cwd"))
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let focused = w
                .get("focused")
                .and_then(JsonValue::as_bool)
                .unwrap_or(false);
            let seen = w.get("seen").and_then(JsonValue::as_bool);
            let terminal_title_stripped = w
                .get("terminal_title_stripped")
                .and_then(JsonValue::as_str)
                .map(ToString::to_string);
            let scroll = w.get("scroll").filter(|s| s.as_object().is_some());
            let scroll_offset_from_bottom = scroll
                .and_then(|s| s.get("offset_from_bottom"))
                .or_else(|| w.get("scroll_offset_from_bottom"))
                .and_then(JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let scroll_max_offset = scroll
                .and_then(|s| s.get("max_offset_from_bottom"))
                .or_else(|| w.get("scroll_max_offset"))
                .and_then(JsonValue::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let viewport_rows = scroll
                .and_then(|s| s.get("viewport_rows"))
                .or_else(|| w.get("viewport_rows"))
                .and_then(JsonValue::as_u64)
                .and_then(|n| u16::try_from(n).ok());
            let title = w
                .get("title")
                .or_else(|| w.get("name"))
                .or_else(|| w.get("terminal_title_stripped"))
                .or_else(|| w.get("pane_label"))
                .or_else(|| w.get("label"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            let command = w
                .get("command")
                .or_else(|| w.get("current_command"))
                .or_else(|| w.get("agent"))
                .and_then(JsonValue::as_str)
                .unwrap_or("")
                .to_string();
            PaneSnapshot {
                machine: machine.to_string(),
                pane_id,
                title,
                command,
                workspace_id,
                tab_id,
                agent_status,
                agent,
                pane_label,
                cwd,
                focused,
                seen,
                terminal_title_stripped,
                scroll_offset_from_bottom,
                scroll_max_offset,
                viewport_rows,
            }
        })
        .collect()
}

/// Parse `/v1/dispatch/status` or `/api/fleet/dispatch/status` JSON `state` field.
#[must_use]
pub fn parse_dispatch_state_json(raw: &str) -> Option<String> {
    parse_json(raw).ok().and_then(|v| {
        v.get("state")
            .and_then(JsonValue::as_str)
            .map(ToString::to_string)
    })
}

#[derive(Debug)]
pub(crate) enum JsonValue {
    Null,
    Bool(bool),
    U64(u64),
    OtherNumber,
    Str(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    pub(crate) fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            _ => None,
        }
    }

    pub(crate) fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            _ => None,
        }
    }

    pub(crate) fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub(crate) fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub(crate) fn as_u64(&self) -> Option<u64> {
        match self {
            Self::U64(n) => Some(*n),
            _ => None,
        }
    }

    pub(crate) fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object().and_then(|map| map.get(key))
    }

    pub(crate) fn pointer(&self, path: &str) -> Option<&JsonValue> {
        let rest = path.strip_prefix('/')?;
        let mut cursor = self;
        for segment in rest.split('/') {
            cursor = cursor.get(segment)?;
        }
        Some(cursor)
    }
}

pub(crate) fn parse_json(raw: &str) -> Result<JsonValue, ()> {
    let mut parser = JsonParser {
        bytes: raw.as_bytes(),
        pos: 0,
    };
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.peek().is_some() {
        return Err(());
    }
    Ok(value)
}

struct JsonParser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonParser<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos = self.pos.saturating_add(1);
        Some(b)
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos = self.pos.saturating_add(1);
            } else {
                break;
            }
        }
    }

    fn expect_literal(&mut self, lit: &[u8]) -> Result<(), ()> {
        for &expected in lit {
            if self.bump() != Some(expected) {
                return Err(());
            }
        }
        Ok(())
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ()> {
        if depth >= MAX_JSON_DEPTH {
            return Err(());
        }
        self.skip_ws();
        match self.peek().ok_or(())? {
            b'n' => {
                self.expect_literal(b"null")?;
                Ok(JsonValue::Null)
            }
            b't' => {
                self.expect_literal(b"true")?;
                Ok(JsonValue::Bool(true))
            }
            b'f' => {
                self.expect_literal(b"false")?;
                Ok(JsonValue::Bool(false))
            }
            b'"' => self.parse_string().map(JsonValue::Str),
            b'[' => self.parse_array(depth + 1),
            b'{' => self.parse_object(depth + 1),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(()),
        }
    }

    fn parse_string(&mut self) -> Result<String, ()> {
        if self.bump() != Some(b'"') {
            return Err(());
        }
        let mut out = String::new();
        loop {
            let b = self.peek().ok_or(())?;
            if b == b'"' {
                self.pos = self.pos.saturating_add(1);
                return Ok(out);
            }
            if b == b'\\' {
                self.pos = self.pos.saturating_add(1);
                let esc = self.bump().ok_or(())?;
                match esc {
                    b'"' => out.push('"'),
                    b'\\' => out.push('\\'),
                    b'/' => out.push('/'),
                    b'b' => out.push('\x08'),
                    b'f' => out.push('\x0C'),
                    b'n' => out.push('\n'),
                    b'r' => out.push('\r'),
                    b't' => out.push('\t'),
                    b'u' => {
                        let code = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&code) {
                            if self.bump() != Some(b'\\') || self.bump() != Some(b'u') {
                                return Err(());
                            }
                            let low = self.parse_hex4()?;
                            if !(0xDC00..=0xDFFF).contains(&low) {
                                return Err(());
                            }
                            let combined = 0x10000
                                + ((u32::from(code) - 0xD800) << 10)
                                + (u32::from(low) - 0xDC00);
                            let ch = char::from_u32(combined).ok_or(())?;
                            out.push(ch);
                        } else if (0xDC00..=0xDFFF).contains(&code) {
                            return Err(());
                        } else {
                            let ch = char::from_u32(u32::from(code)).ok_or(())?;
                            out.push(ch);
                        }
                    }
                    _ => return Err(()),
                }
                continue;
            }
            if b < 0x20 {
                return Err(());
            }
            if b < 0x80 {
                self.pos = self.pos.saturating_add(1);
                out.push(b as char);
            } else {
                let tail = self.bytes.get(self.pos..).ok_or(())?;
                let s = core::str::from_utf8(tail).map_err(|_| ())?;
                let ch = s.chars().next().ok_or(())?;
                self.pos = self.pos.saturating_add(ch.len_utf8());
                out.push(ch);
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, ()> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self.bump().ok_or(())?;
            let nibble = match b {
                b'0'..=b'9' => u16::from(b - b'0'),
                b'a'..=b'f' => u16::from(b - b'a' + 10),
                b'A'..=b'F' => u16::from(b - b'A' + 10),
                _ => return Err(()),
            };
            val = (val << 4) | nibble;
        }
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, ()> {
        let start = self.pos;
        let mut is_nonneg_int = true;
        if self.peek() == Some(b'-') {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
        }
        match self.peek() {
            Some(b'0') => {
                self.pos = self.pos.saturating_add(1);
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    return Err(());
                }
            }
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos = self.pos.saturating_add(1);
                }
            }
            _ => return Err(()),
        }
        if self.peek() == Some(b'.') {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos = self.pos.saturating_add(1);
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            is_nonneg_int = false;
            self.pos = self.pos.saturating_add(1);
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos = self.pos.saturating_add(1);
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(());
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos = self.pos.saturating_add(1);
            }
        }
        if !is_nonneg_int {
            return Ok(JsonValue::OtherNumber);
        }
        let slice = self.bytes.get(start..self.pos).ok_or(())?;
        let text = core::str::from_utf8(slice).map_err(|_| ())?;
        Ok(match text.parse::<u64>() {
            Ok(n) => JsonValue::U64(n),
            Err(_) => JsonValue::OtherNumber,
        })
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, ()> {
        if self.bump() != Some(b'[') {
            return Err(());
        }
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump().ok_or(())? {
                b',' => continue,
                b']' => return Ok(JsonValue::Array(items)),
                _ => return Err(()),
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ()> {
        if self.bump() != Some(b'{') {
            return Err(());
        }
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(());
            }
            let val = self.parse_value(depth)?;
            map.insert(key, val);
            self.skip_ws();
            match self.bump().ok_or(())? {
                b',' => continue,
                b'}' => return Ok(JsonValue::Object(map)),
                _ => return Err(()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn parses_valid_machines_and_clamps_permille_pressure() {
        let payload = r#"{
            "machines": [
                {
                    "machine": "aspen3",
                    "health": "available",
                    "draining": false,
                    "pressure": {
                        "cpu_permille": 825,
                        "memory_permille": 1450,
                        "gpu_permille": 1000,
                        "overloaded": true
                    }
                },
                {
                    "machine": "britton-desktop",
                    "health": "degraded",
                    "draining": true,
                    "pressure": {
                        "cpu_permille": -50,
                        "memory_permille": "bad"
                    }
                }
            ]
        }"#;
        let parsed = parse_machines_json(payload);
        assert_eq!(
            parsed,
            vec![
                MachineSnapshot {
                    name: "aspen3".into(),
                    health: "available".into(),
                    draining: false,
                    cpu_pct: Some(82),
                    mem_pct: Some(100),
                    gpu_pct: Some(100),
                    overloaded: true,
                    drift_state: None,
                    pause_reason: None,
                    taint_count: 0,
                },
                MachineSnapshot {
                    name: "britton-desktop".into(),
                    health: "degraded".into(),
                    draining: true,
                    cpu_pct: None,
                    mem_pct: None,
                    gpu_pct: None,
                    overloaded: false,
                    drift_state: None,
                    pause_reason: None,
                    taint_count: 0,
                },
            ]
        );
    }

    #[test]
    fn parses_claims_work_windows_and_dispatch_state() {
        let claims_json = r#"{
            "claims": [
                {
                    "identity": "abc123",
                    "scope": { "target": { "repository": "onixresearch/kiln" } },
                    "holder": { "tool": "antigravity", "host": "aspen3" },
                    "fence": 1279,
                    "purpose": "Eliminate \"Vein\" seams"
                },
                {
                    "scope": { "target": { "machine": "aspen1" } }
                }
            ]
        }"#;
        let claims = parse_claims_json(claims_json);
        assert_eq!(claims.len(), 2);
        assert_eq!(
            claims.first(),
            Some(&ClaimSnapshot {
                identity: "abc123".into(),
                scope: "onixresearch/kiln".into(),
                holder: "antigravity@aspen3".into(),
                fence: 1279,
                purpose: "Eliminate \"Vein\" seams".into(),
                expires_ms: None,
                state: None,
            })
        );
        assert_eq!(
            claims.get(1),
            Some(&ClaimSnapshot {
                identity: String::new(),
                scope: "aspen1".into(),
                holder: "agent@host".into(),
                fence: 0,
                purpose: String::new(),
                expires_ms: None,
                state: None,
            })
        );

        let work_json = r#"{
            "ranked": [{ "repository": "kiln", "title": "Fix gate", "priority": 2, "interactive": true }],
            "blocked": [{ "title": "Waiting on lease" }]
        }"#;
        let work = parse_work_json(work_json);
        assert_eq!(
            work,
            vec![
                WorkSnapshot {
                    repository: "kiln".into(),
                    title: "Fix gate".into(),
                    priority: 2,
                    blocked: false,
                    interactive: true,
                    ..WorkSnapshot::default()
                },
                WorkSnapshot {
                    repository: "repo".into(),
                    title: "Waiting on lease".into(),
                    priority: 0,
                    blocked: true,
                    interactive: false,
                    ..WorkSnapshot::default()
                },
            ]
        );

        let windows_json = r#"{
            "windows": [
                { "pane_id": "%4", "title": "kiln-ui", "command": "cargo" },
                { "id": "%9", "name": "shell", "current_command": "zsh" }
            ]
        }"#;
        let panes = parse_windows_json("aspen3", windows_json);
        assert_eq!(
            panes,
            vec![
                PaneSnapshot {
                    machine: "aspen3".into(),
                    pane_id: "%4".into(),
                    title: "kiln-ui".into(),
                    command: "cargo".into(),
                    ..PaneSnapshot::default()
                },
                PaneSnapshot {
                    machine: "aspen3".into(),
                    pane_id: "%9".into(),
                    title: "shell".into(),
                    command: "zsh".into(),
                    ..PaneSnapshot::default()
                },
            ]
        );

        assert_eq!(
            parse_dispatch_state_json(r#"{"state":"running"}"#),
            Some("running".to_string())
        );
    }

    #[test]
    fn rejects_malformed_json_and_handles_missing_fields_safely() {
        assert!(parse_machines_json("{not valid json").is_empty());
        assert!(parse_machines_json(r#"{"machines":"wrong-type"}"#).is_empty());
        assert!(parse_machines_json(r#"{"machines":[123,null]} trailing"#).is_empty());
        assert!(parse_claims_json("[]").is_empty());
        assert!(parse_work_json("{}").is_empty());
        assert!(parse_windows_json("aspen3", r#"{"windows":[null]}"#).is_empty());
        assert_eq!(parse_dispatch_state_json(r#"{"state":42}"#), None);

        // Missing fields fall back to safe defaults without panicking.
        let defaulted = parse_machines_json(r#"{"machines":[{}]}"#);
        assert_eq!(
            defaulted,
            vec![MachineSnapshot {
                name: "unknown".into(),
                health: "unknown".into(),
                draining: false,
                cpu_pct: None,
                mem_pct: None,
                gpu_pct: None,
                overloaded: false,
                drift_state: None,
                pause_reason: None,
                taint_count: 0,
            }]
        );
    }

    #[test]
    fn case_insensitive_filtering_and_sections_behave_deterministically() {
        assert!(matches_filter("Aspen3-Compute", ""));
        assert!(matches_filter("Aspen3-Compute", "aspen3"));
        assert!(matches_filter("aspen3-compute", "ASPEN3"));
        assert!(!matches_filter("aspen", "aspen3-compute"));
        assert!(!matches_filter("leviathan", "aspen"));

        let snap = CockpitSnapshot {
            machines: vec![MachineSnapshot {
                name: "Aspen3".into(),
                health: "Available".into(),
                ..MachineSnapshot::default()
            }],
            claims: vec![ClaimSnapshot {
                scope: "OnixResearch/kiln".into(),
                holder: "Antigravity@Aspen3".into(),
                purpose: "UI Unify".into(),
                ..ClaimSnapshot::default()
            }],
            work: vec![WorkSnapshot {
                repository: "OnixResearch/kiln".into(),
                title: "Hoist Identity".into(),
                ..WorkSnapshot::default()
            }],
            panes: vec![PaneSnapshot {
                machine: "Aspen3".into(),
                pane_id: "%1".into(),
                title: "Build".into(),
                command: "cargo".into(),
                ..PaneSnapshot::default()
            }],
            dispatch_state: "running".into(),
            error: None,
            observed_at_ms: 100,
            head_rv: 0,
            finalizers: Vec::new(),
            ..CockpitSnapshot::default()
        };

        assert_eq!(snap.filtered_machines("ASPEN").len(), 1);
        assert_eq!(snap.filtered_claims("unify").len(), 1);
        assert_eq!(snap.filtered_work("hoist").len(), 1);
        assert_eq!(snap.filtered_panes("CARGO").len(), 1);
        assert!(snap.filtered_machines("missing").is_empty());

        assert_eq!(
            CockpitSection::parse("machines"),
            Ok(CockpitSection::Machines)
        );
        assert_eq!(CockpitSection::Machines.next(), CockpitSection::Claims);
        assert_eq!(CockpitSection::Egglog.next(), CockpitSection::Machines);
        assert!(CockpitSection::parse("invalid").is_err());
    }

    #[test]
    fn parses_unified_snapshot_drift_pause_finalizers_and_watch_batches() {
        let unified = r#"{
            "head_rv": 17,
            "machines": {
                "machines": [{
                    "machine": "aspen3",
                    "health": "available",
                    "draining": true,
                    "pause": { "Paused": { "reason": "deploy", "since_ms": 1, "drain_deadline_ms": 2 } },
                    "taints": [{ "key": "gpu", "value": "rocm", "effect": "NoSchedule" }]
                }]
            },
            "drift": {
                "aspen3": { "drift": { "state": "drifted" } }
            },
            "claims": { "claims": [] },
            "work": { "ranked": [], "blocked": [] },
            "finalizers": {
                "attempt-1": {
                    "phase": { "phase": "finalizer_stuck", "stuck_key": "worktree_pruned", "last_error": "dirty tree" },
                    "pending": ["worktree_pruned"]
                }
            }
        }"#;
        let snap = parse_unified_snapshot_json(unified, 555)
            .unwrap_or_else(|| unreachable!("unified snapshot should parse"));
        assert_eq!(snap.head_rv, 17);
        assert_eq!(snap.machines.len(), 1);
        let m = snap.machines.first().unwrap_or_else(|| unreachable!());
        assert_eq!(m.drift_state.as_deref(), Some("drifted"));
        assert_eq!(m.pause_reason.as_deref(), Some("deploy"));
        assert_eq!(m.taint_count, 1);
        assert!(m.matches("DRIFT"));
        assert_eq!(snap.finalizers.len(), 1);
        let fin = snap.finalizers.first().unwrap_or_else(|| unreachable!());
        assert_eq!(fin.phase, "finalizer_stuck");
        assert_eq!(fin.stuck_key.as_deref(), Some("worktree_pruned"));

        let watch_ok = r#"{"head_rv":18,"events":[{"rv":18,"kind":"modified","resource":"machine_drift","key":"aspen3"}]}"#;
        let batch = parse_watch_json(watch_ok).unwrap_or_else(|| unreachable!());
        assert!(!batch.resync_required);
        assert_eq!(batch.head_rv, 18);
        assert_eq!(batch.events.len(), 1);

        let watch_410 = r#"{"code":"resync_required","current_head_rv":99}"#;
        let stale = parse_watch_json(watch_410).unwrap_or_else(|| unreachable!());
        assert!(stale.resync_required);
        assert_eq!(stale.head_rv, 99);
    }

    #[test]
    fn parses_rich_and_legacy_work_and_snapshot_payloads_safely() {
        // Positive: rich /v1/work payload populates all additive fields.
        let rich_work = r#"{
            "ready_unclaimed": 1,
            "total_ranked": 120,
            "total_blocked": 2,
            "truncated": true,
            "ranked": [
                {
                    "repository": "onixresearch/kiln",
                    "title": "greet-by-name",
                    "priority": 10,
                    "interactive": true,
                    "exhausted": true,
                    "attempt_count": 2,
                    "dispatch_target": "fleet",
                    "deferral_reason": "attempt budget exhausted",
                    "permitted_paths": ["src/main.rs", "tests/"],
                    "sources": [{ "kind": "cairn_task", "native_id": "greet-by-name" }]
                },
                {
                    "repository": "onixresearch/lattice",
                    "title": "background-sweep",
                    "priority": 30,
                    "interactive": false,
                    "exhausted": false,
                    "attempt_count": 0,
                    "dispatch_target": "lattice",
                    "deferral_reason": "work does not permit interactive_agent; left for Lattice",
                    "permitted_paths": ["docs/"],
                    "source_kind": "github_issue"
                }
            ],
            "blocked": []
        }"#;
        let parsed = parse_work_json(rich_work);
        assert_eq!(parsed.len(), 2);
        let first = parsed.first().unwrap_or_else(|| unreachable!());
        assert!(first.exhausted);
        assert_eq!(first.attempt_count, 2);
        assert_eq!(first.dispatch_target, "fleet");
        assert_eq!(
            first.deferral_reason.as_deref(),
            Some("attempt budget exhausted")
        );
        assert_eq!(
            first.permitted_paths,
            vec!["src/main.rs".to_string(), "tests/".to_string()]
        );
        assert_eq!(first.source_kind, "cairn_task");
        assert!(first.matches("exhausted"));
        assert!(first.matches("fleet"));
        assert!(first.matches("cairn_task"));

        let second = parsed.get(1).unwrap_or_else(|| unreachable!());
        assert!(!second.exhausted);
        assert_eq!(second.dispatch_target, "lattice");
        assert_eq!(second.source_kind, "github_issue");
        assert!(second.matches("lattice"));

        let linear_work = r#"{
            "ready_unclaimed": 1,
            "total_ranked": 1,
            "ranked": [{
                "repository": "onixresearch/kiln",
                "title": "ENG-123: Linear intake",
                "priority": 100,
                "interactive": true,
                "sources": [{ "kind": "linear_issue", "native_id": "ENG-123" }]
            }],
            "blocked": []
        }"#;
        let linear_parsed = parse_work_json(linear_work);
        assert_eq!(linear_parsed.len(), 1);
        let linear_item = linear_parsed.first().unwrap_or_else(|| unreachable!());
        assert_eq!(linear_item.source_kind, "linear_issue");
        assert!(linear_item.matches("linear_issue"));

        assert_eq!(parse_work_summary_json(rich_work), (1, 120, true));

        // Positive: unified /v1/snapshot propagates work summary counters.
        let unified_rich = format!(
            r#"{{
                "head_rv": 42,
                "machines": {{ "machines": [] }},
                "claims": {{ "claims": [] }},
                "work": {rich_work}
            }}"#
        );
        let snap = parse_unified_snapshot_json(&unified_rich, 999)
            .unwrap_or_else(|| unreachable!("rich unified snapshot should parse"));
        assert_eq!(snap.work_ready_unclaimed, 1);
        assert_eq!(snap.work_total_ranked, 120);
        assert!(snap.work_truncated);
        assert_eq!(snap.work.len(), 2);

        // Positive: legacy /v1/snapshot without new fields defaults cleanly.
        let unified_legacy = r#"{
            "head_rv": 5,
            "machines": { "machines": [] },
            "claims": { "claims": [] },
            "work": {
                "ready_unclaimed": 1,
                "ranked": [{ "repository": "kiln", "title": "old-item", "priority": 5, "interactive": true }],
                "blocked": []
            }
        }"#;
        let legacy_snap = parse_unified_snapshot_json(unified_legacy, 100)
            .unwrap_or_else(|| unreachable!("legacy unified snapshot should parse"));
        assert_eq!(legacy_snap.work_ready_unclaimed, 1);
        assert_eq!(legacy_snap.work_total_ranked, 1);
        assert!(!legacy_snap.work_truncated);
        let legacy_item = legacy_snap.work.first().unwrap_or_else(|| unreachable!());
        assert!(!legacy_item.exhausted);
        assert_eq!(legacy_item.attempt_count, 0);
        assert_eq!(legacy_item.dispatch_target, "");
        assert_eq!(legacy_item.deferral_reason, None);
        assert!(legacy_item.permitted_paths.is_empty());
        assert_eq!(legacy_item.source_kind, "");

        // Negative: wrong field types fail safe to defaults without panicking or dropping valid siblings.
        let malformed_fields = r#"{
            "ready_unclaimed": "not-a-number",
            "total_ranked": -10,
            "truncated": "yes",
            "ranked": [
                {
                    "repository": "kiln",
                    "title": "bad-types",
                    "priority": 1,
                    "interactive": "true",
                    "exhausted": 123,
                    "attempt_count": -5,
                    "dispatch_target": 99,
                    "deferral_reason": false,
                    "permitted_paths": ["ok", 42, null],
                    "sources": "wrong"
                }
            ]
        }"#;
        assert_eq!(parse_work_summary_json(malformed_fields), (0, 1, false));
        let bad_parsed = parse_work_json(malformed_fields);
        assert_eq!(bad_parsed.len(), 1);
        let item = bad_parsed.first().unwrap_or_else(|| unreachable!());
        assert!(!item.interactive);
        assert!(!item.exhausted);
        assert_eq!(item.attempt_count, 0);
        assert_eq!(item.dispatch_target, "");
        assert_eq!(item.deferral_reason, None);
        assert_eq!(item.permitted_paths, vec!["ok".to_string()]);
        assert_eq!(item.source_kind, "");
    }

    #[test]
    fn parses_rich_herdr_windows_and_handles_legacy_and_malformed_fields() {
        let rich = r#"{
            "machine": "aspen3",
            "windows": [
                {
                    "pane_id": "w1:p1",
                    "workspace_id": "w1",
                    "tab_id": "w1:t1",
                    "agent_status": "working",
                    "agent": "claude",
                    "pane_label": "backend",
                    "cwd": "/srv/kiln",
                    "focused": true,
                    "seen": false,
                    "terminal_title_stripped": "cargo test --offline",
                    "scroll": {
                        "offset_from_bottom": 18,
                        "max_offset_from_bottom": 300,
                        "viewport_rows": 42
                    }
                },
                {
                    "pane_id": "w2:p2",
                    "workspace_id": "w2",
                    "tab_id": "w2:t2",
                    "agent_status": "blocked",
                    "agent": "omp",
                    "label": "legacy-label-key",
                    "foreground_cwd": "/srv/herdr"
                },
                {
                    "pane_id": "w3:p3",
                    "workspace_id": 123,
                    "tab_id": false,
                    "agent_status": 99,
                    "agent": null,
                    "pane_label": [],
                    "cwd": {},
                    "focused": "yes",
                    "seen": "no",
                    "terminal_title_stripped": 42,
                    "scroll": {
                        "offset_from_bottom": 99999999999999,
                        "max_offset_from_bottom": -1,
                        "viewport_rows": 70000
                    }
                }
            ]
        }"#;
        let panes = parse_windows_json("aspen3", rich);
        assert_eq!(panes.len(), 3);

        let first = panes.first().unwrap_or_else(|| unreachable!());
        assert_eq!(first.machine, "aspen3");
        assert_eq!(first.pane_id, "w1:p1");
        assert_eq!(first.workspace_id.as_deref(), Some("w1"));
        assert_eq!(first.tab_id.as_deref(), Some("w1:t1"));
        assert_eq!(first.agent_status.as_deref(), Some("working"));
        assert_eq!(first.agent.as_deref(), Some("claude"));
        assert_eq!(first.pane_label.as_deref(), Some("backend"));
        assert_eq!(first.cwd.as_deref(), Some("/srv/kiln"));
        assert!(first.focused);
        assert_eq!(first.seen, Some(false));
        assert_eq!(
            first.terminal_title_stripped.as_deref(),
            Some("cargo test --offline")
        );
        assert_eq!(first.title, "cargo test --offline");
        assert_eq!(first.command, "claude");
        assert_eq!(first.scroll_offset_from_bottom, Some(18));
        assert_eq!(first.scroll_max_offset, Some(300));
        assert_eq!(first.viewport_rows, Some(42));
        assert!(first.matches("w1:t1"));
        assert!(first.matches("CLAUDE"));
        assert!(first.matches("WORKING"));
        assert!(first.matches("backend"));
        assert!(first.matches("/srv/kiln"));
        assert!(first.matches("cargo test"));
        assert!(!first.matches("nonexistent"));

        let second = panes.get(1).unwrap_or_else(|| unreachable!());
        assert_eq!(second.pane_label.as_deref(), Some("legacy-label-key"));
        assert_eq!(second.cwd.as_deref(), Some("/srv/herdr"));
        assert_eq!(second.title, "legacy-label-key");
        assert_eq!(second.command, "omp");
        assert!(!second.focused);
        assert_eq!(second.seen, None);

        let third = panes.get(2).unwrap_or_else(|| unreachable!());
        assert_eq!(third.pane_id, "w3:p3");
        assert_eq!(third.workspace_id, None);
        assert_eq!(third.tab_id, None);
        assert_eq!(third.agent_status, None);
        assert_eq!(third.agent, None);
        assert_eq!(third.pane_label, None);
        assert_eq!(third.cwd, None);
        assert!(!third.focused);
        assert_eq!(third.seen, None);
        assert_eq!(third.terminal_title_stripped, None);
        assert_eq!(third.scroll_offset_from_bottom, None);
        assert_eq!(third.scroll_max_offset, None);
        assert_eq!(third.viewport_rows, None);
    }

    #[test]
    fn herdr_state_indicators_and_attention_ordering_match_herdr_contract() {
        assert_eq!(
            herdr_state_dot_and_label(Some("blocked"), Some(true)),
            ("●", "blocked")
        );
        assert_eq!(
            herdr_state_dot_and_label(Some("WORKING"), None),
            ("●", "working")
        );
        assert_eq!(
            herdr_state_dot_and_label(Some("done"), Some(true)),
            ("●", "done")
        );
        assert_eq!(
            herdr_state_dot_and_label(Some("idle"), Some(false)),
            ("●", "done")
        );
        assert_eq!(
            herdr_state_dot_and_label(Some("idle"), Some(true)),
            ("○", "idle")
        );
        assert_eq!(herdr_state_dot_and_label(Some("idle"), None), ("○", "idle"));
        assert_eq!(
            herdr_state_dot_and_label(Some("unknown"), Some(false)),
            ("·", "idle")
        );
        assert_eq!(herdr_state_dot_and_label(None, None), ("·", "idle"));
        assert_eq!(
            herdr_state_dot_and_label(Some("unexpected"), None),
            ("·", "idle")
        );

        let mut rows = [
            PaneSnapshot {
                pane_id: "shell".into(),
                agent_status: Some("unknown".into()),
                ..PaneSnapshot::default()
            },
            PaneSnapshot {
                pane_id: "idle-seen".into(),
                agent_status: Some("idle".into()),
                seen: Some(true),
                ..PaneSnapshot::default()
            },
            PaneSnapshot {
                pane_id: "done-unseen".into(),
                agent_status: Some("idle".into()),
                seen: Some(false),
                ..PaneSnapshot::default()
            },
            PaneSnapshot {
                pane_id: "done-explicit".into(),
                agent_status: Some("done".into()),
                ..PaneSnapshot::default()
            },
            PaneSnapshot {
                pane_id: "working".into(),
                agent_status: Some("working".into()),
                ..PaneSnapshot::default()
            },
            PaneSnapshot {
                pane_id: "blocked".into(),
                agent_status: Some("blocked".into()),
                ..PaneSnapshot::default()
            },
        ];
        rows.sort_by_key(PaneSnapshot::herdr_attention_rank);
        let ordered: Vec<&str> = rows.iter().map(|r| r.pane_id.as_str()).collect();
        assert_eq!(
            ordered,
            vec![
                "blocked",
                "working",
                "done-unseen",
                "done-explicit",
                "idle-seen",
                "shell"
            ]
        );
        assert_eq!(
            rows.first().map(PaneSnapshot::herdr_state_dot_and_label),
            Some(("●", "blocked"))
        );
        assert_eq!(
            rows.last().map(PaneSnapshot::herdr_state_dot_and_label),
            Some(("·", "idle"))
        );
    }
}
