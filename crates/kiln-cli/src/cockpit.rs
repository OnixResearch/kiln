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

use std::collections::BTreeSet;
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
  p                  Pause or resume fleet dispatch (inline y/n confirm)
  R / x              Renew (+30m) or release selected claim (inline y/n confirm)
  Enter              Capture selected Herdr pane & parse agent OSC 7501 status
  e / E              Run Egglog self-check (e) or repo .kiln/egglog-*.json check (E)
  r                  Refresh immediately
  ?                  Toggle command legend
  q / Ctrl-C         Quit cleanly (clears OSC 7501 + OSC 7577 records)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CockpitView {
    Machines,
    Claims,
    Work,
    Panes,
    Egglog,
}

impl CockpitView {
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

    fn parse(raw: &str) -> Result<Self, String> {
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

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MachineRow {
    pub name: String,
    pub health: String,
    pub draining: bool,
    pub cpu_pct: Option<u64>,
    pub mem_pct: Option<u64>,
    pub gpu_pct: Option<u64>,
    pub overloaded: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ClaimRow {
    pub identity: String,
    pub scope: String,
    pub holder: String,
    pub fence: u64,
    pub purpose: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WorkRow {
    pub repository: String,
    pub title: String,
    pub priority: u64,
    pub blocked: bool,
    pub interactive: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PaneRow {
    pub machine: String,
    pub pane_id: String,
    pub title: String,
    pub command: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CockpitSnapshot {
    pub machines: Vec<MachineRow>,
    pub claims: Vec<ClaimRow>,
    pub work: Vec<WorkRow>,
    pub panes: Vec<PaneRow>,
    pub dispatch_state: String,
    pub error: Option<String>,
    pub observed_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PendingConfirm {
    Drain {
        machine: String,
        draining: bool,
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
            active_alert_ids: BTreeSet::new(),
        }
    }

    fn matches_filter(&self, haystack: &str) -> bool {
        if self.filter.is_empty() {
            return true;
        }
        haystack
            .to_ascii_lowercase()
            .contains(&self.filter.to_ascii_lowercase())
    }

    fn filtered_machines(&self) -> Vec<&MachineRow> {
        self.snapshot
            .machines
            .iter()
            .filter(|m| self.matches_filter(&m.name) || self.matches_filter(&m.health))
            .collect()
    }

    fn filtered_claims(&self) -> Vec<&ClaimRow> {
        self.snapshot
            .claims
            .iter()
            .filter(|c| {
                self.matches_filter(&c.scope)
                    || self.matches_filter(&c.holder)
                    || self.matches_filter(&c.purpose)
            })
            .collect()
    }

    fn filtered_work(&self) -> Vec<&WorkRow> {
        self.snapshot
            .work
            .iter()
            .filter(|w| self.matches_filter(&w.repository) || self.matches_filter(&w.title))
            .collect()
    }

    fn filtered_panes(&self) -> Vec<&PaneRow> {
        self.snapshot
            .panes
            .iter()
            .filter(|p| {
                self.matches_filter(&p.machine)
                    || self.matches_filter(&p.pane_id)
                    || self.matches_filter(&p.title)
                    || self.matches_filter(&p.command)
            })
            .collect()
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

/// Parse `/v1/machines` or `/api/fleet/machines` JSON into typed [`MachineRow`]s.
#[must_use]
pub fn parse_machines_json(value: &Value) -> Vec<MachineRow> {
    let Some(rows) = value.get("machines").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .map(|m| {
            let name = m
                .get("machine")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let health = m
                .get("health")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned();
            let draining = m.get("draining").and_then(Value::as_bool).unwrap_or(false);
            let pressure = m.get("pressure").and_then(Value::as_object);
            let cpu_pct = pressure
                .and_then(|p| p.get("cpu_permille"))
                .and_then(Value::as_u64)
                .map(|v| v / 10);
            let mem_pct = pressure
                .and_then(|p| p.get("memory_permille"))
                .and_then(Value::as_u64)
                .map(|v| v / 10);
            let gpu_pct = pressure
                .and_then(|p| p.get("gpu_permille"))
                .and_then(Value::as_u64)
                .map(|v| v / 10);
            let overloaded = pressure
                .and_then(|p| p.get("overloaded"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            MachineRow {
                name,
                health,
                draining,
                cpu_pct,
                mem_pct,
                gpu_pct,
                overloaded,
            }
        })
        .collect()
}

/// Parse `/v1/claims` or `/api/fleet/claims` JSON into typed [`ClaimRow`]s.
#[must_use]
pub fn parse_claims_json(value: &Value) -> Vec<ClaimRow> {
    let Some(rows) = value.get("claims").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .map(|c| {
            let identity = c
                .get("identity")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let scope = c
                .pointer("/scope/target/repository")
                .or_else(|| c.pointer("/scope/target/machine"))
                .and_then(Value::as_str)
                .unwrap_or("scope")
                .to_owned();
            let tool = c
                .pointer("/holder/tool")
                .and_then(Value::as_str)
                .unwrap_or("agent");
            let host = c
                .pointer("/holder/host")
                .and_then(Value::as_str)
                .unwrap_or("host");
            let fence = c.get("fence").and_then(Value::as_u64).unwrap_or(0);
            let purpose = c
                .get("purpose")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            ClaimRow {
                identity,
                scope,
                holder: format!("{tool}@{host}"),
                fence,
                purpose,
            }
        })
        .collect()
}

/// Parse `/v1/work` or `/api/fleet/work` JSON into typed [`WorkRow`]s.
#[must_use]
pub fn parse_work_json(value: &Value) -> Vec<WorkRow> {
    let mut out = Vec::new();
    for (key, blocked) in [("ranked", false), ("blocked", true)] {
        if let Some(rows) = value.get(key).and_then(Value::as_array) {
            for w in rows {
                let repository = w
                    .get("repository")
                    .and_then(Value::as_str)
                    .unwrap_or("repo")
                    .to_owned();
                let title = w
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("(untitled)")
                    .to_owned();
                let priority = w.get("priority").and_then(Value::as_u64).unwrap_or(0);
                let interactive = w
                    .get("interactive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                out.push(WorkRow {
                    repository,
                    title,
                    priority,
                    blocked,
                    interactive,
                });
            }
        }
    }
    out
}

/// Parse `/v1/machines/<host>/windows` JSON into typed [`PaneRow`]s.
#[must_use]
pub fn parse_windows_json(machine: &str, value: &Value) -> Vec<PaneRow> {
    let Some(rows) = value.get("windows").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter()
        .map(|w| {
            let pane_id = w
                .get("pane_id")
                .or_else(|| w.get("id"))
                .and_then(Value::as_str)
                .unwrap_or("pane")
                .to_owned();
            let title = w
                .get("title")
                .or_else(|| w.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let command = w
                .get("command")
                .or_else(|| w.get("current_command"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            PaneRow {
                machine: machine.to_owned(),
                pane_id,
                title,
                command,
            }
        })
        .collect()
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
        let snap = fetch_snapshot(&client, &url);
        print!("{}", format_plain_snapshot(&url, &snap));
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

fn fetch_json(client: &ureq::Agent, url: &str) -> Result<Value, String> {
    let resp = client
        .get(url)
        .call()
        .map_err(|err| format!("GET {url}: {err}"))?;
    resp.into_json::<Value>()
        .map_err(|err| format!("decode {url}: {err}"))
}

fn fetch_snapshot(client: &ureq::Agent, base_url: &str) -> CockpitSnapshot {
    let prefix = api_prefix(base_url);
    let now_ms = unix_now_ms();
    let machines_res = fetch_json(client, &format!("{base_url}{prefix}/machines"));
    let claims_res = fetch_json(client, &format!("{base_url}{prefix}/claims"));
    let work_res = fetch_json(client, &format!("{base_url}{prefix}/work"));
    let dispatch_res = fetch_json(client, &format!("{base_url}{prefix}/dispatch/status"));

    match machines_res {
        Ok(machines_val) => {
            let machines = parse_machines_json(&machines_val);
            let claims = claims_res
                .as_ref()
                .map(parse_claims_json)
                .unwrap_or_default();
            let work = work_res.as_ref().map(parse_work_json).unwrap_or_default();
            let mut panes = Vec::new();
            for m in &machines {
                if m.health == "available"
                    && let Ok(win_val) = fetch_json(
                        client,
                        &format!("{base_url}{prefix}/machines/{}/windows", m.name),
                    )
                {
                    panes.extend(parse_windows_json(&m.name, &win_val));
                }
            }
            let dispatch_state = dispatch_res
                .ok()
                .and_then(|v| {
                    v.get("state")
                        .and_then(Value::as_str)
                        .map(ToOwned::to_owned)
                })
                .unwrap_or_else(|| "unknown".to_owned());
            CockpitSnapshot {
                machines,
                claims,
                work,
                panes,
                dispatch_state,
                error: None,
                observed_at_ms: now_ms,
            }
        }
        Err(err) => CockpitSnapshot {
            machines: Vec::new(),
            claims: Vec::new(),
            work: Vec::new(),
            panes: Vec::new(),
            dispatch_state: "unreachable".to_owned(),
            error: Some(err),
            observed_at_ms: 0,
        },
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

fn format_plain_snapshot(url: &str, snap: &CockpitSnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "KILN STEERING COCKPIT ({url}) · dispatch: {} · claims: {} · work: {} · panes: {}\n",
        snap.dispatch_state,
        snap.claims.len(),
        snap.work.len(),
        snap.panes.len()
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
        let flag = if m.overloaded { " [OVERLOADED]" } else { "" };
        out.push_str(&format!(
            "  - {:<18} {:<11} {}{}\n",
            m.name, state, pressure, flag
        ));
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
    let mut user_quit = false;

    loop {
        if term_signal.load(Ordering::Acquire) {
            break;
        }

        if last_poll.elapsed() >= POLL_INTERVAL {
            state.snapshot = fetch_snapshot(client, &state.url);
            state.clamp_selection();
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
            "  {}  |  DISPATCH: {}  |  {}  |  OSC7501:ON  OSC7577:{}\r\n",
            state.url,
            state.snapshot.dispatch_state.to_uppercase(),
            fresh_tag,
            if osc7577_active { "SIGNED" } else { "STANDBY" }
        )),
        Print(format!(
            "[1] Machines ({})  [2] Claims ({})  [3] Work ({})  [4] Panes ({})  [5] Egglog  Active: {}\r\n",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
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
                let color = if m.overloaded {
                    Color::Red
                } else if m.draining || m.health != "available" {
                    Color::Yellow
                } else {
                    Color::Green
                };
                execute!(
                    stdout,
                    Print(format!("{marker} {:<18}  ", m.name)),
                    SetForegroundColor(color),
                    Print(format!("{:<10}  {pressure}", st)),
                    ResetColor,
                    Print(if m.overloaded {
                        "  [OVERLOADED]\r\n"
                    } else {
                        "\r\n"
                    })
                )?;
            }
            if list.is_empty() {
                execute!(stdout, Print("  (no matching enrolled machines)\r\n"))?;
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
                "KEYS: 1-5/Tab views | / filter | j/k move | d drain | p pause | R renew | x release | Enter capture | e/E egglog | q quit\r\n"
            )
        )?;
    } else {
        execute!(
            stdout,
            Print(
                "1-5 views · / filter · j/k move · d drain · p pause · R/x claim · e/E egglog · ? help · q quit\r\n"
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
            }],
            claims: vec![],
            work: vec![],
            panes: vec![],
            dispatch_state: "running".into(),
            error: None,
            observed_at_ms: 1_000,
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
            }],
            claims: vec![],
            work: vec![],
            panes: vec![],
            dispatch_state: "running".into(),
            error: None,
            observed_at_ms: 2_000,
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
}
