//! Native terminal Steering Cockpit (`kiln cockpit`) with full support for
//! Rex's open terminal protocols:
//!
//! - **OSC 7501** (Program Status Protocol) — reports live fleet health,
//!   active workload, and per-host overload alerts directly to the terminal.
//! - **OSC 7577** (Program Resume Protocol) — signs resume commands with
//!   `OSC7577_TOKEN` so Rex restores `kiln cockpit` at the exact `--url` and
//!   `--view` after a terminal or host restart (clearing only on explicit user
//!   quit, never on `SIGHUP`/`SIGTERM`).
//!
//! Pure core state transitions and frame/protocol builders live separately from
//! the thin imperative HTTP + `crossterm` shell.

use std::collections::BTreeSet;
use std::io::{self, IsTerminal, Write};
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
    ProgramStatusReport, sanitize_osc7501_segment,
};
use serde_json::Value;

const APP_ID: &str = "kiln-cockpit";
const DEFAULT_LOCAL_URL: &str = "http://127.0.0.1:8095";
const DEFAULT_REMOTE_URL: &str = "https://kiln.blr.dev";
const POLL_INTERVAL: Duration = Duration::from_secs(2);
const HTTP_TIMEOUT: Duration = Duration::from_secs(3);

pub const USAGE: &str = "\
usage: kiln cockpit [options]

Native terminal Steering Cockpit for Kiln Factory (OSC 7501 + OSC 7577).

Options:
  --url URL          Fleet or Console base URL (default: auto 127.0.0.1:8095 or https://kiln.blr.dev)
  --view VIEW        Initial view: machines | claims | egglog (default: machines)
  --once             Fetch once, print snapshot to stdout, and exit
  --no-osc           Disable OSC 7501 / OSC 7577 terminal protocol emissions
  --help, -h         Show this help

Keys (interactive):
  1 / 2 / 3 / Tab    Switch view (Machines, Claims, Egglog Verifier)
  j / k / Up / Down  Move selection
  d                  Drain or undrain selected machine (inline y/n confirm)
  p                  Pause or resume fleet dispatch (inline y/n confirm)
  e                  Run Egglog workflow equivalence + 4-version merge proof
  r                  Refresh immediately
  ?                  Toggle command legend
  q / Ctrl-C         Quit cleanly (clears OSC 7501 + OSC 7577 records)";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CockpitView {
    Machines,
    Claims,
    Egglog,
}

impl CockpitView {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Claims => "claims",
            Self::Egglog => "egglog",
        }
    }

    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "machines" => Ok(Self::Machines),
            "claims" => Ok(Self::Claims),
            "egglog" => Ok(Self::Egglog),
            other => Err(format!(
                "unknown view '{other}' (expected machines, claims, or egglog)"
            )),
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Machines => Self::Claims,
            Self::Claims => Self::Egglog,
            Self::Egglog => Self::Machines,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CockpitOptions {
    pub url: Option<String>,
    pub view: CockpitView,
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
                let value = iter
                    .next()
                    .ok_or_else(|| "--view requires machines|claims|egglog".to_owned())?;
                view = CockpitView::parse(&value)?;
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(ParseOutcome::Options(CockpitOptions {
        url,
        view,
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
    pub scope: String,
    pub holder: String,
    pub fence: u64,
    pub purpose: String,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CockpitSnapshot {
    pub machines: Vec<MachineRow>,
    pub claims: Vec<ClaimRow>,
    pub dispatch_state: String,
    pub error: Option<String>,
    pub observed_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PendingConfirm {
    Drain { machine: String, draining: bool },
    DispatchPause { pause: bool },
}

/// Pure UI state for the native terminal cockpit.
#[derive(Clone, Debug)]
struct CockpitUiState {
    url: String,
    view: CockpitView,
    selected: usize,
    show_help: bool,
    pending: Option<PendingConfirm>,
    notice: Option<String>,
    egglog_summary: Option<String>,
    snapshot: CockpitSnapshot,
    active_alert_ids: BTreeSet<String>,
}

impl CockpitUiState {
    fn new(url: String, view: CockpitView) -> Self {
        Self {
            url,
            view,
            selected: 0,
            show_help: false,
            pending: None,
            notice: None,
            egglog_summary: None,
            snapshot: CockpitSnapshot {
                dispatch_state: "connecting".to_owned(),
                ..CockpitSnapshot::default()
            },
            active_alert_ids: BTreeSet::new(),
        }
    }

    fn current_list_len(&self) -> usize {
        match self.view {
            CockpitView::Machines => self.snapshot.machines.len(),
            CockpitView::Claims => self.snapshot.claims.len(),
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

/// Pure function building the exact `argv` used in OSC 7577 Program Resume reports.
#[must_use]
pub fn build_resume_argv(program: &str, url: &str, view: CockpitView) -> Vec<String> {
    vec![
        program.to_owned(),
        "cockpit".to_owned(),
        "--url".to_owned(),
        url.to_owned(),
        "--view".to_owned(),
        view.as_str().to_owned(),
    ]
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
                "{} host(s) overloaded · {} claims · dispatch {}",
                next_alerts.len(),
                snapshot.claims.len(),
                snapshot.dispatch_state
            )),
        }
    } else if !snapshot.claims.is_empty() {
        ProgramStatusReport::root(
            ProgramState::Working,
            APP_ID,
            Some(&format!(
                "{} machines · {} active claims · dispatch {}",
                snapshot.machines.len(),
                snapshot.claims.len(),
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
                scope,
                holder: format!("{tool}@{host}"),
                fence,
                purpose,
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

    match run_interactive(&client, &url, options.view, options.osc_enabled) {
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
    let dispatch_res = fetch_json(client, &format!("{base_url}{prefix}/dispatch/status"));

    match machines_res {
        Ok(machines_val) => {
            let machines = parse_machines_json(&machines_val);
            let claims = claims_res
                .as_ref()
                .map(parse_claims_json)
                .unwrap_or_default();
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
                dispatch_state,
                error: None,
                observed_at_ms: now_ms,
            }
        }
        Err(err) => CockpitSnapshot {
            machines: Vec::new(),
            claims: Vec::new(),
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
) -> Result<(), String> {
    let prefix = api_prefix(base_url);
    let url = format!("{base_url}{prefix}{subpath}");
    let mut req = client
        .post(&url)
        .set("Content-Type", "application/json")
        .set("Origin", base_url);
    if base_url.starts_with("https://") {
        req = req.set("Origin", base_url);
    }
    req.send_json(payload.clone())
        .map(|_| ())
        .map_err(|err| format!("POST {url}: {err}"))
}

fn format_plain_snapshot(url: &str, snap: &CockpitSnapshot) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "KILN STEERING COCKPIT ({url}) · dispatch: {} · claims: {}\n",
        snap.dispatch_state,
        snap.claims.len()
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
            (Some(c), Some(mem), Some(g)) => format!("CPU {c}% · RAM {mem}% · GPU {g}%"),
            (Some(c), Some(mem), None) => format!("CPU {c}% · RAM {mem}%"),
            _ => "no pressure sample".to_owned(),
        };
        let flag = if m.overloaded { " [OVERLOADED]" } else { "" };
        out.push_str(&format!(
            "  - {:<18} {:<10} {}{}\n",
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
    out
}

fn run_interactive(
    client: &ureq::Agent,
    url: &str,
    initial_view: CockpitView,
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

    let mut state = CockpitUiState::new(url.to_owned(), initial_view);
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
            if osc_enabled && state.view != prev_view {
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
        // Explicit user quit: clear OSC 7501 status and OSC 7577 resume record.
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
                };
                match result {
                    Ok(()) => {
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
            state.view = CockpitView::Egglog;
            LoopControl::Continue
        }
        KeyCode::Tab => {
            state.view = state.view.next();
            state.clamp_selection();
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
            if state.view == CockpitView::Machines
                && let Some(machine) = state.snapshot.machines.get(state.selected)
            {
                let next = !machine.draining;
                state.pending = Some(PendingConfirm::Drain {
                    machine: machine.name.clone(),
                    draining: next,
                });
                state.notice = Some(format!(
                    "Confirm {} {}? [y/n]",
                    if next { "DRAIN" } else { "UNDRAIN" },
                    machine.name
                ));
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
        KeyCode::Char('e') => {
            state.view = CockpitView::Egglog;
            state.egglog_summary = Some(run_local_egglog_self_check());
            state.notice = Some("Egglog formal verification complete.".to_owned());
            LoopControl::Continue
        }
        _ => LoopControl::Continue,
    }
}

fn draw_screen(
    stdout: &mut io::Stdout,
    state: &CockpitUiState,
    osc7577_active: bool,
) -> io::Result<()> {
    let (cols, _rows) = terminal::size().unwrap_or((100, 30));
    let width = usize::from(cols).max(40);
    let rule = "-".repeat(width.min(110));

    execute!(stdout, MoveTo(0, 0), Clear(ClearType::All))?;
    execute!(
        stdout,
        SetForegroundColor(Color::Cyan),
        Print("KILN FACTORY STEERING COCKPIT"),
        ResetColor,
        Print(format!(
            "  {}  |  DISPATCH: {}  |  OSC7501:ON  OSC7577:{}\r\n",
            state.url,
            state.snapshot.dispatch_state.to_uppercase(),
            if osc7577_active { "SIGNED" } else { "STANDBY" }
        )),
        Print(format!(
            "[1] Machines ({})   [2] Claims ({})   [3] Egglog Verifier   Active: {}\r\n",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.view.as_str().to_uppercase()
        )),
        Print(format!("{rule}\r\n"))
    )?;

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
            execute!(
                stdout,
                Print("  HOST                STATE       RESOURCE PRESSURE\r\n")
            )?;
            for (idx, m) in state.snapshot.machines.iter().enumerate() {
                let marker = if idx == state.selected { ">" } else { " " };
                let st = if m.draining {
                    "draining"
                } else {
                    m.health.as_str()
                };
                let pressure = match (m.cpu_pct, m.mem_pct, m.gpu_pct) {
                    (Some(c), Some(mem), Some(g)) => {
                        format!("CPU {c:>3}%  RAM {mem:>3}%  GPU {g:>3}%")
                    }
                    (Some(c), Some(mem), None) => format!("CPU {c:>3}%  RAM {mem:>3}%"),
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
            if state.snapshot.machines.is_empty() {
                execute!(stdout, Print("  (no enrolled machines reported)\r\n"))?;
            }
        }
        CockpitView::Claims => {
            execute!(
                stdout,
                Print("  FENCE  SCOPE                         HOLDER                 PURPOSE\r\n")
            )?;
            for (idx, c) in state.snapshot.claims.iter().take(18).enumerate() {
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
            if state.snapshot.claims.is_empty() {
                execute!(stdout, Print("  (no open fleet claims)\r\n"))?;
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
                        "  Press [e] to execute workflow-equivalence + 4-version merge verification.\r\n"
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
                "KEYS: 1-3/Tab views | j/k select | d drain/undrain | p pause/resume | e egglog | r refresh | q quit\r\n"
            )
        )?;
    } else {
        execute!(
            stdout,
            Print(
                "1-3 views · j/k move · d drain · p pause · e egglog · r refresh · ? help · q quit\r\n"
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
            argv: build_resume_argv(program, &state.url, state.view),
            cwd: cwd.map(ToOwned::to_owned),
        },
    };
    if let Ok(seq) = report.encode(token) {
        let _ = stdout.write_all(seq.as_bytes());
        let _ = stdout.flush();
    }
}

fn resolve_resume_program() -> String {
    // Prefer bare "kiln" if invoked via PATH, or absolute executable path so
    // OSC 7577 never emits a forbidden relative path.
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
    fn resume_argv_encodes_valid_osc7577_sequence() {
        let argv = build_resume_argv("kiln", "https://kiln.blr.dev", CockpitView::Claims);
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
    fn local_egglog_self_check_verifies_both_modes() {
        let out = run_local_egglog_self_check();
        assert!(out.contains("Verified"));
    }
}
