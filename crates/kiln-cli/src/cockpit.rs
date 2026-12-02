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
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Color, Print, ResetColor, SetForegroundColor};
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use crossterm::{execute, queue};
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
const COMPACT_GAUGE_WIDTH: usize = 6;
const MAX_CONDITIONS_SUMMARY: usize = 8;
const MAX_WATCH_EVENTS_PER_BATCH: usize = 512;
const SHORT_REV_CHARS: usize = 8;
const MAX_FILTER_CHARS: usize = 64;
const DEFAULT_TERMINAL_COLS: u16 = 110;
const DEFAULT_TERMINAL_ROWS: u16 = 32;
const WIDE_HEADER_MIN_COLS: usize = 120;
const MEDIUM_HEADER_MIN_COLS: usize = 96;
const WIDE_TABS_MIN_COLS: usize = 110;
const WIDE_MACHINES_MIN_COLS: usize = 115;
const MEDIUM_MACHINES_MIN_COLS: usize = 95;
const WIDE_FOOTER_MIN_COLS: usize = 108;
const WIDE_HELP_MIN_COLS: usize = 146;
const MAX_PANE_LIST_ROWS: usize = 8;
const MAX_PANE_PREVIEW_LINES: usize = 8;
const EVENT_POLL_INTERVAL_MS: u64 = 50;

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
  P                  Pause or resume selected machine (inline y/n confirm)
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
    Pause {
        machine: String,
        pause: bool,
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

/// Pure ANSI/OSC/CSI/DCS escape sequence stripper so captured pane output and
/// remote status strings never leak raw escape fragments or control characters
/// into the terminal UI.
fn strip_ansi_escapes(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\x1b' => match chars.peek().copied() {
                // CSI: ESC [ ... final_byte (0x40..=0x7E)
                Some('[') => {
                    let _ = chars.next();
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] ... (BEL | ST)
                // DCS/SOS/PM/APC: ESC (P|X|^|_) ... ST
                Some(']' | 'P' | 'X' | '^' | '_') => {
                    let _ = chars.next();
                    let mut prev_esc = false;
                    for next in chars.by_ref() {
                        if next == '\x07' || (prev_esc && next == '\\') {
                            break;
                        }
                        prev_esc = next == '\x1b';
                    }
                }
                // Two-byte ESC sequence (e.g. ESC =, ESC >, ESC ( B)
                Some(next) if (' '..='~').contains(&next) => {
                    let _ = chars.next();
                    if matches!(next, '(' | ')' | '*' | '+') {
                        let _ = chars.next();
                    }
                }
                _ => {}
            },
            // C1 8-bit CSI
            '\u{009B}' => {
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            // C1 8-bit OSC / DCS / SOS / PM / APC
            '\u{009D}' | '\u{0090}' | '\u{0098}' | '\u{009E}' | '\u{009F}' => {
                let mut prev_esc = false;
                for next in chars.by_ref() {
                    if next == '\x07' || next == '\u{009C}' || (prev_esc && next == '\\') {
                        break;
                    }
                    prev_esc = next == '\x1b';
                }
            }
            other if !other.is_control() => out.push(other),
            _ => {}
        }
    }
    out
}

fn clean_inline_text(raw: &str) -> String {
    strip_ansi_escapes(raw).trim().to_owned()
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
        machine.pause_reason = None;
        return Ok(());
    }
    if let Some(reason) = val.pointer("/Paused/reason").and_then(Value::as_str) {
        machine.pause_reason = Some(clean_inline_text(reason));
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
    if m.pause_reason.is_some() {
        badges.push("[PAUSED]".to_owned());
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
    let (mut cols, mut rows) =
        terminal::size().unwrap_or((DEFAULT_TERMINAL_COLS, DEFAULT_TERMINAL_ROWS));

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
            (cols, rows) = terminal::size().unwrap_or((cols, rows));
            let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some(), cols, rows);
        }

        if event::poll(Duration::from_millis(EVENT_POLL_INTERVAL_MS)).unwrap_or(false)
            && let Ok(ev) = event::read()
        {
            match ev {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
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
                    (cols, rows) = terminal::size().unwrap_or((cols, rows));
                    let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some(), cols, rows);
                }
                Event::Resize(new_cols, new_rows) => {
                    cols = new_cols;
                    rows = new_rows;
                    let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some(), cols, rows);
                }
                _ => {}
            }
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
            KeyCode::Char(ch)
                if !ch.is_control() && state.filter.chars().count() < MAX_FILTER_CHARS =>
            {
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
                    PendingConfirm::Pause { machine, pause } => post_fleet_action(
                        client,
                        &state.url,
                        &format!(
                            "/machines/{machine}/{}",
                            if pause { "pause" } else { "resume" }
                        ),
                        &if pause {
                            serde_json::json!({ "reason": "kiln cockpit operator pause" })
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
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Tab => {
            state.view = state.view.next();
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::BackTab => {
            state.view = prev_view(state.view);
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
        KeyCode::Esc if state.show_help => {
            state.show_help = false;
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
        KeyCode::Char('P') => {
            if state.view == CockpitView::Machines {
                let target = state
                    .filtered_machines()
                    .get(state.selected)
                    .map(|m| (m.name.clone(), m.pause_reason.is_none()));
                if let Some((machine, next_pause)) = target {
                    state.pending = Some(PendingConfirm::Pause {
                        machine: machine.clone(),
                        pause: next_pause,
                    });
                    state.notice = Some(format!(
                        "Confirm {} {}? [y/n]",
                        if next_pause { "PAUSE" } else { "RESUME" },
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

const fn prev_view(view: CockpitView) -> CockpitView {
    match view {
        CockpitView::Machines => CockpitView::Egglog,
        CockpitView::Claims => CockpitView::Machines,
        CockpitView::Work => CockpitView::Claims,
        CockpitView::Panes => CockpitView::Work,
        CockpitView::Egglog => CockpitView::Panes,
    }
}

fn viewport_slice(total: usize, selected: usize, max_rows: usize) -> (usize, usize) {
    if max_rows == 0 || total == 0 {
        return (0, 0);
    }
    if total <= max_rows {
        return (0, total);
    }
    let half = max_rows / 2;
    let start = selected
        .saturating_sub(half)
        .min(total.saturating_sub(max_rows));
    (start, (start + max_rows).min(total))
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StyledSpan {
    color: Option<Color>,
    text: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct FrameLine {
    spans: Vec<StyledSpan>,
}

impl FrameLine {
    fn plain(text: String, max_cols: usize) -> Self {
        fit_spans_to_width(vec![StyledSpan { color: None, text }], max_cols)
    }

    fn colored(color: Color, text: String, max_cols: usize) -> Self {
        fit_spans_to_width(
            vec![StyledSpan {
                color: Some(color),
                text,
            }],
            max_cols,
        )
    }

    fn display_width(&self) -> usize {
        self.spans.iter().map(|s| display_width(&s.text)).sum()
    }

    #[cfg(test)]
    fn plain_text(&self) -> String {
        let mut out = String::new();
        for span in &self.spans {
            out.push_str(&span.text);
        }
        out
    }
}

/// Conservative terminal cell width for a single non-control Unicode scalar value.
fn char_display_width(ch: char) -> usize {
    if ch.is_control() {
        return 0;
    }
    let cp = u32::from(ch);
    // Zero-width combining marks and format characters.
    if matches!(
        cp,
        0x0300..=0x036F
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
    ) {
        return 0;
    }
    // Wide CJK, Hangul, Fullwidth forms, and common Emoji blocks.
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2329..=0x232A
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x3FFFD
    ) {
        return 2;
    }
    1
}

fn display_width(text: &str) -> usize {
    text.chars().map(char_display_width).sum()
}

/// Sanitize ANSI/control characters and truncate `text` so its terminal display
/// width never exceeds `max_cols`.
fn truncate_to_width(text: &str, max_cols: usize) -> String {
    let clean = strip_ansi_escapes(text);
    let mut out = String::new();
    let mut used = 0usize;
    for ch in clean.chars() {
        let w = char_display_width(ch);
        if used.saturating_add(w) > max_cols {
            break;
        }
        out.push(ch);
        used = used.saturating_add(w);
    }
    out
}

/// Sanitize ANSI/control characters and keep the rightmost suffix of `text` that
/// fits within `max_cols` (used for active filter editing so newly typed
/// characters stay visible).
fn tail_to_width(text: &str, max_cols: usize) -> String {
    let clean = strip_ansi_escapes(text);
    let mut chars: Vec<char> = Vec::new();
    let mut used = 0usize;
    for ch in clean.chars().rev() {
        let w = char_display_width(ch);
        if used.saturating_add(w) > max_cols {
            break;
        }
        chars.push(ch);
        used = used.saturating_add(w);
    }
    chars.into_iter().rev().collect()
}

/// Truncate or right-pad `text` with ASCII spaces to exact terminal width `target_cols`.
fn pad_right_to_width(text: &str, target_cols: usize) -> String {
    let mut out = truncate_to_width(text, target_cols);
    let used = display_width(&out);
    if used < target_cols {
        out.push_str(&" ".repeat(target_cols.saturating_sub(used)));
    }
    out
}

/// Enforce the hard viewport invariant: strip control characters from every span
/// and clamp total display width across all spans to `max_cols`.
fn fit_spans_to_width(spans: Vec<StyledSpan>, max_cols: usize) -> FrameLine {
    let mut fitted = Vec::with_capacity(spans.len());
    let mut remaining = max_cols;
    for span in spans {
        if remaining == 0 {
            break;
        }
        let text = truncate_to_width(&span.text, remaining);
        let used = display_width(&text);
        if !text.is_empty() {
            fitted.push(StyledSpan {
                color: span.color,
                text,
            });
            remaining = remaining.saturating_sub(used);
        }
    }
    FrameLine { spans: fitted }
}

fn render_compact_bar_gauge(pct: u64, gauge_width: usize) -> String {
    let clamped = pct.min(100);
    let filled = usize::try_from((clamped * gauge_width as u64 + 50) / 100)
        .unwrap_or(0)
        .min(gauge_width);
    let empty = gauge_width.saturating_sub(filled);
    format!("[{}{}]", "#".repeat(filled), "-".repeat(empty))
}

fn build_header_lines(
    state: &CockpitUiState,
    width: usize,
    now_ms: u64,
    osc7577_active: bool,
) -> Vec<FrameLine> {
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
    let dispatch = clean_inline_text(&state.snapshot.dispatch_state).to_uppercase();
    let url = clean_inline_text(&state.url);
    let active_finalizers = state
        .snapshot
        .finalizers
        .iter()
        .filter(|f| f.phase != "terminal")
        .count();

    let row0 = if width >= WIDE_HEADER_MIN_COLS {
        fit_spans_to_width(
            vec![
                StyledSpan {
                    color: Some(Color::Cyan),
                    text: "KILN FACTORY STEERING COCKPIT".to_owned(),
                },
                StyledSpan {
                    color: None,
                    text: format!(
                        "  {url}  |  DISPATCH: {dispatch}  |  RV:{}  |  {fresh_tag}  |  OSC7501:ON  OSC7577:{}",
                        state.snapshot.head_rv,
                        if osc7577_active { "SIGNED" } else { "STANDBY" }
                    ),
                },
            ],
            width,
        )
    } else if width >= MEDIUM_HEADER_MIN_COLS {
        fit_spans_to_width(
            vec![
                StyledSpan {
                    color: Some(Color::Cyan),
                    text: "KILN COCKPIT".to_owned(),
                },
                StyledSpan {
                    color: None,
                    text: format!(
                        "  {url} | DISPATCH: {dispatch} | RV:{} | {fresh_tag}",
                        state.snapshot.head_rv
                    ),
                },
            ],
            width,
        )
    } else {
        fit_spans_to_width(
            vec![
                StyledSpan {
                    color: Some(Color::Cyan),
                    text: "KILN COCKPIT".to_owned(),
                },
                StyledSpan {
                    color: None,
                    text: format!(
                        " | DISPATCH: {dispatch} | RV:{} | {fresh_tag} | {url}",
                        state.snapshot.head_rv
                    ),
                },
            ],
            width,
        )
    };

    let active_view = state.view.as_str().to_uppercase();
    let row1_text = if width >= WIDE_TABS_MIN_COLS {
        format!(
            "[1] Machines ({})  [2] Claims ({})  [3] Work ({})  [4] Panes ({})  [5] Egglog  Finalizers:{active_finalizers}  Active: {active_view}",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
        )
    } else {
        format!(
            "[1]Mach({}) [2]Clm({}) [3]Wrk({}) [4]Pane({}) [5]Egg Fin:{active_finalizers} Active: {active_view}",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
        )
    };

    let mut lines = vec![row0, FrameLine::plain(row1_text, width)];

    if state.editing_filter || !state.filter.is_empty() {
        let prefix = "FILTER: /";
        let cursor = if state.editing_filter { "_" } else { "" };
        let avail = width
            .saturating_sub(prefix.len())
            .saturating_sub(cursor.len());
        let visible_filter = if state.editing_filter {
            tail_to_width(&state.filter, avail)
        } else {
            truncate_to_width(&state.filter, avail)
        };
        lines.push(FrameLine::colored(
            Color::Yellow,
            format!("{prefix}{visible_filter}{cursor}"),
            width,
        ));
    }

    lines.push(FrameLine::plain("-".repeat(width), width));

    if let Some(err) = &state.snapshot.error {
        lines.push(FrameLine::colored(
            Color::Red,
            format!("COORDINATOR ERROR: {}", clean_inline_text(err)),
            width,
        ));
    }

    lines
}

fn build_footer_lines(state: &CockpitUiState, width: usize) -> Vec<FrameLine> {
    let mut lines = vec![FrameLine::plain("-".repeat(width), width)];
    if let Some(notice) = &state.notice {
        lines.push(FrameLine::colored(
            Color::Yellow,
            format!("STATUS: {}", clean_inline_text(notice)),
            width,
        ));
    }
    if state.show_help {
        if width >= WIDE_HELP_MIN_COLS {
            lines.push(FrameLine::plain(
                "KEYS: 1-5/Tab views | / filter | j/k move | d drain | P pause host | p pause dispatch | R renew | x release | Enter capture | e/E egglog | q quit"
                    .to_owned(),
                width,
            ));
        } else {
            lines.push(FrameLine::plain(
                "OPS: d drain | P pause host | p dispatch | R/x claim | Enter pane | e/E egglog"
                    .to_owned(),
                width,
            ));
            lines.push(FrameLine::plain(
                "KEYS: 1-5/Tab views | / filter | j/k move | r refresh | ? close | q quit"
                    .to_owned(),
                width,
            ));
        }
    } else if width >= WIDE_FOOTER_MIN_COLS {
        lines.push(FrameLine::plain(
            "1-5 views · / filter · j/k move · d drain · P host · p dispatch · R/x claim · e/E egglog · ? help · q quit"
                .to_owned(),
            width,
        ));
    } else {
        lines.push(FrameLine::plain(
            "1-5/Tab views · / filter · j/k move · r refresh · ? help · q quit".to_owned(),
            width,
        ));
    }
    lines
}

fn build_machines_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let list = state.filtered_machines();

    let col_header = if width >= WIDE_MACHINES_MIN_COLS {
        "  HOST                STATE       RESOURCE PRESSURE"
    } else if width >= MEDIUM_MACHINES_MIN_COLS {
        "  HOST              STATE      RESOURCE PRESSURE"
    } else {
        "  HOST              STATE      PRESSURE"
    };
    lines.push(FrameLine::plain(col_header.to_owned(), width));

    let remaining = body_budget.saturating_sub(1);
    if remaining == 0 {
        return lines;
    }

    let selected_drift = list.get(state.selected).and_then(|selected_machine| {
        let summary = state.machine_drift.get(&selected_machine.name)?;
        let detail = format_machine_conditions_summary(summary);
        if detail.is_empty() {
            return None;
        }
        let color = match summary.drift_state.as_deref() {
            Some("degraded") => Color::Red,
            Some("drifted" | "unknown") => Color::Yellow,
            _ => Color::Cyan,
        };
        Some((selected_machine.name.clone(), detail, color))
    });

    let reserve_drift_rows = usize::from(selected_drift.is_some() && remaining >= 2);
    let max_list_rows = remaining.saturating_sub(reserve_drift_rows);
    let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);

    let host_col = if width >= WIDE_MACHINES_MIN_COLS {
        18
    } else {
        16
    };
    let state_col = if width >= WIDE_MACHINES_MIN_COLS {
        10
    } else {
        9
    };

    for (idx, m) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == state.selected { ">" } else { " " };
        let st = if m.draining {
            "draining"
        } else {
            m.health.as_str()
        };
        let pressure = if width >= WIDE_MACHINES_MIN_COLS {
            match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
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
            }
        } else if width >= MEDIUM_MACHINES_MIN_COLS {
            match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
                (Some(c), Some(mem), Some(g)) => format!(
                    "CPU {} {:>3}% RAM {} {:>3}% GPU {:>3}%",
                    render_compact_bar_gauge(c, COMPACT_GAUGE_WIDTH),
                    c,
                    render_compact_bar_gauge(mem, COMPACT_GAUGE_WIDTH),
                    mem,
                    g
                ),
                (Some(c), Some(mem), None) => format!(
                    "CPU {} {:>3}% RAM {} {:>3}%",
                    render_compact_bar_gauge(c, COMPACT_GAUGE_WIDTH),
                    c,
                    render_compact_bar_gauge(mem, COMPACT_GAUGE_WIDTH),
                    mem
                ),
                _ => "no pressure sample".to_owned(),
            }
        } else {
            match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
                (Some(c), Some(mem), Some(g)) => format!("CPU {c:>3}% RAM {mem:>3}% GPU {g:>3}%"),
                (Some(c), Some(mem), None) => format!("CPU {c:>3}% RAM {mem:>3}%"),
                _ => "no sample".to_owned(),
            }
        };
        let color = if m.overloaded || m.drift_state.as_deref() == Some("degraded") {
            Color::Red
        } else if m.draining
            || m.pause_reason.is_some()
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
        lines.push(fit_spans_to_width(
            vec![
                StyledSpan {
                    color: None,
                    text: format!("{marker} {}  ", pad_right_to_width(&m.name, host_col)),
                },
                StyledSpan {
                    color: Some(color),
                    text: format!("{}  {pressure}", pad_right_to_width(st, state_col)),
                },
                StyledSpan {
                    color: None,
                    text: format!("{badges}{cond_inline}"),
                },
            ],
            width,
        ));
    }

    if list.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (no matching enrolled machines)".to_owned(),
            width,
        ));
    } else if let Some((machine_name, detail, detail_color)) = selected_drift {
        if lines.len() + 2 <= body_budget {
            lines.push(FrameLine::default());
        }
        if lines.len() < body_budget {
            lines.push(FrameLine::colored(
                detail_color,
                format!("  DRIFT ({}) : {detail}", clean_inline_text(&machine_name)),
                width,
            ));
        }
    }

    lines
}

fn build_claims_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let scope_w = if width >= 110 { 28 } else { 24 };
    let holder_w = if width >= 110 { 21 } else { 18 };
    let mut lines = vec![FrameLine::plain(
        format!(
            "  FENCE  {}  {}  PURPOSE",
            pad_right_to_width("SCOPE", scope_w),
            pad_right_to_width("HOLDER", holder_w),
        ),
        width,
    )];

    let list = state.filtered_claims();
    let max_list_rows = body_budget.saturating_sub(1);
    let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);
    for (idx, c) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == state.selected { ">" } else { " " };
        lines.push(FrameLine::plain(
            format!(
                "{marker} {:<5}  {}  {}  {}",
                c.fence,
                pad_right_to_width(&c.scope, scope_w),
                pad_right_to_width(&c.holder, holder_w),
                clean_inline_text(&c.purpose),
            ),
            width,
        ));
    }
    if list.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (no matching fleet claims)".to_owned(),
            width,
        ));
    }
    lines
}

fn build_work_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let repo_w = if width >= 110 { 28 } else { 22 };
    let mut lines = vec![FrameLine::plain(
        format!(
            "  PRI  STATUS   {}  TITLE",
            pad_right_to_width("REPOSITORY", repo_w)
        ),
        width,
    )];

    let list = state.filtered_work();
    let max_list_rows = body_budget.saturating_sub(1);
    let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);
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
        lines.push(fit_spans_to_width(
            vec![
                StyledSpan {
                    color: None,
                    text: format!("{marker} p{:<2}  ", w.priority),
                },
                StyledSpan {
                    color: Some(color),
                    text: format!("{tag:<8} "),
                },
                StyledSpan {
                    color: None,
                    text: format!(
                        "{}  {}",
                        pad_right_to_width(&w.repository, repo_w),
                        clean_inline_text(&w.title),
                    ),
                },
            ],
            width,
        ));
    }
    if list.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (no matching work items in queue)".to_owned(),
            width,
        ));
    }
    lines
}

fn build_panes_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let host_w = if width >= 110 { 18 } else { 15 };
    let pane_w = if width >= 110 { 12 } else { 9 };
    let cmd_w = if width >= 110 { 20 } else { 13 };
    let mut lines = vec![FrameLine::plain(
        format!(
            "  {}  {}  {}  TITLE",
            pad_right_to_width("HOST", host_w),
            pad_right_to_width("PANE", pane_w),
            pad_right_to_width("COMMAND", cmd_w),
        ),
        width,
    )];

    let list = state.filtered_panes();
    let remaining_after_header = body_budget.saturating_sub(1);
    let preview_lines: Vec<String> = state
        .pane_preview
        .as_deref()
        .map(|preview| {
            preview
                .lines()
                .rev()
                .take(MAX_PANE_PREVIEW_LINES)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(clean_inline_text)
                .collect()
        })
        .unwrap_or_default();
    let osc_needed = usize::from(state.pane_osc_summary.is_some());
    let preview_needed = if preview_lines.is_empty() {
        0
    } else {
        1 + preview_lines.len()
    };
    let extras_needed = osc_needed + preview_needed;
    let max_list_rows = if remaining_after_header > extras_needed {
        remaining_after_header
            .saturating_sub(extras_needed)
            .clamp(1, MAX_PANE_LIST_ROWS)
    } else {
        remaining_after_header.min(MAX_PANE_LIST_ROWS)
    };
    let (start, end) = viewport_slice(list.len(), state.selected, max_list_rows);

    for (idx, p) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == state.selected { ">" } else { " " };
        lines.push(FrameLine::plain(
            format!(
                "{marker} {}  {}  {}  {}",
                pad_right_to_width(&p.machine, host_w),
                pad_right_to_width(&p.pane_id, pane_w),
                pad_right_to_width(&p.command, cmd_w),
                clean_inline_text(&p.title),
            ),
            width,
        ));
    }
    if list.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (no active Herdr panes in kiln session — press r to refresh)".to_owned(),
            width,
        ));
    }
    if let Some(osc) = &state.pane_osc_summary
        && lines.len() < body_budget
    {
        if lines.len() + 2 <= body_budget && preview_lines.is_empty() {
            lines.push(FrameLine::default());
        }
        lines.push(FrameLine::colored(
            Color::Cyan,
            format!("  {}", clean_inline_text(osc)),
            width,
        ));
    }
    if !preview_lines.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  PANE CAPTURE (last 8 lines):".to_owned(),
            width,
        ));
        for preview_line in preview_lines {
            if lines.len() >= body_budget {
                break;
            }
            lines.push(FrameLine::plain(format!("  | {preview_line}"), width));
        }
    }
    lines
}

fn build_egglog_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = vec![FrameLine::plain(
        "EGGLOG BOUNDED EQUALITY SATURATION (kiln-adapter-egglog)".to_owned(),
        width,
    )];
    if lines.len() + 1 < body_budget {
        lines.push(FrameLine::default());
    }
    if let Some(summary) = &state.egglog_summary {
        for line in summary.lines() {
            if lines.len() >= body_budget {
                break;
            }
            lines.push(FrameLine::colored(
                Color::Green,
                format!("  {}", clean_inline_text(line)),
                width,
            ));
        }
    } else {
        for help_line in [
            "  Press [e] for built-in equivalence + 4-version merge self-check,",
            "  or [E] to verify .kiln/egglog-*.json in current working directory.",
        ] {
            if lines.len() >= body_budget {
                break;
            }
            lines.push(FrameLine::plain(help_line.to_owned(), width));
        }
    }
    lines
}

/// Pure frame builder that renders `state` into strictly bounded terminal lines:
/// - `frame.len() <= usize::from(rows)`
/// - every line's terminal display width is `<= usize::from(cols)`
/// - zero raw control characters or ANSI escapes inside text spans.
fn build_screen_frame(
    state: &CockpitUiState,
    cols: u16,
    rows: u16,
    now_ms: u64,
    osc7577_active: bool,
) -> Vec<FrameLine> {
    let width = usize::from(cols).max(1);
    let height = usize::from(rows).max(1);

    let header_lines = build_header_lines(state, width, now_ms, osc7577_active);
    let footer_lines = build_footer_lines(state, width);
    let chrome_rows = header_lines.len().saturating_add(footer_lines.len());
    let body_budget = height.saturating_sub(chrome_rows);

    let mut body_lines = match state.view {
        CockpitView::Machines => build_machines_body(state, width, body_budget),
        CockpitView::Claims => build_claims_body(state, width, body_budget),
        CockpitView::Work => build_work_body(state, width, body_budget),
        CockpitView::Panes => build_panes_body(state, width, body_budget),
        CockpitView::Egglog => build_egglog_body(state, width, body_budget),
    };
    body_lines.truncate(body_budget);

    let mut frame = Vec::with_capacity(height);
    frame.extend(header_lines);
    frame.extend(body_lines);
    if frame.len().saturating_add(footer_lines.len()) < height {
        frame.push(FrameLine::default());
    }
    frame.extend(footer_lines);
    frame.truncate(height);
    frame
}

fn draw_screen(
    stdout: &mut io::Stdout,
    state: &CockpitUiState,
    osc7577_active: bool,
    cols: u16,
    rows: u16,
) -> io::Result<()> {
    let frame = build_screen_frame(state, cols, rows, unix_now_ms(), osc7577_active);
    let width = usize::from(cols);
    let mut buf: Vec<u8> = Vec::with_capacity(width * usize::from(rows) + 512);
    for row_idx in 0..rows {
        queue!(buf, MoveTo(0, row_idx))?;
        let written_cols = if let Some(line) = frame.get(usize::from(row_idx)) {
            for span in &line.spans {
                if let Some(color) = span.color {
                    queue!(
                        buf,
                        SetForegroundColor(color),
                        Print(&span.text),
                        ResetColor
                    )?;
                } else {
                    queue!(buf, Print(&span.text))?;
                }
            }
            line.display_width()
        } else {
            0
        };
        // Avoid CSI 0 K when the cursor is in pending-wrap state at the final column,
        // which would erase the last rendered cell on full-width lines.
        if written_cols < width {
            queue!(buf, Clear(ClearType::UntilNewLine))?;
        }
    }
    stdout.write_all(&buf)?;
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
    fn plain_snapshot_renders_rv_drift_pause_taints_and_finalizers() {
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
                pause_reason: Some("kernel upgrade".into()),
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
            rendered.contains("[DRIFTED] [PAUSED] [taints=2]"),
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

        // 2. Multi-resource incremental delta batch: claim add + pause + drift + finalizer.
        let claim_payload = serde_json::json!({
            "identity": "clm-1",
            "scope": { "target": { "repository": "onixresearch/kiln" } },
            "holder": { "tool": "antigravity", "host": "aspen3" },
            "fence": 77,
            "purpose": "verify watch"
        })
        .to_string();
        let pause_payload = serde_json::json!({
            "Paused": { "reason": "kernel deploy", "since_ms": 1, "drain_deadline_ms": 2 }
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
                { "rv": 16, "kind": "modified", "resource": "machine_scheduling", "key": "aspen3", "payload_json": pause_payload },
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
                .and_then(|m| m.pause_reason.as_deref()),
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

        // 3. Claim deletion (even without payload_json, e.g. sweep) + resume + taints.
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
                .and_then(|m| m.pause_reason.as_deref()),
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

    fn rich_test_ui_state() -> CockpitUiState {
        let mut state = CockpitUiState::new(
            "http://127.0.0.1:41234".to_owned(),
            CockpitView::Machines,
            String::new(),
        );
        state.snapshot = CockpitSnapshot {
            machines: (0..12)
                .map(|i| MachineRow {
                    name: format!("aspen-worker-{i:02}"),
                    health: "available".to_owned(),
                    draining: i == 2,
                    cpu_pct: Some(20 + (i * 7) % 80),
                    mem_pct: Some(30 + (i * 5) % 70),
                    gpu_pct: (i % 2 == 0).then_some(50),
                    overloaded: i == 3,
                    drift_state: Some(if i == 1 { "drifted" } else { "in_sync" }.to_owned()),
                    pause_reason: (i == 2).then(|| "maintenance".to_owned()),
                    taint_count: usize::from(i == 3),
                })
                .collect(),
            claims: (0..10)
                .map(|i| ClaimRow {
                    identity: format!("clm-{i}"),
                    scope: format!("onixresearch/kiln crates/kiln-cli/sub-{i}"),
                    holder: format!("antigravity@aspen-{i}"),
                    fence: 1900 + i,
                    purpose: format!("Long purpose string for bombadil viewport testing #{i}"),
                })
                .collect(),
            work: (0..10)
                .map(|i| WorkRow {
                    repository: format!("onixresearch/project-{i}"),
                    title: format!("Implement strict viewport clamping for terminal #{i}"),
                    priority: (i % 5) + 1,
                    blocked: i == 4,
                    interactive: i == 2,
                    ..WorkRow::default()
                })
                .collect(),
            panes: (0..10)
                .map(|i| PaneRow {
                    machine: format!("aspen-{i}"),
                    pane_id: format!("pane-{i:02}"),
                    command: "antigravity".to_owned(),
                    title: format!("Running test suite in pane #{i} with long title"),
                    ..PaneRow::default()
                })
                .collect(),
            dispatch_state: "running".to_owned(),
            error: None,
            observed_at_ms: 10_000,
            head_rv: 42,
            finalizers: vec![FinalizerRow {
                attempt: "att-1".to_owned(),
                phase: "stuck".to_owned(),
                pending_count: 1,
                stuck_key: Some("worktree_pruned".to_owned()),
                last_error: None,
            }],
            ..CockpitSnapshot::default()
        };
        state.machine_drift.insert(
            "aspen-worker-00".to_owned(),
            MachineDriftSummary {
                drift_state: Some("drifted".to_owned()),
                detail: Some("rev 11223344->a735b146 gen 11/12".to_owned()),
                conditions: vec![
                    MachineConditionSummary {
                        kind: "ready".to_owned(),
                        status: "true".to_owned(),
                        reason: "ok".to_owned(),
                    },
                    MachineConditionSummary {
                        kind: "synced".to_owned(),
                        status: "false".to_owned(),
                        reason: "rev mismatch".to_owned(),
                    },
                ],
            },
        );
        state.pane_osc_summary = Some("OSC 7501: omp:working (Testing cockpit)".to_owned());
        state.pane_preview = Some(
            (0..15)
                .map(|i| format!("output line {i} with extra details"))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        state.egglog_summary = Some(run_local_egglog_self_check());
        state.notice = Some("Operator status notice for testing layout bounds.".to_owned());
        state
    }

    #[test]
    fn screen_frame_fits_strict_viewport_bounds_across_all_views_and_sizes() {
        let mut state = rich_test_ui_state();
        let views = [
            CockpitView::Machines,
            CockpitView::Claims,
            CockpitView::Work,
            CockpitView::Panes,
            CockpitView::Egglog,
        ];
        let sizes = [(80u16, 24u16), (100, 30), (140, 40), (40, 12)];

        for (cols, rows) in sizes {
            for view in views {
                for show_help in [false, true] {
                    state.view = view;
                    state.show_help = show_help;
                    state.clamp_selection();

                    let frame = build_screen_frame(&state, cols, rows, 11_000, true);
                    assert!(
                        frame.len() <= usize::from(rows),
                        "vertical overflow at {cols}x{rows} view={view:?} help={show_help}: {} > {rows}",
                        frame.len()
                    );
                    for (idx, line) in frame.iter().enumerate() {
                        let plain = line.plain_text();
                        assert!(
                            display_width(&plain) <= usize::from(cols),
                            "horizontal overflow at {cols}x{rows} row {idx} view={view:?}: width={} > {cols} ({plain:?})",
                            display_width(&plain)
                        );
                        assert!(
                            !plain.chars().any(char::is_control),
                            "control char leaked on row {idx}: {plain:?}"
                        );
                        assert!(
                            !plain.to_ascii_lowercase().contains("cordon"),
                            "stale cordon vocabulary leaked on row {idx}: {plain:?}"
                        );
                    }

                    if cols >= 80 && rows >= 24 {
                        let row0 = frame.first().map(FrameLine::plain_text).unwrap_or_default();
                        let row1 = frame.get(1).map(FrameLine::plain_text).unwrap_or_default();
                        let last = frame.last().map(FrameLine::plain_text).unwrap_or_default();
                        assert!(
                            row0.contains("KILN")
                                && row0.contains("DISPATCH:")
                                && row0.contains("RV:"),
                            "header missing at {cols}x{rows}: {row0:?}"
                        );
                        assert!(
                            row1.contains("[1]")
                                && row1.contains("[5]")
                                && row1
                                    .contains(&format!("Active: {}", view.as_str().to_uppercase())),
                            "tabs missing at {cols}x{rows}: {row1:?}"
                        );
                        assert!(
                            last.contains("q quit"),
                            "footer missing at bottom for {cols}x{rows} help={show_help}: {last:?}"
                        );
                        if show_help {
                            assert!(
                                last.contains("KEYS:"),
                                "help legend missing KEYS: at {cols}x{rows}: {last:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn screen_frame_strips_injected_ansi_and_preserves_filter_cursor_for_wide_input() {
        let mut state = rich_test_ui_state();
        state.view = CockpitView::Panes;
        state.snapshot.error = Some("bad\x1b[31merror\r\ninjected".to_owned());
        state.notice = Some("status\x1b]7501;spoof\x07line".to_owned());
        state.pane_preview = Some(
            "compiling...\n\x1b]7501;state=working:app=omp:msg=VGVzdA==\x1b\\\n\x1b[32mok\x1b[0m\n"
                .to_owned(),
        );
        state.editing_filter = true;
        state.filter = "日本語フィルタ_long_query_".repeat(4);

        let frame = build_screen_frame(&state, 80, 24, 11_000, false);
        assert!(frame.len() <= 24);
        let mut full_text = String::new();
        for line in &frame {
            let plain = line.plain_text();
            assert!(display_width(&plain) <= 80, "overflow: {plain:?}");
            assert!(
                !plain.chars().any(char::is_control),
                "control char leaked: {plain:?}"
            );
            assert!(
                !plain.contains("[31m") && !plain.contains("[32m") && !plain.contains("]7501;"),
                "raw ANSI/OSC escape fragment leaked: {plain:?}"
            );
            full_text.push_str(&plain);
            full_text.push('\n');
        }
        assert!(full_text.contains("baderrorinjected"), "{full_text}");
        assert!(full_text.contains("statusline"), "{full_text}");
        let filter_line = frame.get(2).map(FrameLine::plain_text).unwrap_or_default();
        assert!(filter_line.starts_with("FILTER: /"), "{filter_line:?}");
        assert!(filter_line.ends_with('_'), "{filter_line:?}");
    }

    #[test]
    fn handle_key_navigation_filter_help_and_clean_quit_transitions() {
        let client = ureq::AgentBuilder::new().build();
        let mut state = rich_test_ui_state();
        let press = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);

        // Tab & BackTab cycle views cleanly.
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::Tab)),
            LoopControl::Continue
        ));
        assert_eq!(state.view, CockpitView::Claims);
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::BackTab)),
            LoopControl::Continue
        ));
        assert_eq!(state.view, CockpitView::Machines);

        // Help toggle with '?' and close with Esc when filter empty.
        assert!(!state.show_help);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('?')));
        assert!(state.show_help);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('?')));
        assert!(!state.show_help);

        // Filter editing: '/' opens, typing 'q' does NOT quit, Esc clears.
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('/')));
        assert!(state.editing_filter);
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::Char('q'))),
            LoopControl::Continue
        ));
        assert_eq!(state.filter, "q");
        let _ = handle_key(&client, &mut state, press(KeyCode::Esc));
        assert!(!state.editing_filter);
        assert!(state.filter.is_empty());

        // Plain 'q' exits cleanly.
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::Char('q'))),
            LoopControl::Quit
        ));
    }
}
