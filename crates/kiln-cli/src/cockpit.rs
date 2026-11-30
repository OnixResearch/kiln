//! Native terminal Steering Cockpit (`kiln cockpit`) with full support for
//! Rex's open terminal protocols:
//!
//! - **OSC 7501** (Program Status Protocol) — reports live fleet health,
//!   active workload, and per-host overload alerts to the host terminal AND
//!   parses OSC 7501 sequences emitted by coding agents inside Herdr panes.
//! - **OSC 7577** (Program Resume Protocol) — signs resume commands with
//!   `OSC7577_TOKEN` so Rex restores `kiln cockpit` at the exact `--url`,
//!   `--view`, and `--filter` after a terminal or host restart (clearing only
//!   on explicit user quit, never on `SIGHUP`/`SIGTERM`).
//!
//! Pure core state transitions and frame/protocol builders live separately from
//! the thin imperative HTTP + `crossterm` shell.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyModifiers};
use crossterm::execute;
use crossterm::style::{Color, Print, ResetColor, SetForegroundColor};
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
pub use kiln_ui_core::fleet_snapshot::{
    ClaimSnapshot as ClaimRow, CockpitSection as CockpitView, CockpitSnapshot,
    FinalizerSnapshot as FinalizerRow, MachineSnapshot as MachineRow, PaneSnapshot as PaneRow,
    WorkSnapshot as WorkRow, parse_claims_json, parse_dispatch_state_json, parse_machines_json,
    parse_unified_snapshot_json, parse_windows_json, parse_work_json,
};
use kiln_ui_core::safety::CONTROL_FRESHNESS_MS;
use kiln_ui_core::terminal_protocol::{
    BlockedKind, OSC_7577_TOKEN_ENV, ProgramResumeAction, ProgramResumeReport, ProgramState,
    ProgramStatusReport, ProgramStatusStore, extract_osc7501_sequences, sanitize_osc7501_segment,
};
use serde_json::Value;

const APP_ID: &str = "kiln-cockpit";
const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:8095";
const DEFAULT_REMOTE_URL: &str = "https://kiln.blr.dev";
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const HTTP_TIMEOUT: Duration = Duration::from_secs(3);
const CLAIM_RENEW_MINUTES: u64 = 30;
const GAUGE_WIDTH: usize = 10;
const MAX_CONDITIONS_SUMMARY: usize = 8;
const MAX_WATCH_EVENTS_PER_BATCH: usize = 512;
const SHORT_REV_CHARS: usize = 8;

pub const USAGE: &str = "\
usage: kiln cockpit [options]

Native terminal Steering Cockpit for Kiln Factory (OSC 7501 + OSC 7577).

Options:
  --url URL          Fleet or Console base URL (default: auto 127.0.0.1:8095 or https://kiln.blr.dev)
  --view VIEW        Initial view: machines | claims | work | panes | egglog (default: machines)
  --filter TEXT      Initial live filter query (restored automatically by OSC 7577)
  --once             Fetch once, print snapshot to stdout, and exit
  --no-osc           Disable OSC 7501 / OSC 7577 terminal protocol emissions
  --help, -h         Show this help

Keys (interactive):
  1-5 / Tab          Switch view (Machines, Claims, Work, Panes, Egglog)
  j / k / Up / Down  Move selection
  /                  Live filter (Enter applies, Esc clears)
  d                  Drain or undrain selected machine (inline y/n confirm)
  c                  Cordon or uncordon selected machine (inline y/n confirm)
  p                  Pause or resume fleet dispatch (inline y/n confirm)
  R / x              Renew (+30m) or release selected claim (inline y/n confirm)
  Enter              Capture selected Herdr pane & parse agent OSC 7501 status
  e / E              Run Egglog self-check (e) or repo .kiln/egglog-*.json check (E)
  r                  Refresh immediately
  ?                  Toggle command legend
  q / Ctrl-C         Quit cleanly (clears OSC 7501 + OSC 7577 records)";

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CockpitOptions {
    pub url: Option<String>,
    pub view: CockpitView,
    pub filter: String,
    pub once: bool,
    pub osc_enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ParseOutcome {
    Options(CockpitOptions),
    Help,
}

pub fn parse_options(arguments: impl Iterator<Item = String>) -> Result<ParseOutcome, String> {
    let mut url: Option<String> = None;
    let mut view = CockpitView::Machines;
    let mut filter = String::new();
    let mut once = false;
    let mut osc_enabled = true;
    let mut iter = arguments;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(ParseOutcome::Help),
            "--once" => once = true,
            "--no-osc" => osc_enabled = false,
            "--url" => {
                let value = iter
                    .next()
                    .ok_or_else(|| "--url requires a URL argument".to_owned())?;
                url = Some(value.trim_end_matches('/').to_owned());
            }
            "--view" => {
                let value = iter.next().ok_or_else(|| {
                    "--view requires machines|claims|work|panes|egglog".to_owned()
                })?;
                view = CockpitView::parse(&value)?;
            }
            "--filter" => {
                filter = iter
                    .next()
                    .ok_or_else(|| "--filter requires a text argument".to_owned())?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(ParseOutcome::Options(CockpitOptions {
        url,
        view,
        filter,
        once,
        osc_enabled,
    }))
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PendingConfirm {
    Drain {
        machine: String,
        draining: bool,
    },
    Cordon {
        machine: String,
        cordon: bool,
    },
    DispatchPause {
        pause: bool,
    },
    RenewClaim {
        identity: String,
        fence: u64,
        scope: String,
    },
    ReleaseClaim {
        identity: String,
        fence: u64,
        scope: String,
    },
}

/// One typed machine condition extracted from `/v1/snapshot` or `/v1/machines/drift`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MachineConditionSummary {
    pub kind: String,
    pub status: String,
    pub reason: String,
}

/// Per-machine drift detail and condition summary displayed in `kiln cockpit`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MachineDriftSummary {
    pub drift_state: Option<String>,
    pub detail: Option<String>,
    pub conditions: Vec<MachineConditionSummary>,
}

/// One typed watch frame parsed from `GET /v1/watch?since=<rv>`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchEventFrame {
    pub rv: u64,
    pub kind: String,
    pub resource: String,
    pub key: String,
    pub payload_json: Option<String>,
}

/// Parsed response from `GET /v1/watch?since=<rv>`, preserving `Bookmark` `rv`
/// and `410 Gone` (`resync_required`) responses.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchPollBatch {
    pub head_rv: u64,
    pub bookmark_rv: u64,
    pub events: Vec<WatchEventFrame>,
    pub resync_required: bool,
}

/// Outcome of applying a [`WatchPollBatch`] incrementally to the local cockpit snapshot.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeltaApplyOutcome {
    /// Every event (and any `Bookmark` cursor update) was applied incrementally;
    /// callers should reconnect from `cursor_rv` without a full snapshot refetch.
    Applied {
        cursor_rv: u64,
        deltas_applied: usize,
        bookmark_updated: bool,
    },
    /// Watch cursor was evicted (`410 Gone`), regressed, or an event requires a
    /// full `/v1/snapshot` reload.
    FullResyncRequired { reason: String },
}

/// Pure UI state for the native terminal cockpit.
#[derive(Clone, Debug)]
struct CockpitUiState {
    url: String,
    view: CockpitView,
    filter: String,
    editing_filter: bool,
    selected: usize,
    show_help: bool,
    pending: Option<PendingConfirm>,
    notice: Option<String>,
    egglog_summary: Option<String>,
    pane_preview: Option<String>,
    pane_osc_summary: Option<String>,
    snapshot: CockpitSnapshot,
    machine_drift: BTreeMap<String, MachineDriftSummary>,
    last_bookmark_rv: u64,
    active_alert_ids: BTreeSet<String>,
}

impl CockpitUiState {
    fn new(url: String, view: CockpitView, filter: String) -> Self {
        Self {
            url,
            view,
            filter,
            editing_filter: false,
            selected: 0,
            show_help: false,
            pending: None,
            notice: None,
            egglog_summary: None,
            pane_preview: None,
            pane_osc_summary: None,
            snapshot: CockpitSnapshot {
                dispatch_state: "connecting".to_owned(),
                ..CockpitSnapshot::default()
            },
            machine_drift: BTreeMap::new(),
            last_bookmark_rv: 0,
            active_alert_ids: BTreeSet::new(),
        }
    }

    fn filtered_machines(&self) -> Vec<&MachineRow> {
        self.snapshot.filtered_machines(&self.filter)
    }

    fn filtered_claims(&self) -> Vec<&ClaimRow> {
        self.snapshot.filtered_claims(&self.filter)
    }

    fn filtered_work(&self) -> Vec<&WorkRow> {
        self.snapshot.filtered_work(&self.filter)
    }

    fn filtered_panes(&self) -> Vec<&PaneRow> {
        self.snapshot.filtered_panes(&self.filter)
    }

    fn current_list_len(&self) -> usize {
        match self.view {
            CockpitView::Machines => self.filtered_machines().len(),
            CockpitView::Claims => self.filtered_claims().len(),
            CockpitView::Work => self.filtered_work().len(),
            CockpitView::Panes => self.filtered_panes().len(),
            CockpitView::Egglog => 0,
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.current_list_len();
        if len == 0 {
            self.selected = 0;
        } else if self.selected >= len {
            self.selected = len - 1;
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let len = self.current_list_len();
        if len == 0 {
            self.selected = 0;
            return;
        }
        let next = self.selected.saturating_add_signed(delta);
        self.selected = next.min(len - 1);
    }

    fn is_fresh(&self, now_ms: u64) -> bool {
        self.snapshot.observed_at_ms > 0
            && now_ms.saturating_sub(self.snapshot.observed_at_ms) <= CONTROL_FRESHNESS_MS
    }
}

/// Pure function rendering a bounded ASCII resource gauge (`[######----]`).
#[must_use]
pub fn render_bar_gauge(pct: u64) -> String {
    let clamped = pct.min(100);
    let filled = usize::try_from((clamped * GAUGE_WIDTH as u64 + 50) / 100)
        .unwrap_or(0)
        .min(GAUGE_WIDTH);
    let empty = GAUGE_WIDTH.saturating_sub(filled);
    format!("[{}{}]", "#".repeat(filled), "-".repeat(empty))
}

/// Pure function building the exact `argv` used in OSC 7577 Program Resume reports.
#[must_use]
pub fn build_resume_argv(program: &str, url: &str, view: CockpitView, filter: &str) -> Vec<String> {
    let mut argv = vec![
        program.to_owned(),
        "cockpit".to_owned(),
        "--url".to_owned(),
        url.to_owned(),
        "--view".to_owned(),
        view.as_str().to_owned(),
    ];
    if !filter.is_empty() {
        argv.push("--filter".to_owned());
        argv.push(filter.to_owned());
    }
    argv
}

/// Pure function deriving OSC 7501 root and per-host child status reports from
/// the latest observed fleet snapshot, clearing recovered host alerts.
#[must_use]
pub fn compute_osc7501_reports(
    snapshot: &CockpitSnapshot,
    previous_alerts: &BTreeSet<String>,
) -> (Vec<ProgramStatusReport>, BTreeSet<String>) {
    let mut reports = Vec::new();
    let mut next_alerts = BTreeSet::new();

    for m in &snapshot.machines {
        if m.overloaded {
            let seg = sanitize_osc7501_segment(&m.name);
            let id = format!("machine/{seg}");
            next_alerts.insert(id.clone());
            let cpu = m.cpu_pct.unwrap_or(0);
            let mem = m.mem_pct.unwrap_or(0);
            let progress = u8::try_from(cpu.min(100)).unwrap_or(100);
            reports.push(ProgramStatusReport {
                state: ProgramState::Blocked,
                id: Some(id),
                kind: Some(BlockedKind::Permission),
                progress: Some(progress),
                app: None,
                title: Some(m.name.clone()),
                msg: Some(format!("CPU {cpu}% · RAM {mem}% · overloaded")),
            });
        }
    }

    for stale in previous_alerts {
        if !next_alerts.contains(stale) {
            reports.push(ProgramStatusReport::clear(Some(stale)));
        }
    }

    let root = if let Some(err) = &snapshot.error {
        ProgramStatusReport::root(ProgramState::Error, APP_ID, Some(err))
    } else if !next_alerts.is_empty() {
        ProgramStatusReport {
            state: ProgramState::Blocked,
            id: None,
            kind: Some(BlockedKind::Permission),
            progress: None,
            app: Some(APP_ID.to_owned()),
            title: None,
            msg: Some(format!(
                "{} host(s) overloaded · {} claims · {} work · dispatch {}",
                next_alerts.len(),
                snapshot.claims.len(),
                snapshot.work.len(),
                snapshot.dispatch_state
            )),
        }
    } else if !snapshot.claims.is_empty() {
        ProgramStatusReport::root(
            ProgramState::Working,
            APP_ID,
            Some(&format!(
                "{} machines · {} claims · {} work · dispatch {}",
                snapshot.machines.len(),
                snapshot.claims.len(),
                snapshot.work.len(),
                snapshot.dispatch_state
            )),
        )
    } else {
        ProgramStatusReport::root(
            ProgramState::Idle,
            APP_ID,
            Some(&format!(
                "{} machines healthy · dispatch {}",
                snapshot.machines.len(),
                snapshot.dispatch_state
            )),
        )
    };
    reports.insert(0, root);
    (reports, next_alerts)
}

/// Pure function extracting and summarizing OSC 7501 status records embedded in
/// captured terminal pane text.
#[must_use]
pub fn summarize_pane_osc7501(raw_capture: &str) -> Option<String> {
    let events = extract_osc7501_sequences(raw_capture);
    if events.is_empty() {
        return None;
    }
    let mut store = ProgramStatusStore::default();
    for ev in events {
        store.apply(ev);
    }
    let active = store.active_records();
    if active.is_empty() {
        return Some("OSC 7501: cleared".to_owned());
    }
    let parts: Vec<String> = active
        .iter()
        .map(|rec| {
            let app = store.effective_app(rec.id.as_deref()).unwrap_or("agent");
            let msg = rec.msg.as_deref().unwrap_or("");
            if msg.is_empty() {
                format!("{app}:{}", rec.state.as_str())
            } else {
                format!("{app}:{} ({msg})", rec.state.as_str())
            }
        })
        .collect();
    Some(format!("OSC 7501: {}", parts.join(" | ")))
}

/// Pure Egglog local verification summary for the Egglog Verifier view (`e` key).
#[must_use]
pub fn run_local_egglog_self_check() -> String {
    let wf = kiln_adapter_egglog::check_workflow_equivalence(
        &serde_json::json!({
            "nodes": { "gate": { "kind": "test", "depends_on": ["fmt", "lint"] } }
        }),
        &serde_json::json!({
            "nodes": { "gate": { "depends_on": ["lint", "fmt", "fmt"], "kind": "test" } }
        }),
        kiln_adapter_egglog::SaturationBounds::default(),
    );
    let merge = kiln_adapter_egglog::check_json_semantic_merge(
        &serde_json::json!({ "a": 1, "b": 2 }),
        &serde_json::json!({ "a": 10, "b": 2 }),
        &serde_json::json!({ "a": 1, "b": 20 }),
        &serde_json::json!({ "a": 10, "b": 20 }),
        kiln_adapter_egglog::SaturationBounds::default(),
    );
    format!(
        "Workflow Equivalence : {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)\n\
         4-Version Merge      : {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
        wf.verdict,
        wf.rounds,
        wf.eclasses,
        wf.enodes,
        wf.proof_digest.as_str().get(..16).unwrap_or(""),
        merge.verdict,
        merge.rounds,
        merge.eclasses,
        merge.enodes,
        merge.proof_digest.as_str().get(..16).unwrap_or(""),
    )
}

/// Check `.kiln/egglog-workflow-check.json` or `.kiln/egglog-merge-quartet.json`
/// in `root` if present (`E` key).
pub fn run_repo_egglog_check(root: &Path) -> String {
    let wf_path = root.join(".kiln/egglog-workflow-check.json");
    if wf_path.is_file() {
        return match fs::read(&wf_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        {
            Some(v) => match (v.get("old"), v.get("new")) {
                (Some(old), Some(new)) => {
                    let r = kiln_adapter_egglog::check_workflow_equivalence(
                        old,
                        new,
                        kiln_adapter_egglog::SaturationBounds::default(),
                    );
                    format!(
                        "Repo .kiln/egglog-workflow-check.json:\n  Verdict: {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
                        r.verdict,
                        r.rounds,
                        r.eclasses,
                        r.enodes,
                        r.proof_digest.as_str().get(..16).unwrap_or("")
                    )
                }
                _ => {
                    "Repo .kiln/egglog-workflow-check.json missing `old` or `new` keys.".to_owned()
                }
            },
            None => "Failed to read/parse .kiln/egglog-workflow-check.json.".to_owned(),
        };
    }
    let merge_path = root.join(".kiln/egglog-merge-quartet.json");
    if merge_path.is_file() {
        return match fs::read(&merge_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        {
            Some(v) => match (
                v.get("base"),
                v.get("variant_a"),
                v.get("variant_b"),
                v.get("candidate"),
            ) {
                (Some(o), Some(a), Some(b), Some(m)) => {
                    let r = kiln_adapter_egglog::check_json_semantic_merge(
                        o,
                        a,
                        b,
                        m,
                        kiln_adapter_egglog::SaturationBounds::default(),
                    );
                    format!(
                        "Repo .kiln/egglog-merge-quartet.json:\n  Verdict: {:?} (rounds={}, eclasses={}, enodes={}, digest={}..)",
                        r.verdict,
                        r.rounds,
                        r.eclasses,
                        r.enodes,
                        r.proof_digest.as_str().get(..16).unwrap_or("")
                    )
                }
                _ => "Repo .kiln/egglog-merge-quartet.json missing quartet keys.".to_owned(),
            },
            None => "Failed to read/parse .kiln/egglog-merge-quartet.json.".to_owned(),
        };
    }
    "No .kiln/egglog-workflow-check.json or .kiln/egglog-merge-quartet.json in current directory."
        .to_owned()
}

fn clean_inline_text(raw: &str) -> String {
    raw.chars()
        .filter(|ch| !ch.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn short_rev(rev: &str) -> String {
    rev.chars()
        .filter(|ch| !ch.is_control())
        .take(SHORT_REV_CHARS)
        .collect()
}

/// Pure parser extracting per-machine drift detail and typed conditions from one
/// `/v1/snapshot` `drift.<host>` entry or `/v1/machines/drift` report entry.
#[must_use]
pub fn parse_machine_drift_entry(entry: &Value) -> Option<MachineDriftSummary> {
    if !entry.is_object() {
        return None;
    }
    let drift_obj = entry.get("drift").and_then(Value::as_object);
    let drift_state = drift_obj
        .and_then(|d| d.get("state"))
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty());

    let detail = match (drift_state.as_deref(), drift_obj) {
        (Some("in_sync"), Some(d)) => {
            let rev = d.get("rev").and_then(Value::as_str).map(short_rev);
            let generation = d.get("generation").and_then(Value::as_u64);
            match (rev, generation) {
                (Some(r), Some(g)) if !r.is_empty() => Some(format!("rev {r} gen {g}")),
                (Some(r), None) if !r.is_empty() => Some(format!("rev {r}")),
                _ => None,
            }
        }
        (Some("drifted"), Some(d)) => {
            let exp_rev = d
                .get("expected_rev")
                .and_then(Value::as_str)
                .map(short_rev)
                .filter(|s| !s.is_empty());
            let obs_rev = d
                .get("observed_rev")
                .and_then(Value::as_str)
                .map(short_rev)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "none".to_owned());
            let exp_gen = d.get("expected_generation").and_then(Value::as_u64);
            let obs_gen = d.get("observed_generation").and_then(Value::as_u64);
            match (exp_rev, obs_gen, exp_gen) {
                (Some(exp), Some(og), Some(eg)) => {
                    Some(format!("rev {obs_rev}->{exp} gen {og}/{eg}"))
                }
                (Some(exp), _, _) => Some(format!("rev {obs_rev}->{exp}")),
                (None, Some(og), Some(eg)) => Some(format!("gen {og}/{eg}")),
                _ => None,
            }
        }
        (Some("degraded" | "unknown"), Some(d)) => d
            .get("reason")
            .and_then(Value::as_str)
            .map(clean_inline_text)
            .filter(|s| !s.is_empty()),
        _ => None,
    };

    let conditions: Vec<MachineConditionSummary> = entry
        .pointer("/status/conditions")
        .and_then(Value::as_array)
        .map(|rows| {
            rows.iter()
                .take(MAX_CONDITIONS_SUMMARY)
                .filter_map(|cond| {
                    let obj = cond.as_object()?;
                    let kind = obj
                        .get("kind")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())?;
                    let status = obj
                        .get("status")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())?;
                    let reason = obj
                        .get("reason")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .unwrap_or_default();
                    Some(MachineConditionSummary {
                        kind,
                        status,
                        reason,
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    if drift_state.is_none() && detail.is_none() && conditions.is_empty() {
        return None;
    }

    Some(MachineDriftSummary {
        drift_state,
        detail,
        conditions,
    })
}

/// Pure parser extracting all per-machine drift & condition summaries from either
/// `/v1/snapshot` (`{"drift": {...}}`) or `/v1/machines/drift` (`{"machines": {...}}`).
#[must_use]
pub fn parse_drift_summaries_json(raw: &str) -> BTreeMap<String, MachineDriftSummary> {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return BTreeMap::new();
    };
    let map = value
        .get("drift")
        .and_then(Value::as_object)
        .or_else(|| value.get("machines").and_then(Value::as_object));
    let Some(entries) = map else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for (machine, entry) in entries {
        if let Some(summary) = parse_machine_drift_entry(entry) {
            out.insert(machine.clone(), summary);
        }
    }
    out
}

/// Pure formatter rendering compact single-line condition flags for a machine row
/// (e.g., `ready=T synced=F`).
#[must_use]
pub fn format_machine_conditions_compact(summary: &MachineDriftSummary) -> String {
    if summary.conditions.is_empty() {
        return String::new();
    }
    summary
        .conditions
        .iter()
        .map(|cond| {
            let short_status = match cond.status.as_str() {
                "true" => "T",
                "false" => "F",
                "unknown" => "?",
                other => other,
            };
            format!("{}={short_status}", cond.kind)
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Pure formatter rendering a human-readable machine drift and condition summary.
#[must_use]
pub fn format_machine_conditions_summary(summary: &MachineDriftSummary) -> String {
    let mut parts = Vec::new();
    if !summary.conditions.is_empty() {
        let cond_text = summary
            .conditions
            .iter()
            .map(|cond| {
                let show_reason =
                    !cond.reason.is_empty() && (cond.status != "true" || cond.kind == "degraded");
                if show_reason {
                    format!("{}={}({})", cond.kind, cond.status, cond.reason)
                } else {
                    format!("{}={}", cond.kind, cond.status)
                }
            })
            .collect::<Vec<_>>()
            .join(", ");
        parts.push(format!("cond: {cond_text}"));
    }
    if let Some(detail) = summary.detail.as_deref()
        && !detail.is_empty()
    {
        parts.push(detail.to_owned());
    }
    parts.join(" · ")
}

/// Pure parser for `GET /v1/watch?since=<rv>` JSON responses, capturing typed
/// delta frames (with `payload_json`), `Bookmark` `rv` cursors, and `410` `resync_required`.
#[must_use]
pub fn parse_watch_poll_batch(raw: &str) -> Option<WatchPollBatch> {
    let value: Value = serde_json::from_str(raw).ok()?;
    if value.get("code").and_then(Value::as_str) == Some("resync_required") {
        let head_rv = value
            .get("current_head_rv")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        return Some(WatchPollBatch {
            head_rv,
            bookmark_rv: 0,
            events: Vec::new(),
            resync_required: true,
        });
    }
    let head_rv = value.get("head_rv").and_then(Value::as_u64)?;
    let mut bookmark_rv = value
        .pointer("/bookmark/rv")
        .and_then(Value::as_u64)
        .unwrap_or(head_rv);
    let mut events = Vec::new();
    if let Some(raw_events) = value.get("events") {
        let arr = raw_events.as_array()?;
        if arr.len() > MAX_WATCH_EVENTS_PER_BATCH {
            return None;
        }
        for item in arr {
            let rv = item.get("rv").and_then(Value::as_u64)?;
            let kind = item.get("kind").and_then(Value::as_str)?.to_owned();
            let resource = item.get("resource").and_then(Value::as_str)?.to_owned();
            let key = item.get("key").and_then(Value::as_str)?.to_owned();
            let payload_json = match item.get("payload_json") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => return None,
            };
            if kind == "bookmark" || resource == "bookmark" {
                bookmark_rv = bookmark_rv.max(rv);
            }
            events.push(WatchEventFrame {
                rv,
                kind,
                resource,
                key,
                payload_json,
            });
        }
    }
    Some(WatchPollBatch {
        head_rv,
        bookmark_rv,
        events,
        resync_required: false,
    })
}

fn parse_claim_row_from_value(value: &Value, fallback_key: &str) -> Option<ClaimRow> {
    if !value.is_object() {
        return None;
    }
    let identity = value
        .get("identity")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(fallback_key)
        .to_owned();
    if identity.is_empty() {
        return None;
    }
    let scope = value
        .pointer("/scope/target/repository")
        .or_else(|| value.pointer("/scope/target/machine"))
        .and_then(Value::as_str)
        .unwrap_or("scope")
        .to_owned();
    let tool = value
        .pointer("/holder/tool")
        .and_then(Value::as_str)
        .unwrap_or("agent");
    let host = value
        .pointer("/holder/host")
        .and_then(Value::as_str)
        .unwrap_or("host");
    let fence = value.get("fence").and_then(Value::as_u64).unwrap_or(0);
    let purpose = value
        .get("purpose")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(ClaimRow {
        identity,
        scope,
        holder: format!("{tool}@{host}"),
        fence,
        purpose,
    })
}

fn parse_finalizer_row_from_value(attempt: &str, value: &Value) -> Option<FinalizerRow> {
    let phase_obj = value.get("phase")?;
    let phase = phase_obj
        .get("phase")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_owned();
    let pending_count = value
        .get("pending")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let stuck_key = phase_obj
        .get("stuck_key")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let last_error = phase_obj
        .get("last_error")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    Some(FinalizerRow {
        attempt: attempt.to_owned(),
        phase,
        pending_count,
        stuck_key,
        last_error,
    })
}

fn apply_claim_delta(snapshot: &mut CockpitSnapshot, ev: &WatchEventFrame) -> Result<(), String> {
    match ev.kind.as_str() {
        "deleted" => {
            snapshot.claims.retain(|c| c.identity != ev.key);
            Ok(())
        }
        "added" | "modified" => {
            let raw = ev
                .payload_json
                .as_deref()
                .ok_or_else(|| "claim delta missing payload_json".to_owned())?;
            let val: Value = serde_json::from_str(raw)
                .map_err(|_| "claim delta invalid payload_json".to_owned())?;
            let row = parse_claim_row_from_value(&val, &ev.key)
                .ok_or_else(|| "claim delta malformed".to_owned())?;
            if let Some(existing) = snapshot
                .claims
                .iter_mut()
                .find(|c| c.identity == row.identity)
            {
                *existing = row;
            } else {
                snapshot.claims.push(row);
            }
            Ok(())
        }
        other => Err(format!("unsupported claim watch kind '{other}'")),
    }
}

fn apply_machine_drift_delta(
    snapshot: &mut CockpitSnapshot,
    drift_map: &mut BTreeMap<String, MachineDriftSummary>,
    ev: &WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "machine_drift delta missing payload_json".to_owned())?;
    let val: Value = serde_json::from_str(raw)
        .map_err(|_| "machine_drift delta invalid payload_json".to_owned())?;
    if val.get("drift").is_none() {
        return Err(
            "machine spec changed; full resync required for drift classification".to_owned(),
        );
    }
    let summary = parse_machine_drift_entry(&val)
        .ok_or_else(|| "machine_drift delta malformed".to_owned())?;
    let machine = snapshot
        .machines
        .iter_mut()
        .find(|m| m.name == ev.key)
        .ok_or_else(|| format!("unknown machine '{}' in drift delta", ev.key))?;
    machine.drift_state.clone_from(&summary.drift_state);
    drift_map.insert(ev.key.clone(), summary);
    Ok(())
}

fn apply_machine_scheduling_delta(
    snapshot: &mut CockpitSnapshot,
    ev: &WatchEventFrame,
) -> Result<(), String> {
    let raw = ev
        .payload_json
        .as_deref()
        .ok_or_else(|| "machine_scheduling delta missing payload_json".to_owned())?;
    let val: Value = serde_json::from_str(raw)
        .map_err(|_| "machine_scheduling delta invalid payload_json".to_owned())?;
    let machine = snapshot
        .machines
        .iter_mut()
        .find(|m| m.name == ev.key)
        .ok_or_else(|| format!("unknown machine '{}' in scheduling delta", ev.key))?;
    if val.as_str() == Some("Active") {
        machine.cordon_reason = None;
        return Ok(());
    }
    if let Some(reason) = val.pointer("/Cordoned/reason").and_then(Value::as_str) {
        machine.cordon_reason = Some(clean_inline_text(reason));
        return Ok(());
    }
    if let Some(taints) = val.as_array() {
        machine.taint_count = taints.len();
        return Ok(());
    }
    Err("unrecognized machine_scheduling payload".to_owned())
}

fn apply_finalizer_delta(
    snapshot: &mut CockpitSnapshot,
    ev: &WatchEventFrame,
) -> Result<(), String> {
    match ev.kind.as_str() {
        "deleted" => {
            snapshot.finalizers.retain(|f| f.attempt != ev.key);
            Ok(())
        }
        "added" | "modified" => {
            let raw = ev
                .payload_json
                .as_deref()
                .ok_or_else(|| "finalizer delta missing payload_json".to_owned())?;
            let val: Value = serde_json::from_str(raw)
                .map_err(|_| "finalizer delta invalid payload_json".to_owned())?;
            let row = parse_finalizer_row_from_value(&ev.key, &val)
                .ok_or_else(|| "finalizer delta malformed".to_owned())?;
            if let Some(existing) = snapshot
                .finalizers
                .iter_mut()
                .find(|f| f.attempt == row.attempt)
            {
                *existing = row;
            } else {
                snapshot.finalizers.push(row);
            }
            Ok(())
        }
        other => Err(format!("unsupported finalizer watch kind '{other}'")),
    }
}

/// Pure, atomic incremental watch-delta applier for `kiln cockpit`.
///
/// Applies supported deltas (`claim`, `machine_drift`, `machine_scheduling`,
/// `finalizer`, `disruption_budget`) and advances the `Bookmark` `rv` cursor
/// without re-fetching `/v1/snapshot`. Leaves `snapshot` and `drift_map`
/// untouched and returns [`DeltaApplyOutcome::FullResyncRequired`] on `410`
/// `resync_required`, RV regression/reordering, or events requiring full resync.
#[must_use]
pub fn apply_watch_batch(
    snapshot: &mut CockpitSnapshot,
    drift_map: &mut BTreeMap<String, MachineDriftSummary>,
    last_bookmark_rv: u64,
    batch: &WatchPollBatch,
    observed_at_ms: u64,
) -> DeltaApplyOutcome {
    if batch.resync_required {
        return DeltaApplyOutcome::FullResyncRequired {
            reason: "410 resync_required".to_owned(),
        };
    }
    if batch.head_rv < last_bookmark_rv {
        return DeltaApplyOutcome::FullResyncRequired {
            reason: format!(
                "watch head_rv {} regressed below bookmark rv {}",
                batch.head_rv, last_bookmark_rv
            ),
        };
    }

    let mut next_snapshot = snapshot.clone();
    let mut next_drift = drift_map.clone();
    let mut cursor_rv = last_bookmark_rv;
    let mut deltas_applied = 0usize;
    let mut bookmark_updated = false;

    for ev in &batch.events {
        if ev.rv < cursor_rv {
            return DeltaApplyOutcome::FullResyncRequired {
                reason: format!("non-monotonic watch event rv {} < {}", ev.rv, cursor_rv),
            };
        }
        if ev.kind == "bookmark" || ev.resource == "bookmark" {
            if ev.rv > cursor_rv {
                cursor_rv = ev.rv;
                bookmark_updated = true;
            }
            continue;
        }
        let step = match ev.resource.as_str() {
            "claim" => apply_claim_delta(&mut next_snapshot, ev),
            "machine_drift" => apply_machine_drift_delta(&mut next_snapshot, &mut next_drift, ev),
            "machine_scheduling" => apply_machine_scheduling_delta(&mut next_snapshot, ev),
            "finalizer" => apply_finalizer_delta(&mut next_snapshot, ev),
            "disruption_budget" => Ok(()),
            other => Err(format!("watch resource '{other}' requires full resync")),
        };
        if let Err(reason) = step {
            return DeltaApplyOutcome::FullResyncRequired { reason };
        }
        cursor_rv = cursor_rv.max(ev.rv);
        deltas_applied = deltas_applied.saturating_add(1);
    }

    let next_bookmark_rv = cursor_rv.max(batch.bookmark_rv).max(batch.head_rv);
    if next_bookmark_rv > last_bookmark_rv {
        bookmark_updated = true;
    }
    next_snapshot.head_rv = next_bookmark_rv;
    next_snapshot.observed_at_ms = observed_at_ms;
    next_snapshot.error = None;
    *snapshot = next_snapshot;
    *drift_map = next_drift;

    DeltaApplyOutcome::Applied {
        cursor_rv: next_bookmark_rv,
        deltas_applied,
        bookmark_updated,
    }
}

/// Entrypoint for `kiln cockpit`.
pub fn run(arguments: impl Iterator<Item = String>) -> i32 {
    let options = match parse_options(arguments) {
        Ok(ParseOutcome::Options(opts)) => opts,
        Ok(ParseOutcome::Help) => {
            println!("{USAGE}");
            return 0;
        }
        Err(message) => {
            eprintln!("kiln cockpit: {message}");
            eprintln!();
            eprintln!("{USAGE}");
            return 2;
        }
    };

    let client = ureq::AgentBuilder::new()
        .timeout_connect(HTTP_TIMEOUT)
        .timeout_read(HTTP_TIMEOUT)
        .timeout_write(HTTP_TIMEOUT)
        .build();

    let url = options.url.unwrap_or_else(|| resolve_default_url(&client));

    if options.once || !io::stdout().is_terminal() {
        let (snap, drift_map) = fetch_snapshot_bundle(&client, &url);
        print!(
            "{}",
            format_plain_snapshot_with_drift(&url, &snap, &drift_map)
        );
        return i32::from(snap.error.is_some());
    }

    match run_interactive(
        &client,
        &url,
        options.view,
        options.filter,
        options.osc_enabled,
    ) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("kiln cockpit: {err}");
            1
        }
    }
}

fn resolve_default_url(client: &ureq::Agent) -> String {
    let local_probe = format!("{DEFAULT_LOCAL_URL}/v1/health");
    if client.get(&local_probe).call().is_ok() {
        DEFAULT_LOCAL_URL.to_owned()
    } else {
        DEFAULT_REMOTE_URL.to_owned()
    }
}

fn api_prefix(base_url: &str) -> &'static str {
    if base_url.contains("127.0.0.1") || base_url.contains("localhost") {
        "/v1"
    } else {
        "/api/fleet"
    }
}

fn fetch_text(client: &ureq::Agent, url: &str) -> Result<String, String> {
    let resp = client
        .get(url)
        .call()
        .map_err(|err| format!("GET {url}: {err}"))?;
    resp.into_string()
        .map_err(|err| format!("decode {url}: {err}"))
}

fn fetch_snapshot_bundle(
    client: &ureq::Agent,
    base_url: &str,
) -> (CockpitSnapshot, BTreeMap<String, MachineDriftSummary>) {
    let prefix = api_prefix(base_url);
    let now_ms = unix_now_ms();
    // Fast path: fetch the unified `/v1/snapshot` in ONE HTTP round-trip.
    if let Ok(snap_raw) = fetch_text(client, &format!("{base_url}{prefix}/snapshot"))
        && let Some(mut snap) = parse_unified_snapshot_json(&snap_raw, now_ms)
    {
        let drift_map = parse_drift_summaries_json(&snap_raw);
        for m in &mut snap.machines {
            if m.drift_state.is_none()
                && let Some(summary) = drift_map.get(&m.name)
            {
                m.drift_state.clone_from(&summary.drift_state);
            }
        }
        for m in &snap.machines {
            if m.health == "available"
                && let Ok(win_raw) = fetch_text(
                    client,
                    &format!("{base_url}{prefix}/machines/{}/windows", m.name),
                )
            {
                snap.panes.extend(parse_windows_json(&m.name, &win_raw));
            }
        }
        if let Ok(dispatch_raw) = fetch_text(client, &format!("{base_url}{prefix}/dispatch/status"))
            && let Some(ds) = parse_dispatch_state_json(&dispatch_raw)
        {
            snap.dispatch_state = ds;
        }
        return (snap, drift_map);
    }

    let machines_res = fetch_text(client, &format!("{base_url}{prefix}/machines"));
    let claims_res = fetch_text(client, &format!("{base_url}{prefix}/claims"));
    let work_res = fetch_text(client, &format!("{base_url}{prefix}/work"));
    let dispatch_res = fetch_text(client, &format!("{base_url}{prefix}/dispatch/status"));
    let drift_map = fetch_text(client, &format!("{base_url}{prefix}/machines/drift"))
        .ok()
        .map(|raw| parse_drift_summaries_json(&raw))
        .unwrap_or_default();

    match machines_res {
        Ok(machines_raw) => {
            let mut machines = parse_machines_json(&machines_raw);
            for m in &mut machines {
                if m.drift_state.is_none()
                    && let Some(summary) = drift_map.get(&m.name)
                {
                    m.drift_state.clone_from(&summary.drift_state);
                }
            }
            let claims = claims_res
                .as_deref()
                .map(parse_claims_json)
                .unwrap_or_default();
            let work = work_res.as_deref().map(parse_work_json).unwrap_or_default();
            let mut panes = Vec::new();
            for m in &machines {
                if m.health == "available"
                    && let Ok(win_raw) = fetch_text(
                        client,
                        &format!("{base_url}{prefix}/machines/{}/windows", m.name),
                    )
                {
                    panes.extend(parse_windows_json(&m.name, &win_raw));
                }
            }
            let dispatch_state = dispatch_res
                .ok()
                .and_then(|raw| parse_dispatch_state_json(&raw))
                .unwrap_or_else(|| "unknown".to_owned());
            (
                CockpitSnapshot {
                    machines,
                    claims,
                    work,
                    panes,
                    dispatch_state,
                    error: None,
                    observed_at_ms: now_ms,
                    head_rv: 0,
                    finalizers: Vec::new(),
                    ..CockpitSnapshot::default()
                },
                drift_map,
            )
        }
        Err(err) => (
            CockpitSnapshot {
                machines: Vec::new(),
                claims: Vec::new(),
                work: Vec::new(),
                panes: Vec::new(),
                dispatch_state: "unreachable".to_owned(),
                error: Some(err),
                observed_at_ms: 0,
                head_rv: 0,
                finalizers: Vec::new(),
                ..CockpitSnapshot::default()
            },
            BTreeMap::new(),
        ),
    }
}

enum WatchHttpOutcome {
    Batch(WatchPollBatch),
    GoneResync,
    Error,
}

/// Poll `GET {prefix}/watch?since=<rv>`, preserving incremental delta frames,
/// `Bookmark` `rv` cursors, and `410 Gone` full-resync responses.
fn poll_watch_batch(client: &ureq::Agent, base_url: &str, since_rv: u64) -> WatchHttpOutcome {
    let prefix = api_prefix(base_url);
    let url = format!("{base_url}{prefix}/watch?since={since_rv}");
    match client.get(&url).call() {
        Ok(resp) => match resp.into_string() {
            Ok(raw) => match parse_watch_poll_batch(&raw) {
                Some(batch) => WatchHttpOutcome::Batch(batch),
                None => WatchHttpOutcome::Error,
            },
            Err(_) => WatchHttpOutcome::Error,
        },
        Err(ureq::Error::Status(410 | 400, _)) => WatchHttpOutcome::GoneResync,
        Err(_) => WatchHttpOutcome::Error,
    }
}

fn post_fleet_action(
    client: &ureq::Agent,
    base_url: &str,
    subpath: &str,
    payload: &Value,
) -> Result<Value, String> {
    let prefix = api_prefix(base_url);
    let url = format!("{base_url}{prefix}{subpath}");
    let req = client
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Origin", base_url);
    let resp = req
        .send_json(payload.clone())
        .map_err(|err| format!("POST {url}: {err}"))?;
    Ok(resp.into_json::<Value>().unwrap_or(Value::Null))
}

fn format_machine_badges(m: &MachineRow) -> String {
    let mut badges = Vec::new();
    if let Some(drift) = m.drift_state.as_deref()
        && !drift.is_empty()
    {
        badges.push(format!("[{}]", drift.to_ascii_uppercase()));
    }
    if m.cordon_reason.is_some() {
        badges.push("[CORDONED]".to_owned());
    }
    if m.taint_count > 0 {
        badges.push(format!("[taints={}]", m.taint_count));
    }
    if m.overloaded {
        badges.push("[OVERLOADED]".to_owned());
    }
    if badges.is_empty() {
        String::new()
    } else {
        format!(" {}", badges.join(" "))
    }
}

#[cfg(test)]
fn format_plain_snapshot(url: &str, snap: &CockpitSnapshot) -> String {
    format_plain_snapshot_with_drift(url, snap, &BTreeMap::new())
}

fn format_plain_snapshot_with_drift(
    url: &str,
    snap: &CockpitSnapshot,
    drift_map: &BTreeMap<String, MachineDriftSummary>,
) -> String {
    let mut out = String::new();
    let active_finalizers = snap
        .finalizers
        .iter()
        .filter(|f| f.phase != "terminal")
        .count();
    out.push_str(&format!(
        "KILN STEERING COCKPIT ({url}) · dispatch: {} · rv: {} · claims: {} · work: {} · panes: {} · finalizers: {}\n",
        snap.dispatch_state,
        snap.head_rv,
        snap.claims.len(),
        snap.work.len(),
        snap.panes.len(),
        active_finalizers
    ));
    if let Some(err) = &snap.error {
        out.push_str(&format!("ERROR: {err}\n"));
        return out;
    }
    out.push_str("MACHINES:\n");
    for m in &snap.machines {
        let state = if m.draining {
            "draining"
        } else {
            m.health.as_str()
        };
        let pressure = match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
            (Some(c), Some(mem), Some(g)) => {
                format!(
                    "CPU {} {:>3}% · RAM {} {:>3}% · GPU {:>3}%",
                    render_bar_gauge(c),
                    c,
                    render_bar_gauge(mem),
                    mem,
                    g
                )
            }
            (Some(c), Some(mem), None) => format!(
                "CPU {} {:>3}% · RAM {} {:>3}%",
                render_bar_gauge(c),
                c,
                render_bar_gauge(mem),
                mem
            ),
            _ => "no pressure sample".to_owned(),
        };
        let badges = format_machine_badges(m);
        out.push_str(&format!(
            "  - {:<18} {:<11} {}{}\n",
            m.name, state, pressure, badges
        ));
        if let Some(summary) = drift_map.get(&m.name) {
            let cond_summary = format_machine_conditions_summary(summary);
            if !cond_summary.is_empty() {
                out.push_str(&format!("      drift: {cond_summary}\n"));
            }
        }
    }
    let stuck_or_active: Vec<_> = snap
        .finalizers
        .iter()
        .filter(|f| f.phase != "terminal")
        .collect();
    if !stuck_or_active.is_empty() {
        out.push_str("FINALIZERS:\n");
        for fin in stuck_or_active.iter().take(8) {
            let detail = fin
                .stuck_key
                .as_deref()
                .map(|k| format!(" stuck={k}"))
                .unwrap_or_default();
            out.push_str(&format!(
                "  - {} [{}] pending={}{}\n",
                fin.attempt, fin.phase, fin.pending_count, detail
            ));
        }
    }
    if !snap.claims.is_empty() {
        out.push_str("CLAIMS:\n");
        for c in snap.claims.iter().take(10) {
            out.push_str(&format!(
                "  - {} ({}, fence {}) — {}\n",
                c.scope, c.holder, c.fence, c.purpose
            ));
        }
    }
    if !snap.work.is_empty() {
        out.push_str("WORK QUEUE:\n");
        for w in snap.work.iter().take(6) {
            let tag = if w.blocked { "BLOCKED" } else { "READY" };
            out.push_str(&format!(
                "  - [p{:<2} {tag}] {} — {}\n",
                w.priority, w.repository, w.title
            ));
        }
    }
    out
}

fn run_interactive(
    client: &ureq::Agent,
    url: &str,
    initial_view: CockpitView,
    initial_filter: String,
    osc_enabled: bool,
) -> Result<(), String> {
    // Capture OSC7577_TOKEN once in process memory; never propagate to children.
    let osc7577_token = if osc_enabled {
        std::env::var(OSC_7577_TOKEN_ENV)
            .ok()
            .filter(|v| !v.is_empty())
    } else {
        None
    };
    let pid = std::process::id();
    let program = resolve_resume_program();
    let cwd = std::env::current_dir()
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
        .filter(|p| p.starts_with('/'));

    // Distinguish terminal termination (SIGHUP/SIGTERM: MUST NOT send OSC 7577 clear!)
    // from explicit user quit (`q` / Ctrl-C: SHOULD send OSC 7577 clear=1).
    let term_signal = Arc::new(AtomicBool::new(false));
    for sig in [signal_hook::consts::SIGHUP, signal_hook::consts::SIGTERM] {
        let _ = signal_hook::flag::register(sig, Arc::clone(&term_signal));
    }

    let mut stdout = io::stdout();
    enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
    execute!(stdout, EnterAlternateScreen, Hide)
        .map_err(|e| format!("enter alternate screen: {e}"))?;

    let mut state = CockpitUiState::new(url.to_owned(), initial_view, initial_filter);
    if osc_enabled {
        emit_osc7577_resume(
            &mut stdout,
            osc7577_token.as_deref(),
            pid,
            &program,
            &state,
            cwd.as_deref(),
        );
    }

    let mut last_poll = Instant::now()
        .checked_sub(POLL_INTERVAL)
        .unwrap_or_else(Instant::now);
    let mut force_full_refresh = true;
    let mut user_quit = false;

    loop {
        if term_signal.load(Ordering::Acquire) {
            break;
        }

        if last_poll.elapsed() >= POLL_INTERVAL {
            let needs_full_resync = if !force_full_refresh
                && state.snapshot.observed_at_ms > 0
                && state.last_bookmark_rv > 0
            {
                match poll_watch_batch(client, &state.url, state.last_bookmark_rv) {
                    WatchHttpOutcome::Batch(batch) => match apply_watch_batch(
                        &mut state.snapshot,
                        &mut state.machine_drift,
                        state.last_bookmark_rv,
                        &batch,
                        unix_now_ms(),
                    ) {
                        DeltaApplyOutcome::Applied {
                            cursor_rv,
                            deltas_applied,
                            ..
                        } => {
                            state.last_bookmark_rv = cursor_rv;
                            if deltas_applied > 0 {
                                state.clamp_selection();
                            }
                            false
                        }
                        DeltaApplyOutcome::FullResyncRequired { .. } => true,
                    },
                    WatchHttpOutcome::GoneResync => {
                        if state.pending.is_none() {
                            state.notice = Some(
                                "Watch cursor expired (410); resynced full snapshot.".to_owned(),
                            );
                        }
                        true
                    }
                    WatchHttpOutcome::Error => true,
                }
            } else {
                true
            };

            if needs_full_resync {
                force_full_refresh = false;
                let (snap, drift_map) = fetch_snapshot_bundle(client, &state.url);
                state.last_bookmark_rv = snap.head_rv;
                state.snapshot = snap;
                state.machine_drift = drift_map;
                state.clamp_selection();
            }
            if osc_enabled {
                let (reports, next_alerts) =
                    compute_osc7501_reports(&state.snapshot, &state.active_alert_ids);
                state.active_alert_ids = next_alerts;
                for report in reports {
                    if let Ok(seq) = report.encode() {
                        let _ = stdout.write_all(seq.as_bytes());
                    }
                }
            }
            last_poll = Instant::now();
            let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some());
        }

        if event::poll(Duration::from_millis(120)).unwrap_or(false)
            && let Ok(Event::Key(key)) = event::read()
        {
            let prev_view = state.view;
            let prev_filter = state.filter.clone();
            match handle_key(client, &mut state, key) {
                LoopControl::Quit => {
                    user_quit = true;
                    break;
                }
                LoopControl::RefreshNow => {
                    force_full_refresh = true;
                    last_poll = Instant::now()
                        .checked_sub(POLL_INTERVAL)
                        .unwrap_or_else(Instant::now);
                }
                LoopControl::Continue => {}
            }
            if osc_enabled && (state.view != prev_view || state.filter != prev_filter) {
                emit_osc7577_resume(
                    &mut stdout,
                    osc7577_token.as_deref(),
                    pid,
                    &program,
                    &state,
                    cwd.as_deref(),
                );
            }
            let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some());
        }
    }

    if osc_enabled && user_quit {
        if let Ok(clear_status) = ProgramStatusReport::clear(None).encode() {
            let _ = stdout.write_all(clear_status.as_bytes());
        }
        if let Some(token) = osc7577_token.as_deref() {
            let clear_resume = ProgramResumeReport {
                pid,
                time: unix_now_secs(),
                action: ProgramResumeAction::Clear,
            };
            if let Ok(seq) = clear_resume.encode(token) {
                let _ = stdout.write_all(seq.as_bytes());
            }
        }
        let _ = stdout.flush();
    }

    let _ = execute!(stdout, Show, LeaveAlternateScreen);
    let _ = disable_raw_mode();
    Ok(())
}

enum LoopControl {
    Continue,
    RefreshNow,
    Quit,
}

fn handle_key(client: &ureq::Agent, state: &mut CockpitUiState, key: KeyEvent) -> LoopControl {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return LoopControl::Quit;
    }

    if state.editing_filter {
        match key.code {
            KeyCode::Enter => {
                state.editing_filter = false;
                state.clamp_selection();
                state.notice = if state.filter.is_empty() {
                    Some("Filter cleared.".to_owned())
                } else {
                    Some(format!("Filter active: '{}'", state.filter))
                };
            }
            KeyCode::Esc => {
                state.editing_filter = false;
                state.filter.clear();
                state.clamp_selection();
                state.notice = Some("Filter cleared.".to_owned());
            }
            KeyCode::Backspace => {
                state.filter.pop();
                state.clamp_selection();
            }
            KeyCode::Char(ch) if !ch.is_control() && state.filter.len() < 64 => {
                state.filter.push(ch);
                state.clamp_selection();
            }
            _ => {}
        }
        return LoopControl::Continue;
    }

    if let Some(pending) = state.pending.clone() {
        match key.code {
            KeyCode::Char('y' | 'Y') => {
                state.pending = None;
                let now_ms = unix_now_ms();
                if !state.is_fresh(now_ms) {
                    state.notice = Some(format!(
                        "BLOCKED (kiln-ui-core): snapshot stale (> {}ms); press r to refresh",
                        CONTROL_FRESHNESS_MS
                    ));
                    return LoopControl::Continue;
                }
                let result = match pending {
                    PendingConfirm::Drain { machine, draining } => post_fleet_action(
                        client,
                        &state.url,
                        &format!("/machines/{machine}/drain"),
                        &serde_json::json!({
                            "draining": draining,
                            "reason": "kiln cockpit operator action"
                        }),
                    ),
                    PendingConfirm::Cordon { machine, cordon } => post_fleet_action(
                        client,
                        &state.url,
                        &format!(
                            "/machines/{machine}/{}",
                            if cordon { "cordon" } else { "uncordon" }
                        ),
                        &if cordon {
                            serde_json::json!({ "reason": "kiln cockpit operator cordon" })
                        } else {
                            serde_json::json!({})
                        },
                    ),
                    PendingConfirm::DispatchPause { pause } => post_fleet_action(
                        client,
                        &state.url,
                        if pause {
                            "/dispatch/pause"
                        } else {
                            "/dispatch/resume"
                        },
                        &serde_json::json!({ "reason": "kiln cockpit operator action" }),
                    ),
                    PendingConfirm::RenewClaim {
                        identity, fence, ..
                    } => post_fleet_action(
                        client,
                        &state.url,
                        &format!("/claims/{identity}/renew"),
                        &serde_json::json!({
                            "fence": fence,
                            "lease_minutes": CLAIM_RENEW_MINUTES
                        }),
                    ),
                    PendingConfirm::ReleaseClaim {
                        identity, fence, ..
                    } => post_fleet_action(
                        client,
                        &state.url,
                        &format!("/claims/{identity}/release"),
                        &serde_json::json!({
                            "fence": fence,
                            "note": "released from kiln cockpit"
                        }),
                    ),
                };
                match result {
                    Ok(_) => {
                        state.notice = Some("Operator action applied.".to_owned());
                        return LoopControl::RefreshNow;
                    }
                    Err(err) => {
                        state.notice = Some(format!("Action failed: {err}"));
                        return LoopControl::Continue;
                    }
                }
            }
            KeyCode::Char('n' | 'N') | KeyCode::Esc => {
                state.pending = None;
                state.notice = Some("Cancelled.".to_owned());
                return LoopControl::Continue;
            }
            _ => return LoopControl::Continue,
        }
    }

    match key.code {
        KeyCode::Char('q') => LoopControl::Quit,
        KeyCode::Char('1') => {
            state.view = CockpitView::Machines;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('2') => {
            state.view = CockpitView::Claims;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('3') => {
            state.view = CockpitView::Work;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('4') => {
            state.view = CockpitView::Panes;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('5') => {
            state.view = CockpitView::Egglog;
            LoopControl::Continue
        }
        KeyCode::Tab => {
            state.view = state.view.next();
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('/') => {
            state.editing_filter = true;
            state.notice = Some("Type filter text (Enter to apply, Esc to clear)".to_owned());
            LoopControl::Continue
        }
        KeyCode::Esc if !state.filter.is_empty() => {
            state.filter.clear();
            state.clamp_selection();
            state.notice = Some("Filter cleared.".to_owned());
            LoopControl::Continue
        }
        KeyCode::Char('j') | KeyCode::Down => {
            state.move_cursor(1);
            LoopControl::Continue
        }
        KeyCode::Char('k') | KeyCode::Up => {
            state.move_cursor(-1);
            LoopControl::Continue
        }
        KeyCode::Char('r') => {
            state.notice = Some("Refreshing...".to_owned());
            LoopControl::RefreshNow
        }
        KeyCode::Char('?') => {
            state.show_help = !state.show_help;
            LoopControl::Continue
        }
        KeyCode::Char('d') => {
            if state.view == CockpitView::Machines {
                let target = state
                    .filtered_machines()
                    .get(state.selected)
                    .map(|m| (m.name.clone(), !m.draining));
                if let Some((machine, next)) = target {
                    state.pending = Some(PendingConfirm::Drain {
                        machine: machine.clone(),
                        draining: next,
                    });
                    state.notice = Some(format!(
                        "Confirm {} {}? [y/n]",
                        if next { "DRAIN" } else { "UNDRAIN" },
                        machine
                    ));
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('c') => {
            if state.view == CockpitView::Machines {
                let target = state
                    .filtered_machines()
                    .get(state.selected)
                    .map(|m| (m.name.clone(), m.cordon_reason.is_none()));
                if let Some((machine, next_cordon)) = target {
                    state.pending = Some(PendingConfirm::Cordon {
                        machine: machine.clone(),
                        cordon: next_cordon,
                    });
                    state.notice = Some(format!(
                        "Confirm {} {}? [y/n]",
                        if next_cordon { "CORDON" } else { "UNCORDON" },
                        machine
                    ));
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('p') => {
            let pause = state.snapshot.dispatch_state != "paused";
            state.pending = Some(PendingConfirm::DispatchPause { pause });
            state.notice = Some(format!(
                "Confirm {} fleet dispatch? [y/n]",
                if pause { "PAUSE" } else { "RESUME" }
            ));
            LoopControl::Continue
        }
        KeyCode::Char('R') => {
            if state.view == CockpitView::Claims {
                let target = state
                    .filtered_claims()
                    .get(state.selected)
                    .map(|c| (c.identity.clone(), c.fence, c.scope.clone()));
                if let Some((identity, fence, scope)) = target
                    && !identity.is_empty()
                {
                    state.pending = Some(PendingConfirm::RenewClaim {
                        identity,
                        fence,
                        scope: scope.clone(),
                    });
                    state.notice = Some(format!(
                        "Confirm RENEW +{CLAIM_RENEW_MINUTES}m on {scope} (fence {fence})? [y/n]"
                    ));
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('x') => {
            if state.view == CockpitView::Claims {
                let target = state
                    .filtered_claims()
                    .get(state.selected)
                    .map(|c| (c.identity.clone(), c.fence, c.scope.clone()));
                if let Some((identity, fence, scope)) = target
                    && !identity.is_empty()
                {
                    state.pending = Some(PendingConfirm::ReleaseClaim {
                        identity,
                        fence,
                        scope: scope.clone(),
                    });
                    state.notice = Some(format!(
                        "Confirm RELEASE claim {scope} (fence {fence})? [y/n]"
                    ));
                }
            }
            LoopControl::Continue
        }
        KeyCode::Enter if state.view == CockpitView::Panes => {
            let target = state
                .filtered_panes()
                .get(state.selected)
                .map(|p| (p.machine.clone(), p.pane_id.clone()));
            if let Some((machine, pane_id)) = target {
                match post_fleet_action(
                    client,
                    &state.url,
                    &format!("/machines/{machine}/windows/{pane_id}/capture"),
                    &serde_json::json!({ "lines": 20 }),
                ) {
                    Ok(val) => {
                        let text = val
                            .get("text")
                            .or_else(|| val.get("output"))
                            .and_then(Value::as_str)
                            .unwrap_or("(empty pane capture)")
                            .to_owned();
                        state.pane_osc_summary = summarize_pane_osc7501(&text);
                        state.pane_preview = Some(text);
                        state.notice = Some(format!("Captured pane {machine}:{pane_id}"));
                    }
                    Err(err) => {
                        state.notice = Some(format!("Capture failed: {err}"));
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('e') => {
            state.view = CockpitView::Egglog;
            state.egglog_summary = Some(run_local_egglog_self_check());
            state.notice = Some("Egglog self-check complete.".to_owned());
            LoopControl::Continue
        }
        KeyCode::Char('E') => {
            state.view = CockpitView::Egglog;
            let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
            state.egglog_summary = Some(run_repo_egglog_check(&cwd));
            state.notice = Some("Repo Egglog check complete.".to_owned());
            LoopControl::Continue
        }
        _ => LoopControl::Continue,
    }
}

fn viewport_slice(total: usize, selected: usize, max_rows: usize) -> (usize, usize) {
    if total <= max_rows {
        return (0, total);
    }
    let half = max_rows / 2;
    let start = selected
        .saturating_sub(half)
        .min(total.saturating_sub(max_rows));
    (start, (start + max_rows).min(total))
}

fn draw_screen(
    stdout: &mut io::Stdout,
    state: &CockpitUiState,
    osc7577_active: bool,
) -> io::Result<()> {
    let (cols, rows) = terminal::size().unwrap_or((110, 32));
    let width = usize::from(cols).max(40);
    let max_list_rows = usize::from(rows).saturating_sub(11).max(6);
    let rule = "-".repeat(width.min(114));
    let now_ms = unix_now_ms();
    let age_secs = if state.snapshot.observed_at_ms > 0 {
        now_ms.saturating_sub(state.snapshot.observed_at_ms) / 1_000
    } else {
        0
    };
    let fresh_tag = if state.is_fresh(now_ms) {
        format!("FRESH {age_secs}s")
    } else {
        format!("STALE {age_secs}s")
    };

    execute!(stdout, MoveTo(0, 0), Clear(ClearType::All))?;
    execute!(
        stdout,
        SetForegroundColor(Color::Cyan),
        Print("KILN FACTORY STEERING COCKPIT"),
        ResetColor,
        Print(format!(
            "  {}  |  DISPATCH: {}  |  RV:{}  |  {}  |  OSC7501:ON  OSC7577:{}\r\n",
            state.url,
            state.snapshot.dispatch_state.to_uppercase(),
            state.snapshot.head_rv,
            fresh_tag,
            if osc7577_active { "SIGNED" } else { "STANDBY" }
        )),
        Print(format!(
            "[1] Machines ({})  [2] Claims ({})  [3] Work ({})  [4] Panes ({})  [5] Egglog  Finalizers:{}  Active: {}\r\n",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
            state
                .snapshot
                .finalizers
                .iter()
                .filter(|f| f.phase != "terminal")
                .count(),
            state.view.as_str().to_uppercase()
        ))
    )?;
    if state.editing_filter || !state.filter.is_empty() {
        execute!(
            stdout,
            SetForegroundColor(Color::Yellow),
            Print(format!(
                "FILTER: /{}{}\r\n",
                state.filter,
                if state.editing_filter { "_" } else { "" }
            )),
            ResetColor
        )?;
    }
    execute!(stdout, Print(format!("{rule}\r\n")))?;

    if let Some(err) = &state.snapshot.error {
        execute!(
            stdout,
            SetForegroundColor(Color::Red),
            Print(format!("COORDINATOR ERROR: {err}\r\n")),
            ResetColor
        )?;
    }

    match state.view {
        CockpitView::Machines => {
            let list = state.filtered_machines();
            let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);
            execute!(
                stdout,
                Print("  HOST                STATE       RESOURCE PRESSURE\r\n")
            )?;
            for (idx, m) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == state.selected { ">" } else { " " };
                let st = if m.draining {
                    "draining"
                } else {
                    m.health.as_str()
                };
                let pressure = match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
                    (Some(c), Some(mem), Some(g)) => format!(
                        "CPU {} {:>3}%  RAM {} {:>3}%  GPU {:>3}%",
                        render_bar_gauge(c),
                        c,
                        render_bar_gauge(mem),
                        mem,
                        g
                    ),
                    (Some(c), Some(mem), None) => format!(
                        "CPU {} {:>3}%  RAM {} {:>3}%",
                        render_bar_gauge(c),
                        c,
                        render_bar_gauge(mem),
                        mem
                    ),
                    _ => "no pressure sample".to_owned(),
                };
                let color = if m.overloaded || m.drift_state.as_deref() == Some("degraded") {
                    Color::Red
                } else if m.draining
                    || m.cordon_reason.is_some()
                    || m.drift_state.as_deref() == Some("drifted")
                    || m.health != "available"
                {
                    Color::Yellow
                } else {
                    Color::Green
                };
                let badges = format_machine_badges(m);
                let cond_inline = state
                    .machine_drift
                    .get(&m.name)
                    .map(format_machine_conditions_compact)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" [{s}]"))
                    .unwrap_or_default();
                execute!(
                    stdout,
                    Print(format!("{marker} {:<18}  ", m.name)),
                    SetForegroundColor(color),
                    Print(format!("{:<10}  {pressure}", st)),
                    ResetColor,
                    Print(format!("{badges}{cond_inline}\r\n"))
                )?;
            }
            if list.is_empty() {
                execute!(stdout, Print("  (no matching enrolled machines)\r\n"))?;
            } else if let Some(selected_machine) = list.get(state.selected)
                && let Some(summary) = state.machine_drift.get(&selected_machine.name)
            {
                let detail = format_machine_conditions_summary(summary);
                if !detail.is_empty() {
                    let detail_color = match summary.drift_state.as_deref() {
                        Some("degraded") => Color::Red,
                        Some("drifted" | "unknown") => Color::Yellow,
                        _ => Color::Cyan,
                    };
                    execute!(
                        stdout,
                        SetForegroundColor(detail_color),
                        Print(format!(
                            "\r\n  DRIFT ({}) : {detail}\r\n",
                            selected_machine.name
                        )),
                        ResetColor
                    )?;
                }
            }
        }
        CockpitView::Claims => {
            let list = state.filtered_claims();
            let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);
            execute!(
                stdout,
                Print("  FENCE  SCOPE                         HOLDER                 PURPOSE\r\n")
            )?;
            for (idx, c) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == state.selected { ">" } else { " " };
                let purpose: String = c.purpose.chars().take(42).collect();
                execute!(
                    stdout,
                    Print(format!(
                        "{marker} {:<5}  {:<28}  {:<21}  {purpose}\r\n",
                        c.fence,
                        c.scope.chars().take(28).collect::<String>(),
                        c.holder.chars().take(21).collect::<String>(),
                    ))
                )?;
            }
            if list.is_empty() {
                execute!(stdout, Print("  (no matching fleet claims)\r\n"))?;
            }
        }
        CockpitView::Work => {
            let list = state.filtered_work();
            let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);
            execute!(
                stdout,
                Print("  PRI  STATUS   REPOSITORY                    TITLE\r\n")
            )?;
            for (idx, w) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == state.selected { ">" } else { " " };
                let tag = if w.blocked {
                    "BLOCKED"
                } else if w.interactive {
                    "INTERACT"
                } else {
                    "READY"
                };
                let color = if w.blocked { Color::Red } else { Color::Green };
                execute!(
                    stdout,
                    Print(format!("{marker} p{:<2}  ", w.priority)),
                    SetForegroundColor(color),
                    Print(format!("{:<8} ", tag)),
                    ResetColor,
                    Print(format!(
                        "{:<28}  {}\r\n",
                        w.repository.chars().take(28).collect::<String>(),
                        w.title.chars().take(48).collect::<String>()
                    ))
                )?;
            }
            if list.is_empty() {
                execute!(stdout, Print("  (no matching work items in queue)\r\n"))?;
            }
        }
        CockpitView::Panes => {
            let list = state.filtered_panes();
            let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows.min(8));
            execute!(
                stdout,
                Print("  HOST                PANE          COMMAND               TITLE\r\n")
            )?;
            for (idx, p) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == state.selected { ">" } else { " " };
                execute!(
                    stdout,
                    Print(format!(
                        "{marker} {:<18}  {:<12}  {:<20}  {}\r\n",
                        p.machine.chars().take(18).collect::<String>(),
                        p.pane_id.chars().take(12).collect::<String>(),
                        p.command.chars().take(20).collect::<String>(),
                        p.title.chars().take(36).collect::<String>(),
                    ))
                )?;
            }
            if list.is_empty() {
                execute!(
                    stdout,
                    Print("  (no active Herdr panes in kiln session — press r to refresh)\r\n")
                )?;
            }
            if let Some(osc) = &state.pane_osc_summary {
                execute!(
                    stdout,
                    SetForegroundColor(Color::Cyan),
                    Print(format!("\r\n  {osc}\r\n")),
                    ResetColor
                )?;
            }
            if let Some(preview) = &state.pane_preview {
                execute!(stdout, Print("\r\n  PANE CAPTURE (last 8 lines):\r\n"))?;
                for line in preview
                    .lines()
                    .rev()
                    .take(8)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                {
                    let clean: String = line
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(width.saturating_sub(4))
                        .collect();
                    execute!(stdout, Print(format!("  | {clean}\r\n")))?;
                }
            }
        }
        CockpitView::Egglog => {
            execute!(
                stdout,
                Print("EGGLOG BOUNDED EQUALITY SATURATION (kiln-adapter-egglog)\r\n\r\n")
            )?;
            if let Some(summary) = &state.egglog_summary {
                for line in summary.lines() {
                    execute!(
                        stdout,
                        SetForegroundColor(Color::Green),
                        Print(format!("  {line}\r\n")),
                        ResetColor
                    )?;
                }
            } else {
                execute!(
                    stdout,
                    Print(
                        "  Press [e] for built-in equivalence + 4-version merge self-check,\r\n  or [E] to verify .kiln/egglog-*.json in current working directory.\r\n"
                    )
                )?;
            }
        }
    }

    execute!(stdout, Print(format!("\r\n{rule}\r\n")))?;
    if let Some(notice) = &state.notice {
        execute!(
            stdout,
            SetForegroundColor(Color::Yellow),
            Print(format!("STATUS: {notice}\r\n")),
            ResetColor
        )?;
    }
    if state.show_help {
        execute!(
            stdout,
            Print(
                "KEYS: 1-5/Tab views | / filter | j/k move | d drain | c cordon | p pause | R renew | x release | Enter capture | e/E egglog | q quit\r\n"
            )
        )?;
    } else {
        execute!(
            stdout,
            Print(
                "1-5 views · / filter · j/k move · d drain · c cordon · p pause · R/x claim · e/E egglog · ? help · q quit\r\n"
            )
        )?;
    }
    stdout.flush()
}

fn emit_osc7577_resume(
    stdout: &mut io::Stdout,
    token: Option<&str>,
    pid: u32,
    program: &str,
    state: &CockpitUiState,
    cwd: Option<&str>,
) {
    let Some(token) = token else {
        return;
    };
    let report = ProgramResumeReport {
        pid,
        time: unix_now_secs(),
        action: ProgramResumeAction::Resume {
            argv: build_resume_argv(program, &state.url, state.view, &state.filter),
            cwd: cwd.map(ToOwned::to_owned),
        },
    };
    if let Ok(seq) = report.encode(token) {
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
}

fn resolve_resume_program() -> String {
    if let Some(arg0) = std::env::args().next()
        && arg0 == "kiln"
    {
        return arg0;
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(ToOwned::to_owned))
        .filter(|p| p.starts_with('/'))
        .unwrap_or_else(|| "kiln".to_owned())
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(1, |d| d.as_secs().max(1))
}

fn unix_now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| {
        u64::try_from(d.as_millis()).unwrap_or(u64::MAX).max(1)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc7501_reports_overload_alert_and_clears_on_recovery() {
        let overloaded = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                draining: false,
                cpu_pct: Some(100),
                mem_pct: Some(82),
                gpu_pct: None,
                overloaded: true,
                ..MachineRow::default()
            }],
            claims: vec![],
            work: vec![],
            panes: vec![],
            dispatch_state: "running".into(),
            error: None,
            observed_at_ms: 1_000,
            ..CockpitSnapshot::default()
        };
        let (reports, alerts) = compute_osc7501_reports(&overloaded, &BTreeSet::new());
        assert!(alerts.contains("machine/aspen3"));
        assert_eq!(reports.len(), 2);
        assert_eq!(
            reports.first().map(|r| r.state),
            Some(ProgramState::Blocked)
        );
        assert_eq!(
            reports.get(1).and_then(|r| r.id.as_deref()),
            Some("machine/aspen3")
        );

        let recovered = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                draining: false,
                cpu_pct: Some(25),
                mem_pct: Some(40),
                gpu_pct: None,
                overloaded: false,
                ..MachineRow::default()
            }],
            claims: vec![],
            work: vec![],
            panes: vec![],
            dispatch_state: "running".into(),
            error: None,
            observed_at_ms: 2_000,
            ..CockpitSnapshot::default()
        };
        let (reports2, alerts2) = compute_osc7501_reports(&recovered, &alerts);
        assert!(alerts2.is_empty());
        assert_eq!(reports2.first().map(|r| r.state), Some(ProgramState::Idle));
        assert_eq!(
            reports2.get(1),
            Some(&ProgramStatusReport::clear(Some("machine/aspen3")))
        );
    }

    #[test]
    fn resume_argv_preserves_filter_and_encodes_valid_osc7577_sequence() {
        let argv = build_resume_argv("kiln", "https://kiln.blr.dev", CockpitView::Work, "aspen");
        assert_eq!(
            argv,
            vec![
                "kiln",
                "cockpit",
                "--url",
                "https://kiln.blr.dev",
                "--view",
                "work",
                "--filter",
                "aspen"
            ]
        );
        let report = ProgramResumeReport {
            pid: 4242,
            time: 1795543200,
            action: ProgramResumeAction::Resume {
                argv,
                cwd: Some("/home/brittonr".into()),
            },
        };
        let encoded = report.encode("dummy-token-replace-me");
        assert!(encoded.is_ok());
        assert!(
            encoded
                .unwrap_or_default()
                .starts_with("\x1b]7577;pid=4242:")
        );
    }

    #[test]
    fn bar_gauge_and_pane_osc7501_summarizer_work() {
        assert_eq!(render_bar_gauge(0), "[----------]");
        assert_eq!(render_bar_gauge(60), "[######----]");
        assert_eq!(render_bar_gauge(100), "[##########]");

        let pane_out = "running tests...\n\x1b]7501;state=blocked:kind=permission:app=omp:msg=QXBwcm92ZSBkZXBsb3k/\x1b\\";
        assert_eq!(
            summarize_pane_osc7501(pane_out),
            Some("OSC 7501: omp:blocked (Approve deploy?)".to_owned())
        );
    }

    #[test]
    fn local_egglog_self_check_verifies_both_modes() {
        let out = run_local_egglog_self_check();
        assert!(out.contains("Verified"));
    }

    #[test]
    fn plain_snapshot_renders_rv_drift_cordon_taints_and_finalizers() {
        let snap = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                draining: false,
                cpu_pct: Some(20),
                mem_pct: Some(30),
                gpu_pct: None,
                overloaded: false,
                drift_state: Some("drifted".into()),
                cordon_reason: Some("kernel upgrade".into()),
                taint_count: 2,
            }],
            finalizers: vec![kiln_ui_core::fleet_snapshot::FinalizerSnapshot {
                attempt: "att-1".into(),
                phase: "stuck".into(),
                pending_count: 1,
                stuck_key: Some("worktree_pruned".into()),
                last_error: Some("ssh timeout".into()),
            }],
            head_rv: 42,
            dispatch_state: "running".into(),
            ..CockpitSnapshot::default()
        };
        let rendered = format_plain_snapshot("https://kiln.blr.dev", &snap);
        assert!(rendered.contains("rv: 42"), "{rendered}");
        assert!(rendered.contains("finalizers: 1"), "{rendered}");
        assert!(
            rendered.contains("[DRIFTED] [CORDONED] [taints=2]"),
            "{rendered}"
        );
        assert!(
            rendered.contains("att-1 [stuck] pending=1 stuck=worktree_pruned"),
            "{rendered}"
        );
    }

    #[test]
    fn machine_drift_and_conditions_parse_and_format_positive_and_negative() {
        let snapshot_raw = r#"{
            "drift": {
                "aspen3": {
                    "machine": "aspen3",
                    "status": {
                        "conditions": [
                            { "kind": "ready", "status": "true", "reason": "ok" },
                            { "kind": "synced", "status": "false", "reason": "rev mismatch" }
                        ]
                    },
                    "drift": {
                        "state": "drifted",
                        "expected_rev": "abcdef1234567890",
                        "observed_rev": "1122334455667788",
                        "expected_generation": 4,
                        "observed_generation": 3
                    }
                },
                "aspen1": {
                    "machine": "aspen1",
                    "status": {
                        "conditions": [
                            { "kind": "degraded", "status": "true", "reason": "smoke\nfailed" }
                        ]
                    },
                    "drift": {
                        "state": "degraded",
                        "reason": "smoke check failed"
                    }
                },
                "empty": {}
            }
        }"#;
        let summaries = parse_drift_summaries_json(snapshot_raw);
        assert_eq!(summaries.len(), 2);
        let Some(aspen3) = summaries.get("aspen3") else {
            assert!(summaries.contains_key("aspen3"));
            return;
        };
        assert_eq!(aspen3.drift_state.as_deref(), Some("drifted"));
        assert_eq!(
            format_machine_conditions_compact(aspen3),
            "ready=T synced=F"
        );
        let aspen3_summary = format_machine_conditions_summary(aspen3);
        assert!(
            aspen3_summary.contains("ready=true, synced=false(rev mismatch)"),
            "{aspen3_summary}"
        );
        assert!(
            aspen3_summary.contains("rev 11223344->abcdef12 gen 3/4"),
            "{aspen3_summary}"
        );

        let Some(aspen1) = summaries.get("aspen1") else {
            assert!(summaries.contains_key("aspen1"));
            return;
        };
        let aspen1_summary = format_machine_conditions_summary(aspen1);
        assert!(
            aspen1_summary.contains("degraded=true(smokefailed)"),
            "{aspen1_summary}"
        );
        assert!(
            aspen1_summary.contains("smoke check failed"),
            "{aspen1_summary}"
        );

        let snap = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                drift_state: Some("drifted".into()),
                ..MachineRow::default()
            }],
            dispatch_state: "running".into(),
            head_rv: 10,
            ..CockpitSnapshot::default()
        };
        let plain = format_plain_snapshot_with_drift("http://127.0.0.1:8095", &snap, &summaries);
        assert!(plain.contains("[DRIFTED]"), "{plain}");
        assert!(
            plain.contains("drift: cond: ready=true, synced=false(rev mismatch)"),
            "{plain}"
        );

        // Also accepts `/v1/machines/drift` shape (`{"machines": {...}}`)
        let drift_endpoint_raw = r#"{
            "observed_ms": 1000,
            "machines": {
                "desktop": {
                    "drift": { "state": "in_sync", "rev": "deadbeef9999", "generation": 7 }
                }
            }
        }"#;
        let desktop_map = parse_drift_summaries_json(drift_endpoint_raw);
        let Some(desktop) = desktop_map.get("desktop") else {
            assert!(desktop_map.contains_key("desktop"));
            return;
        };
        assert_eq!(desktop.drift_state.as_deref(), Some("in_sync"));
        assert_eq!(desktop.detail.as_deref(), Some("rev deadbeef gen 7"));

        // Negative: malformed JSON and non-object inputs fail closed.
        assert!(parse_drift_summaries_json("not json").is_empty());
        assert!(parse_drift_summaries_json(r#"{"drift": "bad"}"#).is_empty());
        assert!(parse_machine_drift_entry(&serde_json::json!("bad")).is_none());
    }

    #[test]
    fn watch_deltas_and_bookmark_cursor_update_incrementally_without_resync() {
        let mut snap = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                drift_state: Some("in_sync".into()),
                ..MachineRow::default()
            }],
            claims: Vec::new(),
            finalizers: Vec::new(),
            head_rv: 10,
            observed_at_ms: 1_000,
            dispatch_state: "running".into(),
            ..CockpitSnapshot::default()
        };
        let mut drift_map = BTreeMap::new();

        // 1. Bookmark-only advancement updates cursor_rv and head_rv with zero deltas.
        let bm_raw = r#"{
            "head_rv": 14,
            "since_rv": 10,
            "events": [
                { "rv": 14, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
            ],
            "bookmark": { "rv": 14, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
        }"#;
        let Some(bm_batch) = parse_watch_poll_batch(bm_raw) else {
            assert!(parse_watch_poll_batch(bm_raw).is_some());
            return;
        };
        assert_eq!(bm_batch.bookmark_rv, 14);
        assert_eq!(
            apply_watch_batch(&mut snap, &mut drift_map, 10, &bm_batch, 2_000),
            DeltaApplyOutcome::Applied {
                cursor_rv: 14,
                deltas_applied: 0,
                bookmark_updated: true,
            }
        );
        assert_eq!(snap.head_rv, 14);
        assert_eq!(snap.observed_at_ms, 2_000);

        // 2. Multi-resource incremental delta batch: claim add + cordon + drift + finalizer.
        let claim_payload = serde_json::json!({
            "identity": "clm-1",
            "scope": { "target": { "repository": "onixresearch/kiln" } },
            "holder": { "tool": "antigravity", "host": "aspen3" },
            "fence": 77,
            "purpose": "verify watch"
        })
        .to_string();
        let cordon_payload = serde_json::json!({
            "Cordoned": { "reason": "kernel deploy", "since_ms": 1, "drain_deadline_ms": 2 }
        })
        .to_string();
        let drift_payload = serde_json::json!({
            "machine": "aspen3",
            "status": {
                "conditions": [{ "kind": "ready", "status": "false", "reason": "rebooting" }]
            },
            "drift": {
                "state": "degraded",
                "reason": "rebooting"
            }
        })
        .to_string();
        let fin_payload = serde_json::json!({
            "phase": {
                "phase": "finalizer_stuck",
                "stuck_key": "worktree_pruned",
                "last_error": "permission denied"
            },
            "pending": ["worktree_pruned"]
        })
        .to_string();
        let batch_json = serde_json::json!({
            "head_rv": 18,
            "events": [
                { "rv": 15, "kind": "added", "resource": "claim", "key": "clm-1", "payload_json": claim_payload },
                { "rv": 16, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": cordon_payload },
                { "rv": 17, "kind": "modified", "resource": "machine_drift", "key": "aspen3", "payload_json": drift_payload },
                { "rv": 18, "kind": "added", "resource": "finalizer", "key": "att-9", "payload_json": fin_payload }
            ],
            "bookmark": { "rv": 19, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
        })
        .to_string();

        let Some(delta_batch) = parse_watch_poll_batch(&batch_json) else {
            assert!(parse_watch_poll_batch(&batch_json).is_some());
            return;
        };
        assert_eq!(
            apply_watch_batch(&mut snap, &mut drift_map, 14, &delta_batch, 3_000),
            DeltaApplyOutcome::Applied {
                cursor_rv: 19,
                deltas_applied: 4,
                bookmark_updated: true,
            }
        );
        assert_eq!(snap.head_rv, 19);
        assert_eq!(snap.claims.len(), 1);
        assert_eq!(
            snap.claims.first().map(|c| c.scope.as_str()),
            Some("onixresearch/kiln")
        );
        assert_eq!(
            snap.machines
                .first()
                .and_then(|m| m.cordon_reason.as_deref()),
            Some("kernel deploy")
        );
        assert_eq!(
            snap.machines.first().and_then(|m| m.drift_state.as_deref()),
            Some("degraded")
        );
        assert_eq!(
            drift_map
                .get("aspen3")
                .map(format_machine_conditions_compact)
                .as_deref(),
            Some("ready=F")
        );
        assert_eq!(snap.finalizers.len(), 1);
        assert_eq!(
            snap.finalizers.first().and_then(|f| f.stuck_key.as_deref()),
            Some("worktree_pruned")
        );

        // 3. Claim deletion (even without payload_json, e.g. sweep) + uncordon + taints.
        let cleanup_json = serde_json::json!({
            "head_rv": 22,
            "events": [
                { "rv": 20, "kind": "deleted", "resource": "claim", "key": "clm-1" },
                { "rv": 21, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": "\"Active\"" },
                { "rv": 22, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": "[{\"key\":\"gpu\"}]" }
            ],
            "bookmark": { "rv": 22, "kind": "bookmark", "resource": "bookmark", "key": "bookmark" }
        })
        .to_string();
        let Some(cleanup_batch) = parse_watch_poll_batch(&cleanup_json) else {
            assert!(parse_watch_poll_batch(&cleanup_json).is_some());
            return;
        };
        assert_eq!(
            apply_watch_batch(&mut snap, &mut drift_map, 19, &cleanup_batch, 4_000),
            DeltaApplyOutcome::Applied {
                cursor_rv: 22,
                deltas_applied: 3,
                bookmark_updated: true,
            }
        );
        assert!(snap.claims.is_empty());
        assert_eq!(
            snap.machines
                .first()
                .and_then(|m| m.cordon_reason.as_deref()),
            None
        );
        assert_eq!(snap.machines.first().map(|m| m.taint_count), Some(1));
    }

    #[test]
    fn watch_410_resync_regression_and_malformed_deltas_fail_closed_atomically() {
        let mut snap = CockpitSnapshot {
            machines: vec![MachineRow {
                name: "aspen3".into(),
                health: "available".into(),
                drift_state: Some("in_sync".into()),
                ..MachineRow::default()
            }],
            claims: vec![ClaimRow {
                identity: "clm-1".into(),
                scope: "onixresearch/kiln".into(),
                holder: "omp@aspen3".into(),
                fence: 5,
                purpose: "keep intact".into(),
            }],
            head_rv: 50,
            observed_at_ms: 1_000,
            dispatch_state: "running".into(),
            ..CockpitSnapshot::default()
        };
        let mut drift_map = BTreeMap::new();

        // 1. 410 Gone resync_required payload triggers FullResyncRequired without mutation.
        let gone_raw = r#"{"code":"resync_required","current_head_rv":200}"#;
        let Some(gone_batch) = parse_watch_poll_batch(gone_raw) else {
            assert!(parse_watch_poll_batch(gone_raw).is_some());
            return;
        };
        assert!(gone_batch.resync_required);
        assert!(matches!(
            apply_watch_batch(&mut snap, &mut drift_map, 50, &gone_batch, 2_000),
            DeltaApplyOutcome::FullResyncRequired { .. }
        ));
        assert_eq!(snap.head_rv, 50);
        assert_eq!(snap.claims.len(), 1);

        // 2. Regressed head_rv (< last_bookmark_rv) forces full resync.
        let regressed = WatchPollBatch {
            head_rv: 12,
            bookmark_rv: 12,
            events: Vec::new(),
            resync_required: false,
        };
        assert!(matches!(
            apply_watch_batch(&mut snap, &mut drift_map, 50, &regressed, 2_000),
            DeltaApplyOutcome::FullResyncRequired { .. }
        ));
        assert_eq!(snap.head_rv, 50);

        // 3. Atomic rollback: valid delete followed by unsupported `work` event leaves claim intact!
        let partial_batch = WatchPollBatch {
            head_rv: 52,
            bookmark_rv: 52,
            events: vec![
                WatchEventFrame {
                    rv: 51,
                    kind: "deleted".into(),
                    resource: "claim".into(),
                    key: "clm-1".into(),
                    payload_json: None,
                },
                WatchEventFrame {
                    rv: 52,
                    kind: "added".into(),
                    resource: "work".into(),
                    key: "wk-1".into(),
                    payload_json: None,
                },
            ],
            resync_required: false,
        };
        assert!(matches!(
            apply_watch_batch(&mut snap, &mut drift_map, 50, &partial_batch, 2_000),
            DeltaApplyOutcome::FullResyncRequired { .. }
        ));
        assert_eq!(snap.claims.len(), 1);
        assert_eq!(snap.head_rv, 50);

        // 4. Non-monotonic event RV fails closed atomically.
        let unordered = WatchPollBatch {
            head_rv: 55,
            bookmark_rv: 55,
            events: vec![WatchEventFrame {
                rv: 49,
                kind: "deleted".into(),
                resource: "claim".into(),
                key: "clm-1".into(),
                payload_json: None,
            }],
            resync_required: false,
        };
        assert!(matches!(
            apply_watch_batch(&mut snap, &mut drift_map, 50, &unordered, 2_000),
            DeltaApplyOutcome::FullResyncRequired { .. }
        ));
        assert_eq!(snap.claims.len(), 1);

        // 5. Malformed JSON and non-string payload_json fail closed at parse time.
        assert!(parse_watch_poll_batch("not-json").is_none());
        assert!(
            parse_watch_poll_batch(
                r#"{"head_rv":5,"events":[{"rv":5,"kind":"added","resource":"claim","key":"x","payload_json":123}]}"#
            )
            .is_none()
        );
    }
}
