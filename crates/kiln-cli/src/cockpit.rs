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
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossterm::cursor::{Hide, MoveTo, Show};
use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::style::{Color, Print, ResetColor, SetForegroundColor};
use crossterm::terminal::{
    self, Clear, ClearType, EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode,
    enable_raw_mode,
};
use crossterm::{execute, queue};
use kiln_core::fleet::action_witnesses::{
    CallerAuthContext, SlurmCairnDagInput, SlurmReadiness, VerifiedClaimRelease,
    VerifiedClaimRenew, VerifiedDispatchToggle, VerifiedMachineDrain, VerifiedMachinePause,
    VerifiedMachineResume, VerifiedMergeTrainFlush, VerifiedMergeTrainPause,
    VerifiedMergeTrainResume, VerifiedProjectsSyncCairns, VerifiedSlurmCairnDagLaunch,
    VerifiedSlurmCairnDagPlan, prove_claim_release, prove_claim_renew, prove_dispatch_toggle,
    prove_machine_drain, prove_machine_pause, prove_machine_resume, prove_merge_train_flush,
    prove_merge_train_pause, prove_merge_train_resume, prove_projects_sync_cairns,
    prove_slurm_cairn_dag_launch, prove_slurm_cairn_dag_plan,
};
use kiln_core::fleet::cairn_dag::CairnLaunchCandidate;
use kiln_core::fleet::scheduling::FleetDisruptionBudget;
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
const STANDARD_HEADER_MIN_COLS: usize = 76;
const WIDE_TABS_MIN_COLS: usize = 148;
const MEDIUM_TABS_MIN_COLS: usize = 104;
const STANDARD_TABS_MIN_COLS: usize = 80;
const WIDE_MACHINES_MIN_COLS: usize = 118;
const MEDIUM_MACHINES_MIN_COLS: usize = 96;
const STANDARD_BODY_MIN_COLS: usize = 74;
const WIDE_FOOTER_MIN_COLS: usize = 118;
const STANDARD_FOOTER_MIN_COLS: usize = 72;
const WIDE_HELP_MIN_COLS: usize = 152;
const STANDARD_HELP_MIN_COLS: usize = 78;
const MAX_PANE_LIST_ROWS_WITH_PREVIEW: usize = 8;
const MAX_PANE_PREVIEW_LINES: usize = 8;
const PANE_CAPTURE_LINES: u32 = 20;
const MAX_ERROR_DETAIL_CHARS: usize = 120;
const PAGE_SCROLL_STEP: isize = 10;
const EVENT_POLL_INTERVAL_MS: u64 = 5;
const AGENT_KINDS: [&str; 4] = ["omp", "claude", "codex", "agy"];

pub const USAGE: &str = "\
usage: kiln cockpit [options]

Native terminal Steering Cockpit for Kiln Factory (OSC 7501 + OSC 7577).

Options:
  --url, --server URL  Fleet or Console base URL (default: auto 127.0.0.1:8095 or https://kiln.blr.dev)
  --view VIEW          Initial view: machines|claims|work|panes|cairn|slurm|merge|egglog (default: machines)
  --filter TEXT        Initial live filter query (restored automatically by OSC 7577)
  --once               Fetch once, print snapshot to stdout, and exit
  --no-osc             Disable OSC 7501 / OSC 7577 terminal protocol emissions
  --help, -h           Show this help

Keys (interactive):
  1-8 / Tab / S-Tab    Switch view (Machines, Claims, Work, Panes, Cairn, Slurm, Merge, Egglog)
  j / k / Up / Down    Move selection
  PgUp / PgDn / ^U/^D  Page up / down (10 rows)
  g / G / Home / End   Jump to top / bottom of list
  /                    Live filter (Enter applies, Esc clears)
  d                    Drain or undrain selected machine (inline y/n confirm)
  P                    Pause or resume selected machine (inline y/n confirm)
  p                    Pause or resume fleet dispatch (inline y/n confirm)
  R / x                Renew (+30m) or release selected claim (inline y/n confirm)
  Enter                Capture selected Herdr pane & parse agent OSC 7501 status
  v / a / t            [Cairn] Toggle Projects/Changes (v), cycle agent (a), cycle partition (t)
  S / D / L            [Cairn] Sync all Cairns (S), Dry-run Slurm DAG (D), Launch Slurm DAG (L)
  m / F                [Merge] Pause/Resume merge train (m), Flush batch (F)
  e / E                Run Egglog self-check (e) or repo .kiln/egglog-*.json check (E)
  r                    Refresh immediately
  ?                    Toggle command legend
  q / Ctrl-C           Quit cleanly (clears OSC 7501 + OSC 7577 records)";

/// Active tab inside the native terminal cockpit (`1`..`8`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum TuiTab {
    Machines,
    Claims,
    Work,
    Panes,
    Cairn,
    Slurm,
    Merge,
    Egglog,
}

impl TuiTab {
    #[cfg(test)]
    pub const ALL: [Self; 8] = [
        Self::Machines,
        Self::Claims,
        Self::Work,
        Self::Panes,
        Self::Cairn,
        Self::Slurm,
        Self::Merge,
        Self::Egglog,
    ];

    #[must_use]
    pub const fn index(self) -> usize {
        match self {
            Self::Machines => 0,
            Self::Claims => 1,
            Self::Work => 2,
            Self::Panes => 3,
            Self::Cairn => 4,
            Self::Slurm => 5,
            Self::Merge => 6,
            Self::Egglog => 7,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Machines => "machines",
            Self::Claims => "claims",
            Self::Work => "work",
            Self::Panes => "panes",
            Self::Cairn => "cairn",
            Self::Slurm => "slurm",
            Self::Merge => "merge",
            Self::Egglog => "egglog",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "machines" => Ok(Self::Machines),
            "claims" => Ok(Self::Claims),
            "work" => Ok(Self::Work),
            "panes" => Ok(Self::Panes),
            "cairn" | "projects" => Ok(Self::Cairn),
            "slurm" => Ok(Self::Slurm),
            "merge" | "merge_queue" | "merge-queue" | "merge_train" => Ok(Self::Merge),
            "egglog" => Ok(Self::Egglog),
            other => Err(format!(
                "unknown view '{other}' (expected machines, claims, work, panes, cairn, slurm, merge, or egglog)"
            )),
        }
    }

    #[must_use]
    pub const fn next(self) -> Self {
        match self {
            Self::Machines => Self::Claims,
            Self::Claims => Self::Work,
            Self::Work => Self::Panes,
            Self::Panes => Self::Cairn,
            Self::Cairn => Self::Slurm,
            Self::Slurm => Self::Merge,
            Self::Merge => Self::Egglog,
            Self::Egglog => Self::Machines,
        }
    }

    #[must_use]
    pub const fn prev(self) -> Self {
        match self {
            Self::Machines => Self::Egglog,
            Self::Claims => Self::Machines,
            Self::Work => Self::Claims,
            Self::Panes => Self::Work,
            Self::Cairn => Self::Panes,
            Self::Slurm => Self::Cairn,
            Self::Merge => Self::Slurm,
            Self::Egglog => Self::Merge,
        }
    }
}

impl From<CockpitView> for TuiTab {
    fn from(view: CockpitView) -> Self {
        match view {
            CockpitView::Machines => Self::Machines,
            CockpitView::Claims => Self::Claims,
            CockpitView::Work => Self::Work,
            CockpitView::Panes => Self::Panes,
            CockpitView::Egglog => Self::Egglog,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CockpitOptions {
    pub url: Option<String>,
    pub view: TuiTab,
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
    let mut view = TuiTab::Machines;
    let mut filter = String::new();
    let mut once = false;
    let mut osc_enabled = true;
    let mut iter = arguments;
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => return Ok(ParseOutcome::Help),
            "--once" => once = true,
            "--no-osc" => osc_enabled = false,
            "--url" | "--server" => {
                let value = iter
                    .next()
                    .ok_or_else(|| format!("{arg} requires a URL argument"))?;
                url = Some(value.trim_end_matches('/').to_owned());
            }
            "--view" => {
                let value = iter.next().ok_or_else(|| {
                    "--view requires machines|claims|work|panes|cairn|slurm|merge|egglog".to_owned()
                })?;
                view = TuiTab::parse(&value)?;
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
    Drain(VerifiedMachineDrain),
    Pause(VerifiedMachinePause),
    Resume(VerifiedMachineResume),
    DispatchPause(VerifiedDispatchToggle),
    RenewClaim {
        witness: VerifiedClaimRenew,
        scope: String,
    },
    ReleaseClaim {
        witness: VerifiedClaimRelease,
        scope: String,
    },
    CairnSyncAll(VerifiedProjectsSyncCairns),
    SlurmCairnDagPlan(VerifiedSlurmCairnDagPlan),
    SlurmCairnDagLaunch(VerifiedSlurmCairnDagLaunch),
    MergeTrainPause(VerifiedMergeTrainPause),
    MergeTrainResume(VerifiedMergeTrainResume),
    MergeTrainFlush(VerifiedMergeTrainFlush),
}

/// Enrolled Cairn project summary parsed from `/v1/projects` + `/v1/cairn/changes`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CairnProjectRow {
    pub name: String,
    pub repository: String,
    pub checkout: Option<String>,
    pub mode: String,
    pub open_changes: usize,
    pub tasks_done: u64,
    pub tasks_total: u64,
}

/// Individual open Cairn change parsed from `/v1/cairn/changes`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CairnChangeRow {
    pub repository: String,
    pub change_id: String,
    pub stage: String,
    pub task_done: u64,
    pub task_total: u64,
    pub depends_on: Vec<String>,
    pub summary: String,
}

/// Slurm partition row parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlurmPartitionRow {
    pub name: String,
    pub state: String,
    pub nodes_idle: u64,
    pub nodes_allocated: u64,
    pub nodes_total: u64,
    pub cpus_idle: u64,
    pub cpus_total: u64,
    pub gpus_idle: u64,
    pub gpus_total: u64,
}

/// Slurm job row parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlurmJobRow {
    pub job_id: String,
    pub name: String,
    pub partition: String,
    pub state: String,
    pub user: String,
    pub elapsed: String,
    pub time_limit: String,
}

/// Slurm cluster status parsed from `/v1/slurm/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlurmStatusRow {
    pub configured: bool,
    pub enabled: bool,
    pub cluster: String,
    pub default_partition: String,
    pub allowed_partitions: Vec<String>,
    pub active_jobs: u64,
    pub max_in_flight: u64,
    pub error: Option<String>,
    pub partitions: Vec<SlurmPartitionRow>,
    pub jobs: Vec<SlurmJobRow>,
}

/// One queued or in-flight PR in the Merge Queue.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MergeQueueEntryRow {
    pub state: String,
    pub position: Option<u64>,
    pub pr_number: u64,
    pub author: String,
    pub fifo_skips: u64,
    pub paths_summary: String,
}

/// Merge Train status parsed from `/v1/snapshot` `merge_train` or `/v1/merge-train/status`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MergeQueueStatusRow {
    pub repository: String,
    pub target_branch: String,
    pub target_base_sha: String,
    pub paused: bool,
    pub paused_reason: Option<String>,
    pub grouping_mode: String,
    pub active_batch_summary: Option<String>,
    pub bisect_phase: Option<String>,
    pub enqueued_total: u64,
    pub landed_total: u64,
    pub ci_runs_total: u64,
    pub reorders_total: u64,
    pub ejected_total: u64,
    pub entries: Vec<MergeQueueEntryRow>,
}

/// Fair-share tenant row parsed from `/v1/fairness`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FairnessTenantRow {
    pub tenant: String,
    pub active_attempts: u64,
    pub max_active_attempts: u64,
    pub queued_work: u64,
    pub dominant_share_pct: u64,
}

/// Fair-share cluster summary parsed from `/v1/fairness`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FairnessSummaryRow {
    pub total_attempt_slots: u64,
    pub active_attempts: u64,
    pub total_gpu_slots: u64,
    pub active_gpu_slots: u64,
    pub tenants: Vec<FairnessTenantRow>,
}

/// Extended fleet telemetry fetched alongside [`CockpitSnapshot`].
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CockpitExtras {
    pub machine_slots: BTreeMap<String, String>,
    pub disruption_budgets: Vec<FleetDisruptionBudget>,
    pub cairn_projects: Vec<CairnProjectRow>,
    pub cairn_changes: Vec<CairnChangeRow>,
    pub slurm: Option<SlurmStatusRow>,
    pub merge_queue: Option<MergeQueueStatusRow>,
    pub fairness: Option<FairnessSummaryRow>,
}

/// Sub-view mode inside the Cairn tab (`v` toggles).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CairnSubMode {
    Projects,
    Changes,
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
    view: TuiTab,
    filter: String,
    editing_filter: bool,
    selected_by_tab: [usize; 8],
    show_help: bool,
    pending: Option<PendingConfirm>,
    notice: Option<String>,
    egglog_summary: Option<String>,
    pane_preview: Option<String>,
    pane_osc_summary: Option<String>,
    cairn_submode: CairnSubMode,
    cairn_agent_idx: usize,
    cairn_partition_idx: usize,
    snapshot: CockpitSnapshot,
    machine_drift: BTreeMap<String, MachineDriftSummary>,
    extras: CockpitExtras,
    last_bookmark_rv: u64,
    active_alert_ids: BTreeSet<String>,
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    let trimmed = needle.trim();
    if trimmed.is_empty() {
        return true;
    }
    haystack.to_lowercase().contains(&trimmed.to_lowercase())
}

impl CockpitUiState {
    fn new(url: String, view: TuiTab, filter: String) -> Self {
        Self {
            url,
            view,
            filter,
            editing_filter: false,
            selected_by_tab: [0; 8],
            show_help: false,
            pending: None,
            notice: None,
            egglog_summary: None,
            pane_preview: None,
            pane_osc_summary: None,
            cairn_submode: CairnSubMode::Projects,
            cairn_agent_idx: 0,
            cairn_partition_idx: 0,
            snapshot: CockpitSnapshot {
                dispatch_state: "connecting".to_owned(),
                ..CockpitSnapshot::default()
            },
            machine_drift: BTreeMap::new(),
            extras: CockpitExtras::default(),
            last_bookmark_rv: 0,
            active_alert_ids: BTreeSet::new(),
        }
    }

    const fn selected(&self) -> usize {
        self.selected_by_tab[self.view.index()]
    }

    fn set_selected(&mut self, value: usize) {
        self.selected_by_tab[self.view.index()] = value;
    }

    const fn cairn_agent_kind(&self) -> &'static str {
        AGENT_KINDS[self.cairn_agent_idx % AGENT_KINDS.len()]
    }

    fn cairn_partition(&self) -> Option<String> {
        let parts = self
            .extras
            .slurm
            .as_ref()
            .map(|s| s.allowed_partitions.as_slice())
            .unwrap_or(&[]);
        if self.cairn_partition_idx == 0 || parts.is_empty() {
            None
        } else {
            parts.get(self.cairn_partition_idx - 1).cloned()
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

    fn filtered_cairn_projects(&self) -> Vec<&CairnProjectRow> {
        self.extras
            .cairn_projects
            .iter()
            .filter(|p| {
                contains_ci(&p.name, &self.filter)
                    || contains_ci(&p.repository, &self.filter)
                    || contains_ci(&p.mode, &self.filter)
            })
            .collect()
    }

    fn filtered_cairn_changes(&self) -> Vec<&CairnChangeRow> {
        self.extras
            .cairn_changes
            .iter()
            .filter(|c| {
                contains_ci(&c.repository, &self.filter)
                    || contains_ci(&c.change_id, &self.filter)
                    || contains_ci(&c.stage, &self.filter)
                    || contains_ci(&c.summary, &self.filter)
            })
            .collect()
    }

    fn filtered_slurm_jobs(&self) -> Vec<&SlurmJobRow> {
        self.extras
            .slurm
            .as_ref()
            .map(|s| {
                s.jobs
                    .iter()
                    .filter(|j| {
                        contains_ci(&j.job_id, &self.filter)
                            || contains_ci(&j.name, &self.filter)
                            || contains_ci(&j.partition, &self.filter)
                            || contains_ci(&j.state, &self.filter)
                            || contains_ci(&j.user, &self.filter)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn filtered_merge_entries(&self) -> Vec<&MergeQueueEntryRow> {
        self.extras
            .merge_queue
            .as_ref()
            .map(|m| {
                m.entries
                    .iter()
                    .filter(|e| {
                        contains_ci(&e.author, &self.filter)
                            || contains_ci(&e.state, &self.filter)
                            || contains_ci(&e.paths_summary, &self.filter)
                            || contains_ci(&format!("#{}", e.pr_number), &self.filter)
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn current_list_len(&self) -> usize {
        match self.view {
            TuiTab::Machines => self.filtered_machines().len(),
            TuiTab::Claims => self.filtered_claims().len(),
            TuiTab::Work => self.filtered_work().len(),
            TuiTab::Panes => self.filtered_panes().len(),
            TuiTab::Cairn => match self.cairn_submode {
                CairnSubMode::Projects => self.filtered_cairn_projects().len(),
                CairnSubMode::Changes => self.filtered_cairn_changes().len(),
            },
            TuiTab::Slurm => self.filtered_slurm_jobs().len(),
            TuiTab::Merge => self.filtered_merge_entries().len(),
            TuiTab::Egglog => 0,
        }
    }

    fn clamp_selection(&mut self) {
        let len = self.current_list_len();
        let cur = self.selected();
        if len == 0 {
            self.set_selected(0);
        } else if cur >= len {
            self.set_selected(len - 1);
        }
    }

    fn move_cursor(&mut self, delta: isize) {
        let len = self.current_list_len();
        if len == 0 {
            self.set_selected(0);
            return;
        }
        let next = self.selected().saturating_add_signed(delta);
        self.set_selected(next.min(len - 1));
    }

    fn jump_top(&mut self) {
        self.set_selected(0);
    }

    fn jump_bottom(&mut self) {
        let len = self.current_list_len();
        self.set_selected(len.saturating_sub(1));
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
#[cfg(test)]
#[must_use]
pub fn build_resume_argv(program: &str, url: &str, view: CockpitView, filter: &str) -> Vec<String> {
    build_resume_argv_for_tab(program, url, view.into(), filter)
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

fn format_claim_scope_value(value: &Value) -> String {
    let target = value
        .pointer("/scope/target/repository")
        .or_else(|| value.pointer("/scope/target/machine"))
        .and_then(Value::as_str)
        .unwrap_or("scope");
    let path = value
        .pointer("/scope/path/path")
        .or_else(|| value.pointer("/scope/path"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    match path {
        Some("whole") => format!("{target} ."),
        Some(p) => format!("{target} {p}"),
        None => target.to_owned(),
    }
}

/// Enrich parsed [`ClaimRow`] entries with `/scope/path/path` from raw `/v1/snapshot`
/// or `/v1/claims` JSON so distinct path claims on the same repository stay distinguishable.
pub fn enrich_claim_scopes_from_json(claims: &mut [ClaimRow], raw: &str) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    let arr = val
        .pointer("/claims/claims")
        .and_then(Value::as_array)
        .or_else(|| val.get("claims").and_then(Value::as_array));
    let Some(rows) = arr else {
        return;
    };
    let mut by_id: BTreeMap<String, (String, Option<u64>, Option<String>)> = BTreeMap::new();
    let mut by_fence: BTreeMap<u64, (String, Option<u64>, Option<String>)> = BTreeMap::new();
    for item in rows {
        let scope = format_claim_scope_value(item);
        let expires_ms = item.get("expires_ms").and_then(Value::as_u64);
        let state = match item.get("state") {
            Some(Value::String(s)) => Some(s.clone()),
            Some(Value::Object(map)) => map.keys().next().cloned(),
            _ => None,
        };
        if let Some(id) = item.get("identity").and_then(Value::as_str)
            && !id.is_empty()
        {
            by_id.insert(id.to_owned(), (scope.clone(), expires_ms, state.clone()));
        }
        if let Some(fence) = item.get("fence").and_then(Value::as_u64)
            && fence > 0
        {
            by_fence.insert(fence, (scope, expires_ms, state));
        }
    }
    for claim in claims {
        if let Some((full, expires_ms, state)) = by_id
            .get(&claim.identity)
            .or_else(|| by_fence.get(&claim.fence))
        {
            claim.scope = full.clone();
            if claim.expires_ms.is_none() {
                claim.expires_ms = *expires_ms;
            }
            if claim.state.is_none() {
                claim.state = state.clone();
            }
        }
    }
}

/// Parse `scheduling.disruption_budgets` from `/v1/snapshot` JSON.
#[must_use]
pub fn parse_disruption_budgets_json(raw: &str) -> Vec<FleetDisruptionBudget> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return Vec::new();
    };
    val.pointer("/scheduling/disruption_budgets")
        .or_else(|| val.get("disruption_budgets"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    serde_json::from_value::<FleetDisruptionBudget>(item.clone()).ok()
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Parse per-machine agent slot summaries (`"aspen3" -> "omp 2/2 free"`) from
/// `/v1/snapshot` or `/v1/machines`.
#[must_use]
pub fn parse_machine_slots_json(raw: &str) -> BTreeMap<String, String> {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        return BTreeMap::new();
    };
    let arr = val
        .pointer("/machines/machines")
        .and_then(Value::as_array)
        .or_else(|| val.get("machines").and_then(Value::as_array));
    let Some(rows) = arr else {
        return BTreeMap::new();
    };
    let mut out = BTreeMap::new();
    for m in rows {
        let Some(name) = m.get("machine").and_then(Value::as_str) else {
            continue;
        };
        let Some(slots_obj) = m.get("slots").and_then(Value::as_object) else {
            continue;
        };
        let mut parts = Vec::new();
        for (agent, info) in slots_obj {
            let free = info.get("free").and_then(Value::as_u64).unwrap_or(0);
            let cap = info.get("capacity").and_then(Value::as_u64).unwrap_or(0);
            parts.push(format!("{agent} {free}/{cap} free"));
        }
        if !parts.is_empty() {
            out.insert(name.to_owned(), parts.join(", "));
        }
    }
    out
}

/// Pure parser combining `/v1/projects` and `/v1/cairn/changes` JSON into sorted
/// project summaries and open Cairn change rows.
#[must_use]
pub fn parse_cairn_projects_and_changes_json(
    projects_raw: Option<&str>,
    changes_raw: Option<&str>,
) -> (Vec<CairnProjectRow>, Vec<CairnChangeRow>) {
    let mut changes = Vec::new();
    if let Some(raw) = changes_raw
        && let Ok(val) = serde_json::from_str::<Value>(raw)
        && let Some(arr) = val.get("changes").and_then(Value::as_array)
    {
        for item in arr {
            if item
                .get("archived")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                continue;
            }
            let repository = item
                .get("repository")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .unwrap_or_default();
            let change_id = item
                .get("change_id")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .unwrap_or_default();
            if repository.is_empty() || change_id.is_empty() {
                continue;
            }
            let stage = item
                .get("stage")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "open".to_owned());
            let task_done = item.get("task_done").and_then(Value::as_u64).unwrap_or(0);
            let task_total = item.get("task_total").and_then(Value::as_u64).unwrap_or(0);
            let depends_on = item
                .get("depends_on")
                .and_then(Value::as_array)
                .map(|deps| {
                    deps.iter()
                        .filter_map(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            let summary = item
                .get("summary")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .unwrap_or_default();
            changes.push(CairnChangeRow {
                repository,
                change_id,
                stage,
                task_done,
                task_total,
                depends_on,
                summary,
            });
        }
    }

    let mut projects = Vec::new();
    if let Some(raw) = projects_raw
        && let Ok(val) = serde_json::from_str::<Value>(raw)
        && let Some(arr) = val.get("projects").and_then(Value::as_array)
    {
        for item in arr {
            let repository = item
                .get("repository")
                .or_else(|| item.get("repo"))
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .unwrap_or_default();
            if repository.is_empty() {
                continue;
            }
            let name = item
                .get("project")
                .or_else(|| item.get("name"))
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| repository.clone());
            let mode = item
                .get("mode")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "manual".to_owned());
            let checkout = item
                .get("checkout")
                .and_then(Value::as_str)
                .map(clean_inline_text)
                .filter(|s| !s.is_empty());
            let mut open_changes = 0usize;
            let mut tasks_done = 0u64;
            let mut tasks_total = 0u64;
            for ch in &changes {
                if ch.repository.eq_ignore_ascii_case(&repository) {
                    open_changes += 1;
                    tasks_done = tasks_done.saturating_add(ch.task_done);
                    tasks_total = tasks_total.saturating_add(ch.task_total);
                }
            }
            projects.push(CairnProjectRow {
                name,
                repository,
                checkout,
                mode,
                open_changes,
                tasks_done,
                tasks_total,
            });
        }
    }
    (projects, changes)
}

/// Pure parser for `/v1/slurm/status` JSON.
#[must_use]
pub fn parse_slurm_status_json(raw: &str) -> Option<SlurmStatusRow> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let configured = obj
        .get("configured")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(false);
    let cluster = obj
        .get("cluster")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "slurm".to_owned());
    let default_partition = obj
        .get("default_partition")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .unwrap_or_default();
    let allowed_partitions: Vec<String> = obj
        .get("allowed_partitions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let partitions: Vec<SlurmPartitionRow> = obj
        .get("partitions")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|p| {
                    let name = p
                        .get("name")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .unwrap_or_else(|| "unknown".to_owned());
                    SlurmPartitionRow {
                        name,
                        state: p
                            .get("state")
                            .and_then(Value::as_str)
                            .map(clean_inline_text)
                            .unwrap_or_else(|| "unknown".to_owned()),
                        nodes_idle: p.get("nodes_idle").and_then(Value::as_u64).unwrap_or(0),
                        nodes_allocated: p
                            .get("nodes_allocated")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        nodes_total: p.get("nodes_total").and_then(Value::as_u64).unwrap_or(0),
                        cpus_idle: p.get("cpus_idle").and_then(Value::as_u64).unwrap_or(0),
                        cpus_total: p.get("cpus_total").and_then(Value::as_u64).unwrap_or(0),
                        gpus_idle: p.get("gpus_idle").and_then(Value::as_u64).unwrap_or(0),
                        gpus_total: p.get("gpus_total").and_then(Value::as_u64).unwrap_or(0),
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let jobs: Vec<SlurmJobRow> = obj
        .get("jobs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .map(|j| {
                    let job_id = j
                        .get("external_ref")
                        .or_else(|| j.get("job_id"))
                        .or_else(|| j.get("id"))
                        .map(|v| match v {
                            Value::String(s) => clean_inline_text(s),
                            Value::Number(n) => n.to_string(),
                            _ => "-".to_owned(),
                        })
                        .unwrap_or_else(|| "-".to_owned());
                    let elapsed = j
                        .get("elapsed")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            j.get("elapsed_secs").and_then(Value::as_u64).map(|secs| {
                                format!(
                                    "{:02}:{:02}:{:02}",
                                    secs / 3600,
                                    (secs % 3600) / 60,
                                    secs % 60
                                )
                            })
                        })
                        .unwrap_or_else(|| "-".to_owned());
                    let time_limit = j
                        .get("time_limit")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            j.get("time_limit_minutes")
                                .and_then(Value::as_u64)
                                .map(|mins| format!("{:02}:{:02}:00", mins / 60, mins % 60))
                        })
                        .unwrap_or_else(|| "-".to_owned());
                    SlurmJobRow {
                        job_id,
                        name: j
                            .get("name")
                            .and_then(Value::as_str)
                            .map(clean_inline_text)
                            .unwrap_or_else(|| "-".to_owned()),
                        partition: j
                            .get("partition")
                            .and_then(Value::as_str)
                            .map(clean_inline_text)
                            .unwrap_or_else(|| "-".to_owned()),
                        state: j
                            .get("state")
                            .and_then(Value::as_str)
                            .map(clean_inline_text)
                            .unwrap_or_else(|| "unknown".to_owned()),
                        user: j
                            .get("user")
                            .or_else(|| j.get("tenant"))
                            .and_then(Value::as_str)
                            .map(clean_inline_text)
                            .unwrap_or_else(|| "-".to_owned()),
                        elapsed,
                        time_limit,
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let active_jobs = obj
        .get("active_jobs")
        .and_then(Value::as_u64)
        .unwrap_or(jobs.len() as u64);
    let max_in_flight = obj
        .get("max_in_flight")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let error = obj
        .get("error")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty());

    Some(SlurmStatusRow {
        configured,
        enabled,
        cluster,
        default_partition,
        allowed_partitions,
        active_jobs,
        max_in_flight,
        error,
        partitions,
        jobs,
    })
}

/// Pure parser for `/v1/merge-train/status` or `/v1/snapshot` `merge_train` JSON.
#[must_use]
pub fn parse_merge_queue_json(raw: &str) -> Option<MergeQueueStatusRow> {
    let root: Value = serde_json::from_str(raw).ok()?;
    let mt = root
        .get("merge_train")
        .and_then(Value::as_object)
        .or_else(|| root.as_object())?;
    if !mt.contains_key("repository") && !mt.contains_key("queue") {
        return None;
    }
    let repository = mt
        .get("repository")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(unbound)".to_owned());
    let target_branch = mt
        .get("target_branch")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "dev".to_owned());
    let target_base_sha = mt
        .get("target_base_sha")
        .and_then(Value::as_str)
        .map(short_rev)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "none".to_owned());
    let paused = mt.get("paused").and_then(Value::as_bool).unwrap_or(false);
    let paused_reason = mt
        .get("paused_reason")
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty());
    let grouping_mode = mt
        .get("policy")
        .and_then(|p| p.get("grouping_mode"))
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "strict_fifo".to_owned());
    let bisect_phase = mt
        .get("bisect")
        .and_then(|b| b.get("phase"))
        .and_then(|p| p.get("kind"))
        .and_then(Value::as_str)
        .map(clean_inline_text)
        .filter(|s| !s.is_empty());
    let active_batch_summary = mt.get("active_batch").and_then(Value::as_object).map(|b| {
        let id = b
            .get("batch_id")
            .and_then(Value::as_str)
            .map(clean_inline_text)
            .unwrap_or_else(|| "active".to_owned());
        let cnt = b
            .get("entries")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        format!("{id} ({cnt} PRs)")
    });
    let m = mt.get("metrics").and_then(Value::as_object);
    let metric = |k: &str| {
        m.and_then(|o| o.get(k))
            .and_then(Value::as_u64)
            .unwrap_or(0)
    };
    let mut entries = Vec::new();
    let format_paths = |entry: &Value| -> String {
        let Some(arr) = entry.get("touched_paths").and_then(Value::as_array) else {
            return "0".to_owned();
        };
        if arr.is_empty() {
            return "0".to_owned();
        }
        let sample: Vec<String> = arr
            .iter()
            .take(2)
            .filter_map(Value::as_str)
            .map(clean_inline_text)
            .collect();
        let extra = arr.len().saturating_sub(sample.len());
        if extra > 0 {
            format!("{} ({}, +{extra})", arr.len(), sample.join(", "))
        } else {
            format!("{} ({})", arr.len(), sample.join(", "))
        }
    };
    if let Some(batch) = mt.get("active_batch").and_then(Value::as_object)
        && let Some(batch_entries) = batch.get("entries").and_then(Value::as_array)
    {
        let st = if batch
            .get("is_bisect_probe")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            "BISECT"
        } else {
            "ACTIVE"
        };
        for entry in batch_entries {
            entries.push(MergeQueueEntryRow {
                state: st.to_owned(),
                position: None,
                pr_number: entry.get("pr_number").and_then(Value::as_u64).unwrap_or(0),
                author: entry
                    .get("author")
                    .and_then(Value::as_str)
                    .map(clean_inline_text)
                    .unwrap_or_else(|| "unknown".to_owned()),
                fifo_skips: entry.get("fifo_skips").and_then(Value::as_u64).unwrap_or(0),
                paths_summary: format_paths(entry),
            });
        }
    }
    if let Some(queue) = mt.get("queue").and_then(Value::as_array) {
        for item in queue {
            let pos = item.get("position").and_then(Value::as_u64);
            let entry = item.get("entry").unwrap_or(item);
            entries.push(MergeQueueEntryRow {
                state: "QUEUED".to_owned(),
                position: pos,
                pr_number: entry.get("pr_number").and_then(Value::as_u64).unwrap_or(0),
                author: entry
                    .get("author")
                    .and_then(Value::as_str)
                    .map(clean_inline_text)
                    .unwrap_or_else(|| "unknown".to_owned()),
                fifo_skips: entry.get("fifo_skips").and_then(Value::as_u64).unwrap_or(0),
                paths_summary: format_paths(entry),
            });
        }
    }

    Some(MergeQueueStatusRow {
        repository,
        target_branch,
        target_base_sha,
        paused,
        paused_reason,
        grouping_mode,
        active_batch_summary,
        bisect_phase,
        enqueued_total: metric("enqueued_total"),
        landed_total: metric("landed_total"),
        ci_runs_total: metric("batch_ci_runs_total"),
        reorders_total: metric("conflict_aware_reorders_total"),
        ejected_total: metric("bisect_ejected_total")
            .saturating_add(metric("interacting_pair_ejected_total")),
        entries,
    })
}

/// Pure parser for `/v1/fairness` JSON.
#[must_use]
pub fn parse_fairness_json(raw: &str) -> Option<FairnessSummaryRow> {
    let val: Value = serde_json::from_str(raw).ok()?;
    let obj = val.as_object()?;
    let tenants = obj
        .get("tenants")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|t| {
                    let tenant = t
                        .get("tenant")
                        .and_then(Value::as_str)
                        .map(clean_inline_text)
                        .filter(|s| !s.is_empty())?;
                    Some(FairnessTenantRow {
                        tenant,
                        active_attempts: t
                            .get("active_attempts")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        max_active_attempts: t
                            .get("max_active_attempts")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                        queued_work: t.get("queued_work").and_then(Value::as_u64).unwrap_or(0),
                        dominant_share_pct: t
                            .get("dominant_share_pct")
                            .and_then(Value::as_u64)
                            .unwrap_or(0),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(FairnessSummaryRow {
        total_attempt_slots: obj
            .get("total_attempt_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        active_attempts: obj
            .get("active_attempts")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        total_gpu_slots: obj
            .get("total_gpu_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        active_gpu_slots: obj
            .get("active_gpu_slots")
            .and_then(Value::as_u64)
            .unwrap_or(0),
        tenants,
    })
}

/// Pure formatter for `POST /v1/slurm/cairn-dag/launch` responses (handles dry-run
/// planned counts accurately when `submitted_count == 0`).
#[must_use]
pub fn format_slurm_cairn_dag_response(val: &Value) -> String {
    let wave = val.get("wave_id").and_then(Value::as_str).unwrap_or("wave");
    let repo = val
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or("repo");
    let agent = val
        .get("agent_kind")
        .and_then(Value::as_str)
        .unwrap_or("omp");
    let part = val
        .get("partition")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(|p| format!(" part={p}"))
        .unwrap_or_default();
    let dry_run = val.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
    let submitted = val
        .get("submitted_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let skipped = val
        .get("skipped_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if dry_run {
        let planned_nodes = val
            .get("nodes")
            .and_then(Value::as_array)
            .map_or(0u64, |nodes| {
                nodes
                    .iter()
                    .filter(|n| {
                        n.get("skipped_reason")
                            .and_then(Value::as_str)
                            .is_none_or(|s| s.is_empty())
                    })
                    .count() as u64
            })
            .max(submitted);
        format!(
            "Slurm DAG (dry-run) {wave}: {planned_nodes} planned, {skipped} skipped ({repo} agent={agent}{part})"
        )
    } else {
        format!(
            "Slurm DAG {wave}: {submitted} submitted, {skipped} skipped ({repo} agent={agent}{part})"
        )
    }
}

/// Pure formatter for `POST /v1/projects/sync-cairns` responses.
#[must_use]
pub fn format_cairn_sync_response(val: &Value) -> String {
    let imported = val
        .get("total_imported")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let skipped = val
        .get("total_skipped")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let failed = val.get("total_failed").and_then(Value::as_u64).unwrap_or(0);
    let projects = val
        .get("summaries")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    format!(
        "Cairn sync complete: {imported} imported, {skipped} skipped, {failed} failed ({projects} projects)"
    )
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
    let scope = format_claim_scope_value(value);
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
    let expires_ms = value.get("expires_ms").and_then(Value::as_u64);
    let state = match value.get("state") {
        Some(Value::String(s)) => Some(s.clone()),
        Some(Value::Object(map)) => map.keys().next().cloned(),
        _ => None,
    };
    Some(ClaimRow {
        identity,
        scope,
        holder: format!("{tool}@{host}"),
        fence,
        purpose,
        expires_ms,
        state,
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
        let (snap, drift_map, extras) = fetch_snapshot_bundle(&client, &url);
        print!(
            "{}",
            format_plain_snapshot_full(&url, &snap, &drift_map, &extras)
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

fn extract_server_error_message(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        for key in ["error", "message", "detail"] {
            if let Some(msg) = val.get(key).and_then(Value::as_str) {
                let clean = clean_inline_text(msg);
                if !clean.is_empty() {
                    return Some(truncate_to_width(&clean, MAX_ERROR_DETAIL_CHARS));
                }
            }
        }
    }
    let clean = clean_inline_text(trimmed);
    if clean.is_empty() {
        None
    } else {
        Some(truncate_to_width(&clean, MAX_ERROR_DETAIL_CHARS))
    }
}

fn short_url_path(url: &str) -> &str {
    if let Some(after_scheme) = url.split_once("://").map(|(_, rest)| rest)
        && let Some(idx) = after_scheme.find('/')
    {
        return &after_scheme[idx..];
    }
    url
}

fn format_ureq_error(method: &str, url: &str, err: ureq::Error) -> String {
    let path = short_url_path(url);
    match err {
        ureq::Error::Status(code, resp) => {
            let detail = resp
                .into_string()
                .ok()
                .and_then(|body| extract_server_error_message(&body));
            match detail {
                Some(msg) => format!("HTTP {code} {path}: {msg}"),
                None => format!("HTTP {code} {path}"),
            }
        }
        ureq::Error::Transport(transport) => {
            let msg = transport
                .message()
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("{:?}", transport.kind()));
            format!(
                "{method} {path}: {}",
                truncate_to_width(&msg, MAX_ERROR_DETAIL_CHARS)
            )
        }
    }
}

fn fetch_text(client: &ureq::Agent, url: &str) -> Result<String, String> {
    let resp = client
        .get(url)
        .call()
        .map_err(|err| format_ureq_error("GET", url, err))?;
    resp.into_string()
        .map_err(|err| format!("decode {}: {err}", short_url_path(url)))
}

fn fetch_cockpit_extras(
    client: &ureq::Agent,
    base_url: &str,
    prefix: &str,
    snap_raw: Option<&str>,
) -> CockpitExtras {
    let machine_slots = snap_raw.map(parse_machine_slots_json).unwrap_or_default();
    let disruption_budgets = snap_raw
        .map(parse_disruption_budgets_json)
        .unwrap_or_default();
    let projects_raw = fetch_text(client, &format!("{base_url}{prefix}/projects")).ok();
    let changes_raw = fetch_text(client, &format!("{base_url}{prefix}/cairn/changes")).ok();
    let (cairn_projects, cairn_changes) =
        parse_cairn_projects_and_changes_json(projects_raw.as_deref(), changes_raw.as_deref());
    let slurm = fetch_text(client, &format!("{base_url}{prefix}/slurm/status"))
        .ok()
        .and_then(|raw| parse_slurm_status_json(&raw));
    let merge_queue = snap_raw.and_then(parse_merge_queue_json).or_else(|| {
        fetch_text(client, &format!("{base_url}{prefix}/merge-train/status"))
            .ok()
            .and_then(|raw| parse_merge_queue_json(&raw))
    });
    let fairness = fetch_text(client, &format!("{base_url}{prefix}/fairness"))
        .ok()
        .and_then(|raw| parse_fairness_json(&raw));
    CockpitExtras {
        machine_slots,
        disruption_budgets,
        cairn_projects,
        cairn_changes,
        slurm,
        merge_queue,
        fairness,
    }
}

fn fetch_snapshot_bundle(
    client: &ureq::Agent,
    base_url: &str,
) -> (
    CockpitSnapshot,
    BTreeMap<String, MachineDriftSummary>,
    CockpitExtras,
) {
    let prefix = api_prefix(base_url);
    let now_ms = unix_now_ms();
    // Fast path: fetch the unified `/v1/snapshot` in ONE HTTP round-trip.
    if let Ok(snap_raw) = fetch_text(client, &format!("{base_url}{prefix}/snapshot"))
        && let Some(mut snap) = parse_unified_snapshot_json(&snap_raw, now_ms)
    {
        enrich_claim_scopes_from_json(&mut snap.claims, &snap_raw);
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
        let extras = fetch_cockpit_extras(client, base_url, prefix, Some(&snap_raw));
        return (snap, drift_map, extras);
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
            let mut claims = claims_res
                .as_deref()
                .map(parse_claims_json)
                .unwrap_or_default();
            if let Ok(claims_raw) = claims_res.as_deref() {
                enrich_claim_scopes_from_json(&mut claims, claims_raw);
            }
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
            let mut extras = fetch_cockpit_extras(client, base_url, prefix, None);
            extras.machine_slots = parse_machine_slots_json(&machines_raw);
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
                extras,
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
            CockpitExtras::default(),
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
        .map_err(|err| format_ureq_error("POST", &url, err))?;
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
        "KILN STEERING COCKPIT ({}) · dispatch: {} · rv: {} · claims: {} · work: {} · panes: {} · finalizers: {}\n",
        clean_inline_text(url),
        clean_inline_text(&snap.dispatch_state),
        snap.head_rv,
        snap.claims.len(),
        snap.work.len(),
        snap.panes.len(),
        active_finalizers
    ));
    if let Some(err) = &snap.error {
        out.push_str(&format!("ERROR: {}\n", clean_inline_text(err)));
        return out;
    }
    out.push_str("MACHINES:\n");
    for m in &snap.machines {
        let state = if m.draining {
            "draining".to_owned()
        } else {
            clean_inline_text(&m.health)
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
            clean_inline_text(&m.name),
            state,
            pressure,
            badges
        ));
        if let Some(summary) = drift_map.get(&m.name) {
            let cond_summary = format_machine_conditions_summary(summary);
            if !cond_summary.is_empty() {
                out.push_str(&format!(
                    "      drift: {}\n",
                    clean_inline_text(&cond_summary)
                ));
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
                .map(|k| format!(" stuck={}", clean_inline_text(k)))
                .unwrap_or_default();
            out.push_str(&format!(
                "  - {} [{}] pending={}{}\n",
                clean_inline_text(&fin.attempt),
                clean_inline_text(&fin.phase),
                fin.pending_count,
                detail
            ));
        }
    }
    if !snap.claims.is_empty() {
        out.push_str("CLAIMS:\n");
        for c in snap.claims.iter().take(10) {
            out.push_str(&format!(
                "  - {} ({}, fence {}) — {}\n",
                clean_inline_text(&c.scope),
                clean_inline_text(&c.holder),
                c.fence,
                clean_inline_text(&c.purpose)
            ));
        }
        if snap.claims.len() > 10 {
            out.push_str(&format!(
                "  ... (+{} more claims)\n",
                snap.claims.len() - 10
            ));
        }
    }
    if !snap.work.is_empty() {
        let mut ready_n = 0usize;
        let mut interactive_n = 0usize;
        let mut deferred_n = 0usize;
        let mut blocked_n = 0usize;
        let mut exhausted_n = 0usize;
        for w in &snap.work {
            if w.blocked {
                blocked_n += 1;
            } else if w.exhausted {
                exhausted_n += 1;
            } else if w.deferral_reason.is_some() {
                deferred_n += 1;
            } else if w.interactive {
                interactive_n += 1;
            } else {
                ready_n += 1;
            }
        }
        let mut breakdown = vec![
            format!("ready: {ready_n}"),
            format!("deferred: {deferred_n}"),
        ];
        if interactive_n > 0 {
            breakdown.push(format!("interactive: {interactive_n}"));
        }
        if blocked_n > 0 {
            breakdown.push(format!("blocked: {blocked_n}"));
        }
        if exhausted_n > 0 {
            breakdown.push(format!("exhausted: {exhausted_n}"));
        }
        out.push_str(&format!("WORK QUEUE: ({})\n", breakdown.join(", ")));
        for w in snap.work.iter().take(6) {
            let tag = if w.blocked {
                "BLOCKED"
            } else if w.exhausted {
                "EXHAUST"
            } else if w.deferral_reason.is_some() {
                "DEFERRED"
            } else if w.interactive {
                "INTERACT"
            } else {
                "READY"
            };
            let source_suffix = if w.source_kind.trim().is_empty() {
                String::new()
            } else {
                format!(" [{}]", clean_inline_text(&w.source_kind))
            };
            let reason_suffix = w
                .deferral_reason
                .as_deref()
                .map(clean_inline_text)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" ({})", truncate_to_width(&s, 96)))
                .unwrap_or_default();
            out.push_str(&format!(
                "  - [p{:<2} {tag}] {} — {}{source_suffix}{reason_suffix}\n",
                w.priority,
                clean_inline_text(&w.repository),
                clean_inline_text(&w.title)
            ));
        }
        if snap.work.len() > 6 {
            out.push_str(&format!(
                "  ... (+{} more work items)\n",
                snap.work.len() - 6
            ));
        }
    }
    if !snap.panes.is_empty() {
        out.push_str("PANES:\n");
        for p in snap.panes.iter().take(10) {
            out.push_str(&format!(
                "  - {}:{} [{}] {}\n",
                clean_inline_text(&p.machine),
                clean_inline_text(&p.pane_id),
                clean_inline_text(&p.command),
                clean_inline_text(&p.title)
            ));
        }
        if snap.panes.len() > 10 {
            out.push_str(&format!("  ... (+{} more panes)\n", snap.panes.len() - 10));
        }
    }
    out
}

fn format_plain_snapshot_full(
    url: &str,
    snap: &CockpitSnapshot,
    drift_map: &BTreeMap<String, MachineDriftSummary>,
    extras: &CockpitExtras,
) -> String {
    let mut out = format_plain_snapshot_with_drift(url, snap, drift_map);
    if snap.error.is_some() {
        return out;
    }
    if let Some(fair) = &extras.fairness {
        out.push_str(&format!(
            "FAIR-SHARE: slots {}/{} · gpu {}/{} · {} tenants\n",
            fair.active_attempts,
            fair.total_attempt_slots,
            fair.active_gpu_slots,
            fair.total_gpu_slots,
            fair.tenants.len(),
        ));
    }
    if let Some(slurm) = &extras.slurm {
        out.push_str(&format!(
            "SLURM ({}, {}, jobs {}/{}):\n",
            clean_inline_text(&slurm.cluster),
            if slurm.enabled { "enabled" } else { "disabled" },
            slurm.active_jobs,
            slurm.max_in_flight,
        ));
        for p in &slurm.partitions {
            out.push_str(&format!(
                "  - {:<12} {:<8} nodes {}/{}/{} · cpus {}/{}\n",
                clean_inline_text(&p.name),
                clean_inline_text(&p.state),
                p.nodes_idle,
                p.nodes_allocated,
                p.nodes_total,
                p.cpus_idle,
                p.cpus_total
            ));
        }
        for j in slurm.jobs.iter().take(8) {
            out.push_str(&format!(
                "  - job {} [{}] {} ({}) {}/{} {}\n",
                clean_inline_text(&j.job_id),
                clean_inline_text(&j.state),
                clean_inline_text(&j.partition),
                clean_inline_text(&j.user),
                clean_inline_text(&j.elapsed),
                clean_inline_text(&j.time_limit),
                clean_inline_text(&j.name),
            ));
        }
    }
    if !extras.cairn_projects.is_empty() {
        out.push_str(&format!(
            "CAIRN ({} projects, {} open changes):\n",
            extras.cairn_projects.len(),
            extras.cairn_changes.len()
        ));
        for p in extras.cairn_projects.iter().take(8) {
            out.push_str(&format!(
                "  - {:<24} {:<32} {} open · {}/{} tasks\n",
                clean_inline_text(&p.name),
                clean_inline_text(&p.repository),
                p.open_changes,
                p.tasks_done,
                p.tasks_total
            ));
        }
        if extras.cairn_projects.len() > 8 {
            out.push_str(&format!(
                "  ... (+{} more projects)\n",
                extras.cairn_projects.len() - 8
            ));
        }
    }
    if let Some(mq) = &extras.merge_queue {
        out.push_str(&format!(
            "MERGE QUEUE ({} -> {} @ {} · {} · {} entries · enqueued:{} landed:{}):\n",
            clean_inline_text(&mq.repository),
            clean_inline_text(&mq.target_branch),
            clean_inline_text(&mq.target_base_sha),
            if mq.paused { "PAUSED" } else { "ACTIVE" },
            mq.entries.len(),
            mq.enqueued_total,
            mq.landed_total,
        ));
        for e in mq.entries.iter().take(8) {
            out.push_str(&format!(
                "  - [{}] #{} by {} (skips={}) {}\n",
                clean_inline_text(&e.state),
                e.pr_number,
                clean_inline_text(&e.author),
                e.fifo_skips,
                clean_inline_text(&e.paths_summary),
            ));
        }
    }
    out.push_str("EGGLOG: ready (kiln-adapter-egglog bounded equality saturation)\n");
    out
}

/// RAII guard guaranteeing raw mode, alternate screen, and cursor visibility
/// are always restored on normal exit, early error, or panic unwind.
struct TerminalGuard {
    entered_alt_screen: bool,
    restored: bool,
}

impl TerminalGuard {
    fn enter(stdout: &mut io::Stdout) -> Result<Self, String> {
        enable_raw_mode().map_err(|e| format!("enable raw mode: {e}"))?;
        let mut guard = Self {
            entered_alt_screen: false,
            restored: false,
        };
        execute!(stdout, EnterAlternateScreen, Hide)
            .map_err(|e| format!("enter alternate screen: {e}"))?;
        guard.entered_alt_screen = true;
        Ok(guard)
    }

    fn restore(&mut self) {
        if self.restored {
            return;
        }
        self.restored = true;
        let mut stdout = io::stdout();
        if self.entered_alt_screen {
            let _ = execute!(stdout, Show, LeaveAlternateScreen);
        } else {
            let _ = execute!(stdout, Show);
        }
        let _ = disable_raw_mode();
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

fn run_interactive(
    client: &ureq::Agent,
    url: &str,
    initial_view: TuiTab,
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
    let mut term_guard = TerminalGuard::enter(&mut stdout)?;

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

    enum PollRequest {
        RefreshFull,
        PollTick {
            bookmark_rv: u64,
            has_snapshot: bool,
        },
        Shutdown,
    }

    enum PollUpdate {
        FullBundle(
            CockpitSnapshot,
            BTreeMap<String, MachineDriftSummary>,
            CockpitExtras,
        ),
        GoneResyncBundle(
            CockpitSnapshot,
            BTreeMap<String, MachineDriftSummary>,
            CockpitExtras,
        ),
        WatchBatch(WatchPollBatch),
    }

    let (req_tx, req_rx) = mpsc::channel::<PollRequest>();
    let (upd_tx, upd_rx) = mpsc::channel::<PollUpdate>();
    let bg_client = client.clone();
    let bg_url = state.url.clone();
    let _poller = thread::Builder::new()
        .name("kiln-cockpit-poll".to_owned())
        .spawn(move || {
            while let Ok(first) = req_rx.recv() {
                let mut latest = first;
                while let Ok(next_req) = req_rx.try_recv() {
                    match next_req {
                        PollRequest::Shutdown => {
                            latest = PollRequest::Shutdown;
                            break;
                        }
                        PollRequest::RefreshFull => {
                            latest = PollRequest::RefreshFull;
                        }
                        PollRequest::PollTick { .. } => {
                            if !matches!(latest, PollRequest::RefreshFull) {
                                latest = next_req;
                            }
                        }
                    }
                }
                match latest {
                    PollRequest::Shutdown => break,
                    PollRequest::RefreshFull => {
                        let (snap, drift_map, extras) = fetch_snapshot_bundle(&bg_client, &bg_url);
                        if upd_tx
                            .send(PollUpdate::FullBundle(snap, drift_map, extras))
                            .is_err()
                        {
                            break;
                        }
                    }
                    PollRequest::PollTick {
                        bookmark_rv,
                        has_snapshot,
                    } => {
                        if has_snapshot && bookmark_rv > 0 {
                            match poll_watch_batch(&bg_client, &bg_url, bookmark_rv) {
                                WatchHttpOutcome::Batch(batch) => {
                                    if upd_tx.send(PollUpdate::WatchBatch(batch)).is_err() {
                                        break;
                                    }
                                }
                                WatchHttpOutcome::GoneResync => {
                                    let (snap, drift_map, extras) =
                                        fetch_snapshot_bundle(&bg_client, &bg_url);
                                    if upd_tx
                                        .send(PollUpdate::GoneResyncBundle(snap, drift_map, extras))
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                WatchHttpOutcome::Error => {
                                    let (snap, drift_map, extras) =
                                        fetch_snapshot_bundle(&bg_client, &bg_url);
                                    if upd_tx
                                        .send(PollUpdate::FullBundle(snap, drift_map, extras))
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                        } else {
                            let (snap, drift_map, extras) =
                                fetch_snapshot_bundle(&bg_client, &bg_url);
                            if upd_tx
                                .send(PollUpdate::FullBundle(snap, drift_map, extras))
                                .is_err()
                            {
                                break;
                            }
                        }
                    }
                }
            }
        });

    enum CaptureRequest {
        Capture { machine: String, pane_id: String },
        Shutdown,
    }

    struct CaptureUpdate {
        machine: String,
        pane_id: String,
        result: Result<Value, String>,
    }

    let (cap_req_tx, cap_req_rx) = mpsc::channel::<CaptureRequest>();
    let (cap_upd_tx, cap_upd_rx) = mpsc::channel::<CaptureUpdate>();
    let cap_client = client.clone();
    let cap_url = state.url.clone();
    let _capturer = thread::Builder::new()
        .name("kiln-cockpit-capture".to_owned())
        .spawn(move || {
            while let Ok(first) = cap_req_rx.recv() {
                let mut latest = first;
                while let Ok(next_req) = cap_req_rx.try_recv() {
                    latest = next_req;
                    if matches!(latest, CaptureRequest::Shutdown) {
                        break;
                    }
                }
                match latest {
                    CaptureRequest::Shutdown => break,
                    CaptureRequest::Capture { machine, pane_id } => {
                        let result = post_fleet_action(
                            &cap_client,
                            &cap_url,
                            &format!(
                                "/machines/{machine}/windows/{pane_id}/capture?lines={PANE_CAPTURE_LINES}"
                            ),
                            &serde_json::json!({}),
                        );
                        if cap_upd_tx
                            .send(CaptureUpdate {
                                machine,
                                pane_id,
                                result,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }
        });

    let mut last_poll = Instant::now();
    let mut poll_in_flight = true;
    let _ = req_tx.send(PollRequest::RefreshFull);
    let mut user_quit = false;
    let (mut cols, mut rows) =
        terminal::size().unwrap_or((DEFAULT_TERMINAL_COLS, DEFAULT_TERMINAL_ROWS));
    let mut dirty = true;

    loop {
        if term_signal.load(Ordering::Acquire) {
            break;
        }

        while let Ok(update) = upd_rx.try_recv() {
            match update {
                PollUpdate::FullBundle(snap, drift_map, extras) => {
                    state.last_bookmark_rv = snap.head_rv;
                    state.snapshot = snap;
                    state.machine_drift = drift_map;
                    state.extras = extras;
                    state.clamp_selection();
                    if state.notice.as_deref() == Some("Refreshing...") {
                        state.notice = None;
                    }
                    poll_in_flight = false;
                    last_poll = Instant::now();
                }
                PollUpdate::GoneResyncBundle(snap, drift_map, extras) => {
                    state.last_bookmark_rv = snap.head_rv;
                    state.snapshot = snap;
                    state.machine_drift = drift_map;
                    state.extras = extras;
                    state.clamp_selection();
                    if state.pending.is_none() {
                        state.notice =
                            Some("Watch cursor expired (410); resynced full snapshot.".to_owned());
                    }
                    poll_in_flight = false;
                    last_poll = Instant::now();
                }
                PollUpdate::WatchBatch(batch) => {
                    match apply_watch_batch(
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
                            poll_in_flight = false;
                            last_poll = Instant::now();
                        }
                        DeltaApplyOutcome::FullResyncRequired { .. } => {
                            let _ = req_tx.send(PollRequest::RefreshFull);
                            poll_in_flight = true;
                        }
                    }
                }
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
            dirty = true;
        }

        while let Ok(cap) = cap_upd_rx.try_recv() {
            match cap.result {
                Ok(val) => {
                    let raw_text = val
                        .get("text")
                        .or_else(|| val.get("output"))
                        .and_then(Value::as_str)
                        .unwrap_or("");
                    let text = if raw_text.trim().is_empty() {
                        "(empty pane capture)".to_owned()
                    } else {
                        raw_text.to_owned()
                    };
                    state.pane_osc_summary = summarize_pane_osc7501(raw_text);
                    state.pane_preview = Some(text);
                    if state.pending.is_none() {
                        state.notice =
                            Some(format!("Captured pane {}:{}", cap.machine, cap.pane_id));
                    }
                }
                Err(err) => {
                    if state.pending.is_none() {
                        state.notice = Some(format!("Capture failed: {err}"));
                    }
                }
            }
            dirty = true;
        }

        if !poll_in_flight && last_poll.elapsed() >= POLL_INTERVAL {
            poll_in_flight = true;
            let _ = req_tx.send(PollRequest::PollTick {
                bookmark_rv: state.last_bookmark_rv,
                has_snapshot: state.snapshot.observed_at_ms > 0,
            });
        }

        if let Ok((cur_cols, cur_rows)) = terminal::size()
            && (cur_cols != cols || cur_rows != rows)
        {
            cols = cur_cols;
            rows = cur_rows;
            dirty = true;
        }

        if dirty {
            let _ = draw_screen(&mut stdout, &state, osc7577_token.is_some(), cols, rows);
            dirty = false;
        }

        if event::poll(Duration::from_millis(EVENT_POLL_INTERVAL_MS)).unwrap_or(false) {
            let mut should_break = false;
            loop {
                match event::read() {
                    Ok(Event::Key(key)) if key.kind != KeyEventKind::Release => {
                        let prev_view = state.view;
                        let prev_filter = state.filter.clone();
                        match handle_key(client, &mut state, key) {
                            LoopControl::Quit => {
                                user_quit = true;
                                should_break = true;
                                break;
                            }
                            LoopControl::RefreshNow => {
                                poll_in_flight = true;
                                let _ = req_tx.send(PollRequest::RefreshFull);
                            }
                            LoopControl::CapturePane { machine, pane_id } => {
                                let _ =
                                    cap_req_tx.send(CaptureRequest::Capture { machine, pane_id });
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
                        dirty = true;
                    }
                    Ok(Event::Resize(new_cols, new_rows)) => {
                        cols = new_cols;
                        rows = new_rows;
                        dirty = true;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                if !event::poll(Duration::ZERO).unwrap_or(false) {
                    break;
                }
            }
            if should_break {
                break;
            }
        }
    }

    let _ = req_tx.send(PollRequest::Shutdown);
    let _ = cap_req_tx.send(CaptureRequest::Shutdown);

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

    term_guard.restore();
    Ok(())
}

enum LoopControl {
    Continue,
    RefreshNow,
    CapturePane { machine: String, pane_id: String },
    Quit,
}

fn handle_key(client: &ureq::Agent, state: &mut CockpitUiState, key: KeyEvent) -> LoopControl {
    if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
        return LoopControl::Quit;
    }

    if state.editing_filter {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            match key.code {
                KeyCode::Char('u' | 'U') => {
                    state.filter.clear();
                    state.clamp_selection();
                }
                KeyCode::Char('w' | 'W') => {
                    while state.filter.ends_with(char::is_whitespace) {
                        state.filter.pop();
                    }
                    while let Some(last) = state.filter.chars().last() {
                        if last.is_whitespace() {
                            break;
                        }
                        state.filter.pop();
                    }
                    state.clamp_selection();
                }
                _ => {}
            }
            return LoopControl::Continue;
        }
        if key.modifiers.contains(KeyModifiers::ALT) {
            return LoopControl::Continue;
        }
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
                let (result, custom_formatter): (
                    Result<Value, String>,
                    Option<fn(&Value) -> String>,
                ) = match pending {
                    PendingConfirm::Drain(witness) => {
                        let inner = witness.into_inner();
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                &format!("/machines/{}/drain", inner.machine.as_str()),
                                &serde_json::json!({
                                    "draining": inner.draining,
                                    "reason": "kiln cockpit operator action"
                                }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::Pause(witness) => {
                        let inner = witness.into_inner();
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                &format!("/machines/{}/pause", inner.machine.as_str()),
                                &serde_json::json!({ "reason": "kiln cockpit operator pause" }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::Resume(witness) => {
                        let inner = witness.into_inner();
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                &format!("/machines/{}/resume", inner.machine.as_str()),
                                &serde_json::json!({}),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::DispatchPause(witness) => {
                        let pause = witness.into_inner().pause;
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                if pause {
                                    "/dispatch/pause"
                                } else {
                                    "/dispatch/resume"
                                },
                                &serde_json::json!({ "reason": "kiln cockpit operator action" }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::RenewClaim { witness, .. } => {
                        let inner = witness.into_inner();
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                &format!("/claims/{}/renew", inner.identity.as_str()),
                                &serde_json::json!({
                                    "fence": inner.fence,
                                    "lease_minutes": CLAIM_RENEW_MINUTES
                                }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::ReleaseClaim { witness, .. } => {
                        let inner = witness.into_inner();
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                &format!("/claims/{}/release", inner.identity.as_str()),
                                &serde_json::json!({
                                    "fence": inner.fence,
                                    "note": "released from kiln cockpit"
                                }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::CairnSyncAll(_witness) => (
                        post_fleet_action(
                            client,
                            &state.url,
                            "/projects/sync-cairns",
                            &serde_json::json!({}),
                        ),
                        Some(format_cairn_sync_response),
                    ),
                    PendingConfirm::SlurmCairnDagPlan(witness) => {
                        let inner = witness.into_inner();
                        let mut payload = serde_json::json!({
                            "repository": inner.repository.as_str(),
                            "agent_kind": inner.agent_kind,
                            "dry_run": true,
                        });
                        if let Some(obj) = payload.as_object_mut() {
                            if let Some(cid) = inner.root_change_id {
                                obj.insert(
                                    "root_change_id".to_owned(),
                                    Value::String(cid.into_inner()),
                                );
                            }
                            if let Some(part) = inner.partition {
                                obj.insert("partition".to_owned(), Value::String(part));
                            }
                        }
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                "/slurm/cairn-dag/launch",
                                &payload,
                            ),
                            Some(format_slurm_cairn_dag_response),
                        )
                    }
                    PendingConfirm::SlurmCairnDagLaunch(witness) => {
                        let inner = witness.into_inner();
                        let mut payload = serde_json::json!({
                            "repository": inner.repository.as_str(),
                            "agent_kind": inner.agent_kind,
                            "partition": inner.partition,
                            "dry_run": false,
                        });
                        if let Some(obj) = payload.as_object_mut()
                            && let Some(cid) = inner.root_change_id
                        {
                            obj.insert(
                                "root_change_id".to_owned(),
                                Value::String(cid.into_inner()),
                            );
                        }
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                "/slurm/cairn-dag/launch",
                                &payload,
                            ),
                            Some(format_slurm_cairn_dag_response),
                        )
                    }
                    PendingConfirm::MergeTrainPause(witness) => {
                        let actor = witness.into_inner().actor;
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                "/merge-train/pause",
                                &serde_json::json!({ "actor": actor, "reason": "operator pause" }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::MergeTrainResume(witness) => {
                        let actor = witness.into_inner().actor;
                        (
                            post_fleet_action(
                                client,
                                &state.url,
                                "/merge-train/resume",
                                &serde_json::json!({ "actor": actor }),
                            ),
                            None,
                        )
                    }
                    PendingConfirm::MergeTrainFlush(_witness) => (
                        post_fleet_action(
                            client,
                            &state.url,
                            "/merge-train/flush",
                            &serde_json::json!({ "actor": "kiln-cockpit-tui" }),
                        ),
                        None,
                    ),
                };
                match result {
                    Ok(val) => {
                        state.notice = Some(match custom_formatter {
                            Some(fmt) => fmt(&val),
                            None => "Operator action applied.".to_owned(),
                        });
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

    if key.modifiers.contains(KeyModifiers::CONTROL) {
        match key.code {
            KeyCode::Char('d' | 'D') => {
                state.move_cursor(PAGE_SCROLL_STEP);
            }
            KeyCode::Char('u' | 'U') => {
                state.move_cursor(-PAGE_SCROLL_STEP);
            }
            _ => {}
        }
        return LoopControl::Continue;
    }
    if key.modifiers.contains(KeyModifiers::ALT) {
        return LoopControl::Continue;
    }

    match key.code {
        KeyCode::Char('q') => LoopControl::Quit,
        KeyCode::Char('1') => {
            state.view = TuiTab::Machines;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('2') => {
            state.view = TuiTab::Claims;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('3') => {
            state.view = TuiTab::Work;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('4') => {
            state.view = TuiTab::Panes;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('5') => {
            state.view = TuiTab::Cairn;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('6') => {
            state.view = TuiTab::Slurm;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('7') => {
            state.view = TuiTab::Merge;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Char('8') => {
            state.view = TuiTab::Egglog;
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::Tab => {
            state.view = state.view.next();
            state.clamp_selection();
            LoopControl::Continue
        }
        KeyCode::BackTab => {
            state.view = state.view.prev();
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
        KeyCode::Esc if state.view == TuiTab::Panes && state.pane_preview.is_some() => {
            state.pane_preview = None;
            state.pane_osc_summary = None;
            state.notice = Some("Closed pane preview.".to_owned());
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
        KeyCode::PageDown => {
            state.move_cursor(PAGE_SCROLL_STEP);
            LoopControl::Continue
        }
        KeyCode::PageUp => {
            state.move_cursor(-PAGE_SCROLL_STEP);
            LoopControl::Continue
        }
        KeyCode::Home | KeyCode::Char('g') => {
            state.jump_top();
            LoopControl::Continue
        }
        KeyCode::End | KeyCode::Char('G') => {
            state.jump_bottom();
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
            if state.view == TuiTab::Machines {
                let target = state
                    .filtered_machines()
                    .get(state.selected())
                    .map(|m| (m.name.clone(), !m.draining));
                if let Some((machine, next)) = target {
                    let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                    match prove_machine_drain(&auth, &machine, next) {
                        Ok(witness) => {
                            let label = witness.as_inner().machine.as_str().to_owned();
                            state.pending = Some(PendingConfirm::Drain(witness));
                            state.notice = Some(format!(
                                "Confirm {} {label}? [y/n]",
                                if next { "DRAIN" } else { "UNDRAIN" },
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('P') => {
            if state.view == TuiTab::Machines {
                let target = state.filtered_machines().get(state.selected()).map(|m| {
                    let is_degraded = m.drift_state.as_deref() == Some("degraded")
                        || state
                            .machine_drift
                            .get(&m.name)
                            .and_then(|d| d.drift_state.as_deref())
                            == Some("degraded");
                    (m.name.clone(), m.pause_reason.is_none(), is_degraded)
                });
                if let Some((machine, next_pause, is_degraded)) = target {
                    let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                    if next_pause {
                        let unavailable: BTreeSet<String> = state
                            .snapshot
                            .machines
                            .iter()
                            .filter(|m| {
                                m.pause_reason.is_some() || m.draining || m.health != "available"
                            })
                            .map(|m| m.name.clone())
                            .collect();
                        match prove_machine_pause(
                            &auth,
                            &machine,
                            &state.extras.disruption_budgets,
                            &unavailable,
                        ) {
                            Ok(witness) => {
                                let label = witness.as_inner().machine.as_str().to_owned();
                                state.pending = Some(PendingConfirm::Pause(witness));
                                state.notice = Some(format!("Confirm PAUSE {label}? [y/n]"));
                            }
                            Err(block) => {
                                state.notice = Some(block.reason());
                            }
                        }
                    } else {
                        match prove_machine_resume(&auth, &machine, is_degraded) {
                            Ok(witness) => {
                                let label = witness.as_inner().machine.as_str().to_owned();
                                state.pending = Some(PendingConfirm::Resume(witness));
                                state.notice = Some(format!("Confirm RESUME {label}? [y/n]"));
                            }
                            Err(block) => {
                                state.notice = Some(block.reason());
                            }
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('p') => {
            let pause = state.snapshot.dispatch_state != "paused";
            let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
            match prove_dispatch_toggle(&auth, &state.snapshot.dispatch_state, pause) {
                Ok(witness) => {
                    state.pending = Some(PendingConfirm::DispatchPause(witness));
                    state.notice = Some(format!(
                        "Confirm {} fleet dispatch? [y/n]",
                        if pause { "PAUSE" } else { "RESUME" }
                    ));
                }
                Err(block) => {
                    state.notice = Some(block.reason());
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('R') => {
            if state.view == TuiTab::Claims {
                let target = state.filtered_claims().get(state.selected()).map(|c| {
                    let is_open = c
                        .state
                        .as_deref()
                        .is_none_or(|s| s.eq_ignore_ascii_case("open"));
                    (
                        c.identity.clone(),
                        c.fence,
                        c.scope.clone(),
                        is_open,
                        c.expires_ms,
                    )
                });
                if let Some((identity, fence, scope, is_open, expires_ms)) = target {
                    let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                    let now_ms = if state.snapshot.observed_at_ms > 0 {
                        state.snapshot.observed_at_ms
                    } else {
                        SystemTime::now()
                            .duration_since(UNIX_EPOCH)
                            .ok()
                            .and_then(|d| u64::try_from(d.as_millis()).ok())
                            .unwrap_or(0)
                    };
                    match prove_claim_renew(
                        &auth, &identity, fence, is_open, expires_ms, now_ms, None,
                    ) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::RenewClaim {
                                witness,
                                scope: scope.clone(),
                            });
                            state.notice = Some(format!(
                                "Confirm RENEW +{CLAIM_RENEW_MINUTES}m on {scope} (fence {fence})? [y/n]"
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('x') => {
            if state.view == TuiTab::Claims {
                let target = state.filtered_claims().get(state.selected()).map(|c| {
                    let is_open = c
                        .state
                        .as_deref()
                        .is_none_or(|s| s.eq_ignore_ascii_case("open"));
                    (c.identity.clone(), c.fence, c.scope.clone(), is_open)
                });
                if let Some((identity, fence, scope, is_open)) = target {
                    let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                    match prove_claim_release(&auth, &identity, fence, is_open, None) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::ReleaseClaim {
                                witness,
                                scope: scope.clone(),
                            });
                            state.notice = Some(format!(
                                "Confirm RELEASE claim {scope} (fence {fence})? [y/n]"
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('v') if state.view == TuiTab::Cairn => {
            state.cairn_submode = match state.cairn_submode {
                CairnSubMode::Projects => CairnSubMode::Changes,
                CairnSubMode::Changes => CairnSubMode::Projects,
            };
            state.set_selected(0);
            state.clamp_selection();
            state.notice = Some(match state.cairn_submode {
                CairnSubMode::Projects => "Cairn view: Enrolled Projects".to_owned(),
                CairnSubMode::Changes => "Cairn view: All Open Changes".to_owned(),
            });
            LoopControl::Continue
        }
        KeyCode::Char('a') if state.view == TuiTab::Cairn => {
            state.cairn_agent_idx = (state.cairn_agent_idx + 1) % AGENT_KINDS.len();
            state.notice = Some(format!(
                "Cairn Slurm DAG agent set to: {}",
                state.cairn_agent_kind()
            ));
            LoopControl::Continue
        }
        KeyCode::Char('t') if state.view == TuiTab::Cairn => {
            let count = state
                .extras
                .slurm
                .as_ref()
                .map_or(0, |s| s.allowed_partitions.len());
            if count > 0 {
                state.cairn_partition_idx = (state.cairn_partition_idx + 1) % (count + 1);
                let label = state
                    .cairn_partition()
                    .unwrap_or_else(|| "default".to_owned());
                state.notice = Some(format!("Cairn Slurm partition set to: {label}"));
            } else {
                state.notice = Some("No Slurm partitions reported.".to_owned());
            }
            LoopControl::Continue
        }
        KeyCode::Char('S') if state.view == TuiTab::Cairn => {
            let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
            match prove_projects_sync_cairns(&auth, state.extras.cairn_projects.len(), None) {
                Ok(witness) => {
                    state.pending = Some(PendingConfirm::CairnSyncAll(witness));
                    state.notice =
                        Some("Confirm SYNC all enrolled Cairn projects? [y/n]".to_owned());
                }
                Err(block) => {
                    state.notice = Some(block.reason());
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char(ch @ ('D' | 'L')) if state.view == TuiTab::Cairn => {
            let dry_run = ch == 'D';
            let target = match state.cairn_submode {
                CairnSubMode::Projects => state
                    .filtered_cairn_projects()
                    .get(state.selected())
                    .map(|p| (p.repository.clone(), None)),
                CairnSubMode::Changes => state
                    .filtered_cairn_changes()
                    .get(state.selected())
                    .map(|c| (c.repository.clone(), Some(c.change_id.clone()))),
            };
            if let Some((repository, root_change_id)) = target {
                let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                let project_has_checkout = state
                    .extras
                    .cairn_projects
                    .iter()
                    .find(|p| p.repository.eq_ignore_ascii_case(&repository))
                    .is_some_and(|p| p.checkout.as_deref().is_some_and(|s| !s.trim().is_empty()));
                let candidates: Vec<CairnLaunchCandidate<'_>> = state
                    .extras
                    .cairn_changes
                    .iter()
                    .map(|c| CairnLaunchCandidate {
                        repository: c.repository.as_str(),
                        change_id: c.change_id.as_str(),
                        archived: false,
                        task_done: u32::try_from(c.task_done).unwrap_or(u32::MAX),
                        task_total: u32::try_from(c.task_total).unwrap_or(u32::MAX),
                        depends_on: c.depends_on.as_slice(),
                    })
                    .collect();
                let slurm_readiness: Option<SlurmReadiness> =
                    state.extras.slurm.as_ref().map(|s| SlurmReadiness {
                        configured: s.configured,
                        enabled: s.enabled,
                        active_jobs: usize::try_from(s.active_jobs).unwrap_or(usize::MAX),
                        max_in_flight: usize::try_from(s.max_in_flight).unwrap_or(0),
                        default_partition: if !s.default_partition.trim().is_empty() {
                            s.default_partition.clone()
                        } else {
                            s.allowed_partitions.first().cloned().unwrap_or_default()
                        },
                        allowed_partitions: s.allowed_partitions.clone(),
                        max_cpus: 0,
                        max_gpus: 0,
                        max_memory_mb: 0,
                        max_time_limit_minutes: 0,
                    });
                let agent_kind = state.cairn_agent_kind().to_owned();
                let partition = state.cairn_partition();
                let dag_input = SlurmCairnDagInput {
                    candidates: &candidates,
                    repository: repository.as_str(),
                    root_change_id: root_change_id.as_deref(),
                    project_has_checkout,
                    agent_kind: Some(agent_kind.as_str()),
                    partition: partition.as_deref(),
                    cpus: None,
                    memory_mb: None,
                    time_limit_minutes: None,
                    slurm: slurm_readiness.as_ref(),
                };
                let part_txt = partition.as_deref().unwrap_or("default").to_owned();
                let scope_txt = match &root_change_id {
                    Some(cid) => format!("{repository} ({cid})"),
                    None => repository.clone(),
                };
                if dry_run {
                    match prove_slurm_cairn_dag_plan(&auth, &dag_input) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::SlurmCairnDagPlan(witness));
                            state.notice = Some(format!(
                                "Confirm DRY-RUN Slurm Cairn DAG for {scope_txt} [agent={agent_kind} part={part_txt}]? [y/n]"
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                } else {
                    match prove_slurm_cairn_dag_launch(&auth, &dag_input) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::SlurmCairnDagLaunch(witness));
                            state.notice = Some(format!(
                                "Confirm LAUNCH Slurm Cairn DAG for {scope_txt} [agent={agent_kind} part={part_txt}]? [y/n]"
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('m') if state.view == TuiTab::Merge => {
            if let Some(mq) = &state.extras.merge_queue {
                let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                if mq.paused {
                    match prove_merge_train_resume(&auth, "kiln-cockpit-tui", mq.paused) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::MergeTrainResume(witness));
                            state.notice = Some(format!(
                                "Confirm RESUME merge train ({})? [y/n]",
                                mq.repository
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                } else {
                    match prove_merge_train_pause(&auth, "kiln-cockpit-tui", mq.paused) {
                        Ok(witness) => {
                            state.pending = Some(PendingConfirm::MergeTrainPause(witness));
                            state.notice = Some(format!(
                                "Confirm PAUSE merge train ({})? [y/n]",
                                mq.repository
                            ));
                        }
                        Err(block) => {
                            state.notice = Some(block.reason());
                        }
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Char('F') if state.view == TuiTab::Merge => {
            if let Some(mq) = &state.extras.merge_queue {
                let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
                let queued_len = mq.entries.iter().filter(|e| e.position.is_some()).count();
                let has_target_base_sha = !mq.target_base_sha.trim().is_empty()
                    && !mq.target_base_sha.eq_ignore_ascii_case("none");
                match prove_merge_train_flush(
                    &auth,
                    mq.paused,
                    mq.active_batch_summary.is_some(),
                    mq.bisect_phase.is_some(),
                    queued_len,
                    has_target_base_sha,
                ) {
                    Ok(witness) => {
                        state.pending = Some(PendingConfirm::MergeTrainFlush(witness));
                        state.notice = Some(format!(
                            "Confirm FLUSH merge train batch ({})? [y/n]",
                            mq.repository
                        ));
                    }
                    Err(block) => {
                        state.notice = Some(block.reason());
                    }
                }
            }
            LoopControl::Continue
        }
        KeyCode::Enter if state.view == TuiTab::Panes => {
            let target = state
                .filtered_panes()
                .get(state.selected())
                .map(|p| (p.machine.clone(), p.pane_id.clone()));
            if let Some((machine, pane_id)) = target {
                state.notice = Some(format!("Capturing pane {machine}:{pane_id}..."));
                return LoopControl::CapturePane { machine, pane_id };
            }
            LoopControl::Continue
        }
        KeyCode::Char('e') => {
            state.view = TuiTab::Egglog;
            state.egglog_summary = Some(run_local_egglog_self_check());
            state.notice = Some("Egglog self-check complete.".to_owned());
            LoopControl::Continue
        }
        KeyCode::Char('E') => {
            state.view = TuiTab::Egglog;
            let cwd = std::env::current_dir().unwrap_or_else(|_| Path::new(".").to_path_buf());
            state.egglog_summary = Some(run_repo_egglog_check(&cwd));
            state.notice = Some("Repo Egglog check complete.".to_owned());
            LoopControl::Continue
        }
        _ => LoopControl::Continue,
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
    // Zero-width combining marks, Hangul Jamo medial/final, and format characters.
    if matches!(
        cp,
        0x00AD
            | 0x0300..=0x036F
            | 0x0483..=0x0489
            | 0x0591..=0x05BD
            | 0x05BF
            | 0x05C1..=0x05C2
            | 0x05C4..=0x05C5
            | 0x05C7
            | 0x0610..=0x061C
            | 0x064B..=0x065F
            | 0x0670
            | 0x1160..=0x11FF
            | 0x1AB0..=0x1AFF
            | 0x1DC0..=0x1DFF
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F
            | 0xFE20..=0xFE2F
            | 0xFEFF
            | 0xE0100..=0xE01EF
    ) {
        return 0;
    }
    // Wide CJK, Hangul, Fullwidth forms, Dingbats/Misc Symbols, and Emoji blocks.
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x231A..=0x231B
            | 0x2329..=0x232A
            | 0x23E9..=0x23F3
            | 0x23F8..=0x23FA
            | 0x25FD..=0x25FE
            | 0x2600..=0x27BF
            | 0x2B1B..=0x2B1C
            | 0x2B50
            | 0x2B55
            | 0x2E80..=0x303E
            | 0x3040..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F004
            | 0x1F0CF
            | 0x1F170..=0x1F251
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
    } else if width >= STANDARD_HEADER_MIN_COLS {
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
    } else {
        fit_spans_to_width(
            vec![
                StyledSpan {
                    color: Some(Color::Cyan),
                    text: "KILN".to_owned(),
                },
                StyledSpan {
                    color: None,
                    text: format!(
                        " | DISPATCH: {dispatch} | RV:{} | {fresh_tag}",
                        state.snapshot.head_rv
                    ),
                },
            ],
            width,
        )
    };

    let active_view = state.view.as_str().to_uppercase();
    let slurm_jobs = state.extras.slurm.as_ref().map_or(0, |s| s.active_jobs);
    let merge_entries = state
        .extras
        .merge_queue
        .as_ref()
        .map_or(0, |m| m.entries.len());
    let ultra_compact_tabs =
        format!("[1]M [2]C [3]W [4]P [5]R [6]S [7]Q [8]E | Active: {active_view}");
    let row1_text = if width >= WIDE_TABS_MIN_COLS {
        let candidate = format!(
            "[1]Machines({}) [2]Claims({}) [3]Work({}) [4]Panes({}) [5]Cairn({}/{}) [6]Slurm({}) [7]Merge({}) [8]Egglog | Fin:{active_finalizers} | Active: {active_view}",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
            state.extras.cairn_projects.len(),
            state.extras.cairn_changes.len(),
            slurm_jobs,
            merge_entries,
        );
        if display_width(&candidate) <= width {
            candidate
        } else {
            ultra_compact_tabs
        }
    } else if width >= MEDIUM_TABS_MIN_COLS {
        let candidate = format!(
            "[1]Mach({}) [2]Clm({}) [3]Wrk({}) [4]Pane({}) [5]Crn({}) [6]Slm({}) [7]Mrg({}) [8]Egg | Active: {active_view}",
            state.snapshot.machines.len(),
            state.snapshot.claims.len(),
            state.snapshot.work.len(),
            state.snapshot.panes.len(),
            state.extras.cairn_changes.len(),
            slurm_jobs,
            merge_entries,
        );
        if display_width(&candidate) <= width {
            candidate
        } else {
            ultra_compact_tabs
        }
    } else if width >= STANDARD_TABS_MIN_COLS {
        let candidate = format!(
            "[1]M [2]C [3]W [4]P [5]Cr [6]S [7]Mq [8]E | W:{} Cr:{} | Active: {active_view}",
            state.snapshot.work.len(),
            state.extras.cairn_changes.len(),
        );
        if display_width(&candidate) <= width {
            candidate
        } else {
            ultra_compact_tabs
        }
    } else {
        ultra_compact_tabs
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

/// Format a status line while guaranteeing a trailing `[y/n]` confirmation prompt
/// is never truncated off the right edge on narrow terminals.
fn format_status_notice_line(notice: &str, pending_confirm: bool, width: usize) -> String {
    let clean = clean_inline_text(notice);
    let full = format!("STATUS: {clean}");
    if !pending_confirm || display_width(&full) <= width {
        return full;
    }
    let suffix = " [y/n]";
    let trimmed_body = clean
        .trim_end()
        .strip_suffix("[y/n]")
        .unwrap_or(&clean)
        .trim_end_matches([' ', '?']);
    let suffix_w = display_width(suffix);
    if width <= suffix_w {
        return truncate_to_width(suffix.trim_start(), width);
    }
    let prefix = "STATUS: ";
    let prefix_w = display_width(prefix);
    if width <= prefix_w + suffix_w + 1 {
        let body_budget = width.saturating_sub(suffix_w);
        return format!("{}{suffix}", truncate_to_width(trimmed_body, body_budget));
    }
    let body_budget = width.saturating_sub(prefix_w + suffix_w + 1);
    format!(
        "{prefix}{}~{suffix}",
        truncate_to_width(trimmed_body, body_budget)
    )
}

fn build_footer_lines(state: &CockpitUiState, width: usize) -> Vec<FrameLine> {
    let mut lines = vec![FrameLine::plain("-".repeat(width), width)];
    if let Some(notice) = &state.notice {
        lines.push(FrameLine::colored(
            Color::Yellow,
            format_status_notice_line(notice, state.pending.is_some(), width),
            width,
        ));
    }
    if state.show_help {
        if width >= WIDE_HELP_MIN_COLS {
            lines.push(FrameLine::plain(
                "KEYS: 1-8/Tab views | / filter | j/k/PgUp/PgDn/g/G scroll | d/P host | p dispatch | R/x claim | Cairn: v/a/t/S/D/L | Merge: m/F | e/E egglog | q quit"
                    .to_owned(),
                width,
            ));
        } else if width >= STANDARD_HELP_MIN_COLS {
            lines.push(FrameLine::plain(
                "OPS: d/P host | p disp | R/x clm | Cairn: v/a/t/S/D/L | Merge: m/F | e/E egg"
                    .to_owned(),
                width,
            ));
            lines.push(FrameLine::plain(
                "KEYS: 1-8/Tab | / filter | j/k/PgUp/PgDn/g/G | r refresh | ? close | q quit"
                    .to_owned(),
                width,
            ));
        } else {
            lines.push(FrameLine::plain(
                "OPS: d/P host | p disp | R/x clm | v/a/t/S/D/L | m/F | e/E".to_owned(),
                width,
            ));
            lines.push(FrameLine::plain(
                "KEYS: 1-8/Tab | / filt | j/k/PgDn/G | r | ? close | q quit".to_owned(),
                width,
            ));
        }
    } else if width >= WIDE_FOOTER_MIN_COLS {
        lines.push(FrameLine::plain(
            "1-8/Tab views · / filter · j/k/PgUp/Dn/g/G scroll · Cairn: v/a/t/S/D/L · Merge: m/F · ? help · q quit"
                .to_owned(),
            width,
        ));
    } else if width >= STANDARD_FOOTER_MIN_COLS {
        lines.push(FrameLine::plain(
            "1-8/Tab views · / filter · j/k/PgDn/G · r refresh · ? help · q quit".to_owned(),
            width,
        ));
    } else {
        lines.push(FrameLine::plain(
            "1-8/Tab · / filter · j/k/G · r refr · ? help · q quit".to_owned(),
            width,
        ));
    }
    lines
}

fn format_pos_tag(selected: usize, total: usize) -> String {
    if total == 0 {
        "[0/0]".to_owned()
    } else {
        format!("[{}/{total}]", selected.min(total - 1) + 1)
    }
}

fn build_machines_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let mut lines = Vec::new();
    let list = state.filtered_machines();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, list.len());

    let host_col = if width >= WIDE_MACHINES_MIN_COLS {
        18
    } else if width >= STANDARD_BODY_MIN_COLS {
        16
    } else {
        13
    };
    let state_col = if width >= STANDARD_BODY_MIN_COLS {
        11
    } else {
        9
    };

    let col_header = if width >= WIDE_MACHINES_MIN_COLS {
        format!("  HOST                STATE        RESOURCE PRESSURE  {pos_tag}")
    } else if width >= MEDIUM_MACHINES_MIN_COLS {
        format!("  HOST              STATE        RESOURCE PRESSURE  {pos_tag}")
    } else {
        format!(
            "  {}  {}  PRESSURE  {pos_tag}",
            pad_right_to_width("HOST", host_col),
            pad_right_to_width("STATE", state_col),
        )
    };
    lines.push(FrameLine::plain(col_header, width));

    let remaining = body_budget.saturating_sub(1);
    if remaining == 0 {
        return lines;
    }

    let selected_detail = list.get(sel).and_then(|selected_machine| {
        let mut parts = Vec::new();
        let mut color = Color::Cyan;
        if let Some(summary) = state.machine_drift.get(&selected_machine.name) {
            let detail = format_machine_conditions_summary(summary);
            if !detail.is_empty() {
                parts.push(detail);
            }
            color = match summary.drift_state.as_deref() {
                Some("degraded") => Color::Red,
                Some("drifted" | "unknown") => Color::Yellow,
                _ => Color::Cyan,
            };
        }
        if let Some(slots) = state.extras.machine_slots.get(&selected_machine.name) {
            parts.push(format!("slots: {slots}"));
        }
        if parts.is_empty() {
            None
        } else {
            Some((selected_machine.name.clone(), parts.join(" · "), color))
        }
    });

    let reserve_drift_rows = usize::from(selected_detail.is_some() && remaining >= 2);
    let max_list_rows = remaining.saturating_sub(reserve_drift_rows);
    let (start, end) = viewport_slice(list.len(), sel, max_list_rows);

    for (idx, m) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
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
        let badges = if width >= MEDIUM_MACHINES_MIN_COLS {
            format_machine_badges(m)
        } else {
            let mut compact = Vec::new();
            if m.pause_reason.is_some() {
                compact.push("[PAUSED]".to_owned());
            }
            if m.overloaded {
                compact.push("[OVR]".to_owned());
            }
            if compact.is_empty() {
                String::new()
            } else {
                format!(" {}", compact.join(" "))
            }
        };
        let cond_inline = if width >= WIDE_MACHINES_MIN_COLS {
            state
                .machine_drift
                .get(&m.name)
                .map(format_machine_conditions_compact)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" [{s}]"))
                .unwrap_or_default()
        } else {
            String::new()
        };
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
    } else if let Some((machine_name, detail, detail_color)) = selected_detail {
        if lines.len() + 2 <= body_budget {
            lines.push(FrameLine::default());
        }
        if lines.len() < body_budget {
            lines.push(FrameLine::colored(
                detail_color,
                format!("  DETAIL ({}) : {detail}", clean_inline_text(&machine_name)),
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
    let list = state.filtered_claims();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, list.len());
    let scope_w = if width >= 140 {
        48
    } else if width >= 110 {
        36
    } else if width >= STANDARD_BODY_MIN_COLS {
        28
    } else {
        20
    };
    let holder_w = if width >= 110 {
        22
    } else if width >= STANDARD_BODY_MIN_COLS {
        18
    } else {
        12
    };
    let mut lines = vec![FrameLine::plain(
        format!(
            "  FENCE  {}  {}  PURPOSE {pos_tag}",
            pad_right_to_width("SCOPE", scope_w),
            pad_right_to_width("HOLDER", holder_w),
        ),
        width,
    )];

    let max_list_rows = body_budget.saturating_sub(1);
    let (start, end) = viewport_slice(list.len(), sel, max_list_rows);
    for (idx, c) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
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
    let mut lines = Vec::new();
    if let Some(fair) = &state.extras.fairness
        && body_budget >= 3
    {
        let mut top_tenants: Vec<&FairnessTenantRow> = fair.tenants.iter().collect();
        top_tenants.sort_by(|a, b| {
            b.active_attempts
                .cmp(&a.active_attempts)
                .then_with(|| b.queued_work.cmp(&a.queued_work))
        });
        let top_txt = top_tenants
            .iter()
            .take(3)
            .map(|t| {
                format!(
                    "{}({}/{} {}q)",
                    t.tenant, t.active_attempts, t.max_active_attempts, t.queued_work
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        lines.push(FrameLine::colored(
            Color::Cyan,
            format!(
                "  FAIR-SHARE: slots {}/{} · {} tenants · {top_txt}",
                fair.active_attempts,
                fair.total_attempt_slots,
                fair.tenants.len()
            ),
            width,
        ));
    }

    let list = state.filtered_work();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, list.len());
    let repo_w = if width >= 110 {
        28
    } else if width >= STANDARD_BODY_MIN_COLS {
        22
    } else {
        16
    };
    lines.push(FrameLine::plain(
        format!(
            "  PRI  STATUS   {}  TITLE  {pos_tag}",
            pad_right_to_width("REPOSITORY", repo_w)
        ),
        width,
    ));

    let remaining = body_budget.saturating_sub(lines.len());
    let selected_detail = list.get(sel).map(|w| {
        let mut parts = Vec::new();
        if !w.dispatch_target.is_empty() {
            parts.push(format!("target={}", clean_inline_text(&w.dispatch_target)));
        }
        if !w.source_kind.is_empty() {
            parts.push(format!("source={}", clean_inline_text(&w.source_kind)));
        }
        parts.push(format!("attempts={}", w.attempt_count));
        if let Some(reason) = w.deferral_reason.as_deref()
            && !reason.trim().is_empty()
        {
            parts.push(format!("deferred: {}", clean_inline_text(reason)));
        }
        let color = if w.blocked || w.exhausted {
            Color::Red
        } else if w.deferral_reason.is_some() {
            Color::Yellow
        } else {
            Color::Cyan
        };
        (parts.join(" · "), color)
    });
    let reserve_detail = usize::from(selected_detail.is_some() && remaining >= 2);
    let max_list_rows = remaining.saturating_sub(reserve_detail);
    let (start, end) = viewport_slice(list.len(), sel, max_list_rows);
    for (idx, w) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
        let (tag, color) = if w.blocked {
            ("BLOCKED", Color::Red)
        } else if w.exhausted {
            ("EXHAUST", Color::Red)
        } else if w.deferral_reason.is_some() {
            ("DEFERRED", Color::Yellow)
        } else if w.interactive {
            ("INTERACT", Color::Cyan)
        } else {
            ("READY", Color::Green)
        };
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
    } else if let Some((detail, color)) = selected_detail
        && lines.len() < body_budget
    {
        lines.push(FrameLine::colored(
            color,
            format!("  DETAIL: {detail}"),
            width,
        ));
    }
    lines
}

fn build_panes_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let list = state.filtered_panes();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, list.len());
    let host_w = if width >= 110 {
        18
    } else if width >= STANDARD_BODY_MIN_COLS {
        15
    } else {
        12
    };
    let pane_w = if width >= 110 {
        12
    } else if width >= STANDARD_BODY_MIN_COLS {
        9
    } else {
        6
    };
    let cmd_w = if width >= 110 {
        20
    } else if width >= STANDARD_BODY_MIN_COLS {
        13
    } else {
        10
    };
    let mut lines = vec![FrameLine::plain(
        format!(
            "  {}  {}  {}  TITLE  {pos_tag}",
            pad_right_to_width("HOST", host_w),
            pad_right_to_width("PANE", pane_w),
            pad_right_to_width("COMMAND", cmd_w),
        ),
        width,
    )];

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
    let max_list_rows = if preview_lines.is_empty() {
        remaining_after_header.saturating_sub(osc_needed).max(1)
    } else if remaining_after_header > extras_needed {
        remaining_after_header
            .saturating_sub(extras_needed)
            .clamp(1, MAX_PANE_LIST_ROWS_WITH_PREVIEW)
    } else {
        // Reserve at least the capture header + a few preview lines so short terminals
        // (60x20 / 80x24 with help or filter open) never starve the pane capture preview.
        let min_preview_rows =
            preview_needed.min(remaining_after_header.saturating_sub(1 + osc_needed));
        let reserved_for_list = remaining_after_header
            .saturating_sub(osc_needed + min_preview_rows)
            .clamp(1, (remaining_after_header / 2).max(1));
        reserved_for_list.min(MAX_PANE_LIST_ROWS_WITH_PREVIEW)
    };
    let (start, end) = viewport_slice(list.len(), sel, max_list_rows);

    for (idx, p) in list.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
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
            "  PANE CAPTURE (last 8 lines, Esc to close):".to_owned(),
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

fn build_cairn_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let agent = state.cairn_agent_kind();
    let part = state
        .cairn_partition()
        .unwrap_or_else(|| "default".to_owned());
    let mode_label = match state.cairn_submode {
        CairnSubMode::Projects => "PROJECTS",
        CairnSubMode::Changes => "CHANGES",
    };
    let banner = if width >= 110 {
        format!(
            "  CAIRN [{mode_label}] · projects:{} changes:{} · agent:{agent} part:{part} · [v] view [a] agent [t] part [S] sync [D] dry-run [L] launch",
            state.extras.cairn_projects.len(),
            state.extras.cairn_changes.len(),
        )
    } else {
        format!(
            "  CAIRN [{mode_label}] p:{} c:{} · {agent}/{part} · v/a/t S:sync D:dry L:run",
            state.extras.cairn_projects.len(),
            state.extras.cairn_changes.len(),
        )
    };
    let mut lines = vec![FrameLine::colored(Color::Cyan, banner, width)];
    if lines.len() >= body_budget {
        return lines;
    }

    let sel = state.selected();
    match state.cairn_submode {
        CairnSubMode::Projects => {
            let list = state.filtered_cairn_projects();
            let pos_tag = format_pos_tag(sel, list.len());
            let show_mode = width >= STANDARD_BODY_MIN_COLS;
            let name_w = if width >= 110 {
                22
            } else if show_mode {
                16
            } else {
                13
            };
            let repo_w = if width >= 110 {
                30
            } else if show_mode {
                24
            } else {
                20
            };
            if show_mode {
                lines.push(FrameLine::plain(
                    format!(
                        "  {}  {}  MODE          OPEN   TASKS  {pos_tag}",
                        pad_right_to_width("PROJECT", name_w),
                        pad_right_to_width("REPOSITORY", repo_w),
                    ),
                    width,
                ));
            } else {
                lines.push(FrameLine::plain(
                    format!(
                        "  {}  {}  OPEN  TASKS {pos_tag}",
                        pad_right_to_width("PROJECT", name_w),
                        pad_right_to_width("REPOSITORY", repo_w),
                    ),
                    width,
                ));
            }
            let max_list_rows = body_budget.saturating_sub(lines.len());
            let (start, end) = viewport_slice(list.len(), sel, max_list_rows);
            for (idx, p) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == sel { ">" } else { " " };
                let color = if p.open_changes > 0 {
                    Color::Green
                } else {
                    Color::DarkGrey
                };
                let tasks_txt = if p.tasks_total > 0 {
                    let pct = p.tasks_done.saturating_mul(100) / p.tasks_total;
                    if show_mode {
                        format!("{}/{} ({pct}%)", p.tasks_done, p.tasks_total)
                    } else {
                        format!("{}/{} {pct}%", p.tasks_done, p.tasks_total)
                    }
                } else {
                    "0/0".to_owned()
                };
                let lead_text = if show_mode {
                    format!(
                        "{marker} {}  {}  {}  ",
                        pad_right_to_width(&p.name, name_w),
                        pad_right_to_width(&p.repository, repo_w),
                        pad_right_to_width(&p.mode, 12),
                    )
                } else {
                    format!(
                        "{marker} {}  {}  ",
                        pad_right_to_width(&p.name, name_w),
                        pad_right_to_width(&p.repository, repo_w),
                    )
                };
                lines.push(fit_spans_to_width(
                    vec![
                        StyledSpan {
                            color: None,
                            text: lead_text,
                        },
                        StyledSpan {
                            color: Some(color),
                            text: if show_mode {
                                format!("{:<5}  {tasks_txt}", p.open_changes)
                            } else {
                                format!("{:<4}  {tasks_txt}", p.open_changes)
                            },
                        },
                    ],
                    width,
                ));
            }
            if list.is_empty() && lines.len() < body_budget {
                lines.push(FrameLine::plain(
                    "  (no enrolled Cairn projects — press S to sync or r to refresh)".to_owned(),
                    width,
                ));
            }
        }
        CairnSubMode::Changes => {
            let list = state.filtered_cairn_changes();
            let pos_tag = format_pos_tag(sel, list.len());
            let standard = width >= STANDARD_BODY_MIN_COLS;
            let repo_w = if width >= 110 {
                26
            } else if standard {
                18
            } else {
                13
            };
            let cid_w = if width >= 110 {
                36
            } else if standard {
                22
            } else {
                18
            };
            let stage_w = if standard { 7 } else { 6 };
            if standard {
                lines.push(FrameLine::plain(
                    format!(
                        "  {}  {}  STAGE    TASKS   DEPS  {pos_tag}",
                        pad_right_to_width("REPOSITORY", repo_w),
                        pad_right_to_width("CHANGE ID", cid_w),
                    ),
                    width,
                ));
            } else {
                lines.push(FrameLine::plain(
                    format!(
                        "  {}  {}  STAGE   TSK {pos_tag}",
                        pad_right_to_width("REPOSITORY", repo_w),
                        pad_right_to_width("CHANGE ID", cid_w),
                    ),
                    width,
                ));
            }
            let remaining = body_budget.saturating_sub(lines.len());
            let selected_summary = list
                .get(sel)
                .map(|c| {
                    let deps = if c.depends_on.is_empty() {
                        "none".to_owned()
                    } else {
                        c.depends_on.join(", ")
                    };
                    format!("{} :: deps=[{deps}] :: {}", c.change_id, c.summary)
                })
                .filter(|s| !s.is_empty());
            let reserve = usize::from(selected_summary.is_some() && remaining >= 2);
            let max_list_rows = remaining.saturating_sub(reserve);
            let (start, end) = viewport_slice(list.len(), sel, max_list_rows);
            for (idx, c) in list.iter().enumerate().take(end).skip(start) {
                let marker = if idx == sel { ">" } else { " " };
                let color = match c.stage.as_str() {
                    "ready" | "verified" => Color::Green,
                    "blocked" | "failed" => Color::Red,
                    _ => Color::Yellow,
                };
                let tasks = format!("{}/{}", c.task_done, c.task_total);
                let deps_count = c.depends_on.len();
                lines.push(fit_spans_to_width(
                    vec![
                        StyledSpan {
                            color: None,
                            text: format!(
                                "{marker} {}  {}  ",
                                pad_right_to_width(&c.repository, repo_w),
                                pad_right_to_width(&c.change_id, cid_w),
                            ),
                        },
                        StyledSpan {
                            color: Some(color),
                            text: format!("{}  ", pad_right_to_width(&c.stage, stage_w)),
                        },
                        StyledSpan {
                            color: None,
                            text: if standard {
                                format!("{tasks:<7} {deps_count}")
                            } else {
                                format!("{tasks:<5} d:{deps_count}")
                            },
                        },
                    ],
                    width,
                ));
            }
            if list.is_empty() && lines.len() < body_budget {
                lines.push(FrameLine::plain(
                    "  (no matching open Cairn changes)".to_owned(),
                    width,
                ));
            } else if let Some(summary) = selected_summary
                && lines.len() < body_budget
            {
                lines.push(FrameLine::colored(
                    Color::Cyan,
                    format!("  DETAIL: {}", clean_inline_text(&summary)),
                    width,
                ));
            }
        }
    }
    lines
}

fn build_slurm_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let Some(slurm) = &state.extras.slurm else {
        return vec![
            FrameLine::plain("  SLURM CLUSTER & QUEUE".to_owned(), width),
            FrameLine::plain("  (Slurm cluster status unavailable)".to_owned(), width),
        ];
    };
    let mut lines = vec![FrameLine::colored(
        if slurm.configured && slurm.enabled {
            Color::Green
        } else {
            Color::Yellow
        },
        format!(
            "  SLURM: {} · {} · {} · default={} · active jobs {}/{}",
            slurm.cluster,
            if slurm.configured {
                "CONFIGURED"
            } else {
                "UNCONFIGURED"
            },
            if slurm.enabled { "ENABLED" } else { "DISABLED" },
            if slurm.default_partition.is_empty() {
                "-"
            } else {
                slurm.default_partition.as_str()
            },
            slurm.active_jobs,
            slurm.max_in_flight,
        ),
        width,
    )];
    if let Some(err) = &slurm.error
        && lines.len() < body_budget
    {
        lines.push(FrameLine::colored(
            Color::Red,
            format!("  ERROR: {}", clean_inline_text(err)),
            width,
        ));
    }
    let standard = width >= STANDARD_BODY_MIN_COLS;
    if !slurm.partitions.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            if standard {
                "  PARTITION         STATE      NODES (IDLE/ALLOC/TOT)   CPUS          GPUS"
                    .to_owned()
            } else {
                "  PARTITION     STATE   NODES     CPUS        GPUS".to_owned()
            },
            width,
        ));
        for p in &slurm.partitions {
            if lines.len() >= body_budget {
                break;
            }
            let st_color =
                if p.state.eq_ignore_ascii_case("up") || p.state.eq_ignore_ascii_case("idle") {
                    Color::Green
                } else {
                    Color::Yellow
                };
            if standard {
                lines.push(fit_spans_to_width(
                    vec![
                        StyledSpan {
                            color: None,
                            text: format!("  {}  ", pad_right_to_width(&p.name, 16)),
                        },
                        StyledSpan {
                            color: Some(st_color),
                            text: format!("{}  ", pad_right_to_width(&p.state, 9)),
                        },
                        StyledSpan {
                            color: None,
                            text: format!(
                                "{:<23}  {:<12}  {}/{}",
                                format!("{}/{}/{}", p.nodes_idle, p.nodes_allocated, p.nodes_total),
                                format!("{}/{} idle", p.cpus_idle, p.cpus_total),
                                p.gpus_idle,
                                p.gpus_total,
                            ),
                        },
                    ],
                    width,
                ));
            } else {
                lines.push(fit_spans_to_width(
                    vec![
                        StyledSpan {
                            color: None,
                            text: format!("  {}  ", pad_right_to_width(&p.name, 12)),
                        },
                        StyledSpan {
                            color: Some(st_color),
                            text: format!("{}  ", pad_right_to_width(&p.state, 6)),
                        },
                        StyledSpan {
                            color: None,
                            text: format!(
                                "{:<8}  {:<10}  {}/{}",
                                format!("{}/{}/{}", p.nodes_idle, p.nodes_allocated, p.nodes_total),
                                format!("{}/{}", p.cpus_idle, p.cpus_total),
                                p.gpus_idle,
                                p.gpus_total,
                            ),
                        },
                    ],
                    width,
                ));
            }
        }
    }
    if lines.len() + 2 <= body_budget {
        lines.push(FrameLine::default());
    }
    let jobs = state.filtered_slurm_jobs();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, jobs.len());
    if lines.len() < body_budget {
        lines.push(FrameLine::plain(
            if standard {
                format!(
                    "  JOB ID      STATE      PARTITION     USER        ELAPSED/LIMIT  NAME  {pos_tag}"
                )
            } else {
                format!("  JOB     STATE   PART      USER     TIME   NAME {pos_tag}")
            },
            width,
        ));
    }
    let max_rows = body_budget.saturating_sub(lines.len());
    let (start, end) = viewport_slice(jobs.len(), sel, max_rows);
    for (idx, j) in jobs.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
        if standard {
            lines.push(FrameLine::plain(
                format!(
                    "{marker} {}  {}  {}  {}  {}/{}  {}",
                    pad_right_to_width(&j.job_id, 10),
                    pad_right_to_width(&j.state, 9),
                    pad_right_to_width(&j.partition, 12),
                    pad_right_to_width(&j.user, 10),
                    j.elapsed,
                    j.time_limit,
                    j.name,
                ),
                width,
            ));
        } else {
            lines.push(FrameLine::plain(
                format!(
                    "{marker} {}  {}  {}  {}  {}  {}",
                    pad_right_to_width(&j.job_id, 6),
                    pad_right_to_width(&j.state, 6),
                    pad_right_to_width(&j.partition, 8),
                    pad_right_to_width(&j.user, 7),
                    pad_right_to_width(&j.elapsed, 5),
                    j.name,
                ),
                width,
            ));
        }
    }
    if jobs.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (no active or recent Slurm jobs)".to_owned(),
            width,
        ));
    }
    lines
}

fn build_merge_body(state: &CockpitUiState, width: usize, body_budget: usize) -> Vec<FrameLine> {
    if body_budget == 0 {
        return Vec::new();
    }
    let Some(mq) = &state.extras.merge_queue else {
        return vec![
            FrameLine::plain("  MERGE QUEUE".to_owned(), width),
            FrameLine::plain("  (Merge train status unavailable)".to_owned(), width),
        ];
    };
    let status_txt = if mq.paused { "PAUSED" } else { "ACTIVE" };
    let status_color = if mq.paused {
        Color::Yellow
    } else {
        Color::Green
    };
    let batch_txt = mq.active_batch_summary.as_deref().unwrap_or("IDLE");
    let bisect_txt = mq
        .bisect_phase
        .as_deref()
        .map(|b| format!(" · BISECT:{b}"))
        .unwrap_or_default();
    let header_line = if width >= 110 {
        format!(
            "  MERGE QUEUE: {} -> {} @ {} · {status_txt} · {} · {batch_txt}{bisect_txt} · [m] pause/resume [F] flush",
            mq.repository, mq.target_branch, mq.target_base_sha, mq.grouping_mode
        )
    } else {
        format!(
            "  MERGE QUEUE: {} -> {} · {status_txt} · {batch_txt}{bisect_txt} · [m] pause [F] flush",
            mq.repository, mq.target_branch
        )
    };
    let mut lines = vec![FrameLine::colored(status_color, header_line, width)];
    if lines.len() < body_budget {
        lines.push(FrameLine::plain(
            format!(
                "  METRICS: enqueued:{} · landed:{} · ci_runs:{} · reorders:{} · ejected:{}",
                mq.enqueued_total,
                mq.landed_total,
                mq.ci_runs_total,
                mq.reorders_total,
                mq.ejected_total
            ),
            width,
        ));
    }
    if let Some(reason) = &mq.paused_reason
        && lines.len() < body_budget
    {
        lines.push(FrameLine::colored(
            Color::Yellow,
            format!("  PAUSED REASON: {}", clean_inline_text(reason)),
            width,
        ));
    }
    let entries = state.filtered_merge_entries();
    let sel = state.selected();
    let pos_tag = format_pos_tag(sel, entries.len());
    let standard = width >= STANDARD_BODY_MIN_COLS;
    if lines.len() < body_budget {
        lines.push(FrameLine::plain(
            if standard {
                format!("  STATE     POS  PR       AUTHOR              SKIPS  PATHS  {pos_tag}")
            } else {
                format!("  STATE    POS PR     AUTHOR       SKP PATHS {pos_tag}")
            },
            width,
        ));
    }
    let max_rows = body_budget.saturating_sub(lines.len());
    let (start, end) = viewport_slice(entries.len(), sel, max_rows);
    for (idx, e) in entries.iter().enumerate().take(end).skip(start) {
        let marker = if idx == sel { ">" } else { " " };
        let pos_str = e.position.map_or_else(|| "-".to_owned(), |p| p.to_string());
        if standard {
            lines.push(FrameLine::plain(
                format!(
                    "{marker} {}  {:<3}  {:<7}  {}  {:<5}  {}",
                    pad_right_to_width(&e.state, 8),
                    pos_str,
                    format!("#{}", e.pr_number),
                    pad_right_to_width(&e.author, 18),
                    e.fifo_skips,
                    e.paths_summary,
                ),
                width,
            ));
        } else {
            lines.push(FrameLine::plain(
                format!(
                    "{marker} {} {:<3} {:<6} {} {:<3} {}",
                    pad_right_to_width(&e.state, 7),
                    pos_str,
                    format!("#{}", e.pr_number),
                    pad_right_to_width(&e.author, 11),
                    e.fifo_skips,
                    e.paths_summary,
                ),
                width,
            ));
        }
    }
    if entries.is_empty() && lines.len() < body_budget {
        lines.push(FrameLine::plain(
            "  (merge queue is empty)".to_owned(),
            width,
        ));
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
        let hints = if width >= STANDARD_BODY_MIN_COLS {
            [
                "  Press [e] for built-in equivalence + 4-version merge self-check,",
                "  or [E] to verify .kiln/egglog-*.json in current working directory.",
            ]
        } else {
            [
                "  Press [e] for built-in equivalence + 4-way merge check,",
                "  or [E] to verify .kiln/egglog-*.json in cwd.",
            ]
        };
        for help_line in hints {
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
        TuiTab::Machines => build_machines_body(state, width, body_budget),
        TuiTab::Claims => build_claims_body(state, width, body_budget),
        TuiTab::Work => build_work_body(state, width, body_budget),
        TuiTab::Panes => build_panes_body(state, width, body_budget),
        TuiTab::Cairn => build_cairn_body(state, width, body_budget),
        TuiTab::Slurm => build_slurm_body(state, width, body_budget),
        TuiTab::Merge => build_merge_body(state, width, body_budget),
        TuiTab::Egglog => build_egglog_body(state, width, body_budget),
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

fn build_resume_argv_for_tab(program: &str, url: &str, view: TuiTab, filter: &str) -> Vec<String> {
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
            argv: build_resume_argv_for_tab(program, &state.url, state.view, &state.filter),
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
                expires_ms: None,
                state: None,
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
            TuiTab::Machines,
            String::new(),
        );
        state.snapshot = CockpitSnapshot {
            machines: (0..12)
                .map(|i| MachineRow {
                    name: format!("aspen-worker-{i:02}"),
                    health: if i == 0 {
                        "unavailable".to_owned()
                    } else {
                        "available".to_owned()
                    },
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
                    expires_ms: None,
                    state: Some("open".to_owned()),
                })
                .collect(),
            work: (0..35)
                .map(|i| WorkRow {
                    repository: format!("onixresearch/project-{i}"),
                    title: format!("Implement strict viewport clamping for terminal #{i}"),
                    priority: (i % 5) + 1,
                    blocked: i == 4,
                    interactive: i == 2,
                    deferral_reason: (i % 3 == 0)
                        .then(|| "work has no exact git base commit".to_owned()),
                    dispatch_target: "fleet".to_owned(),
                    source_kind: "cairn_artifact".to_owned(),
                    ..WorkRow::default()
                })
                .collect(),
            panes: (0..12)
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
        state.extras = CockpitExtras {
            machine_slots: BTreeMap::from([(
                "aspen-worker-00".to_owned(),
                "omp 2/2 free".to_owned(),
            )]),
            disruption_budgets: Vec::new(),
            cairn_projects: (0..14)
                .map(|i| CairnProjectRow {
                    name: format!("project-{i}"),
                    repository: format!("onixresearch/project-{i}"),
                    checkout: Some(format!("/srv/project-{i}")),
                    mode: "dispatchable".to_owned(),
                    open_changes: i + 1,
                    tasks_done: (i as u64) * 2,
                    tasks_total: (i as u64) * 3 + 1,
                })
                .collect(),
            cairn_changes: (0..40)
                .map(|i| CairnChangeRow {
                    repository: format!("onixresearch/project-{}", i % 14),
                    change_id: format!("change-wave-{i:03}"),
                    stage: "ready".to_owned(),
                    task_done: 3,
                    task_total: 5,
                    depends_on: vec!["base-change".to_owned()],
                    summary: format!("Summary for change #{i}"),
                })
                .collect(),
            slurm: Some(SlurmStatusRow {
                configured: true,
                enabled: true,
                cluster: "onix-fleet".to_owned(),
                default_partition: "batch".to_owned(),
                allowed_partitions: vec!["batch".to_owned(), "compute".to_owned()],
                active_jobs: 1,
                max_in_flight: 16,
                error: None,
                partitions: vec![
                    SlurmPartitionRow {
                        name: "batch".to_owned(),
                        state: "up".to_owned(),
                        nodes_idle: 3,
                        nodes_allocated: 0,
                        nodes_total: 3,
                        cpus_idle: 96,
                        cpus_total: 96,
                        gpus_idle: 0,
                        gpus_total: 0,
                    },
                    SlurmPartitionRow {
                        name: "compute".to_owned(),
                        state: "up".to_owned(),
                        nodes_idle: 2,
                        nodes_allocated: 0,
                        nodes_total: 2,
                        cpus_idle: 64,
                        cpus_total: 64,
                        gpus_idle: 0,
                        gpus_total: 0,
                    },
                ],
                jobs: vec![SlurmJobRow {
                    job_id: "4201".to_owned(),
                    name: "cairn-dag-kiln".to_owned(),
                    partition: "batch".to_owned(),
                    state: "RUNNING".to_owned(),
                    user: "brittonr".to_owned(),
                    elapsed: "00:12:00".to_owned(),
                    time_limit: "02:00:00".to_owned(),
                }],
            }),
            merge_queue: Some(MergeQueueStatusRow {
                repository: "onixresearch/kiln".to_owned(),
                target_branch: "dev".to_owned(),
                target_base_sha: "abcdef12".to_owned(),
                paused: false,
                paused_reason: None,
                grouping_mode: "strict_fifo".to_owned(),
                active_batch_summary: None,
                bisect_phase: None,
                enqueued_total: 2,
                landed_total: 1,
                ci_runs_total: 1,
                reorders_total: 0,
                ejected_total: 0,
                entries: vec![MergeQueueEntryRow {
                    state: "QUEUED".to_owned(),
                    position: Some(1),
                    pr_number: 101,
                    author: "alice".to_owned(),
                    fifo_skips: 0,
                    paths_summary: "1 (crates/kiln-cli/src/cockpit.rs)".to_owned(),
                }],
            }),
            fairness: Some(FairnessSummaryRow {
                total_attempt_slots: 4,
                active_attempts: 2,
                total_gpu_slots: 0,
                active_gpu_slots: 0,
                tenants: vec![
                    FairnessTenantRow {
                        tenant: "onixcomputer/onix-core".to_owned(),
                        active_attempts: 0,
                        max_active_attempts: 4,
                        queued_work: 105,
                        dominant_share_pct: 0,
                    },
                    FairnessTenantRow {
                        tenant: "brittonr/kiln-fleet-sandbox".to_owned(),
                        active_attempts: 2,
                        max_active_attempts: 4,
                        queued_work: 1,
                        dominant_share_pct: 50,
                    },
                ],
            }),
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
        let sizes = [
            (60u16, 20u16),
            (80, 24),
            (100, 30),
            (140, 40),
            (200, 55),
            (40, 12),
        ];

        for (cols, rows) in sizes {
            for view in TuiTab::ALL {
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

                    if cols >= 60 && rows >= 20 {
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
                                && row1.contains("[8]")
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
        state.view = TuiTab::Panes;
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
    fn handle_key_navigation_scrolling_cairn_slurm_merge_and_clean_quit() {
        let client = ureq::AgentBuilder::new().build();
        let mut state = rich_test_ui_state();
        let press = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);

        // --server alias accepted alongside --url and all 8 views.
        let parsed = parse_options(
            [
                "--server".to_owned(),
                "http://127.0.0.1:8095/".to_owned(),
                "--view".to_owned(),
                "cairn".to_owned(),
            ]
            .into_iter(),
        );
        assert_eq!(
            parsed,
            Ok(ParseOutcome::Options(CockpitOptions {
                url: Some("http://127.0.0.1:8095".to_owned()),
                view: TuiTab::Cairn,
                filter: String::new(),
                once: false,
                osc_enabled: true,
            }))
        );

        // Tab & BackTab cycle views cleanly across all 8 tabs.
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::Tab)),
            LoopControl::Continue
        ));
        assert_eq!(state.view, TuiTab::Claims);
        assert!(matches!(
            handle_key(&client, &mut state, press(KeyCode::BackTab)),
            LoopControl::Continue
        ));
        assert_eq!(state.view, TuiTab::Machines);

        // Work tab: PgDn / PgUp / G / g scroll cleanly and selection is per-tab.
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('3')));
        assert_eq!(state.view, TuiTab::Work);
        let _ = handle_key(&client, &mut state, press(KeyCode::PageDown));
        assert_eq!(state.selected(), 10);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('G')));
        assert_eq!(state.selected(), 34);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('g')));
        assert_eq!(state.selected(), 0);
        let _ = handle_key(&client, &mut state, press(KeyCode::PageDown));
        assert_eq!(state.selected(), 10);
        // Switching to Machines and back preserves Work cursor!
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('1')));
        assert_eq!(state.selected(), 0);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('3')));
        assert_eq!(state.selected(), 10);

        // Cairn tab: toggle Projects/Changes (v), cycle agent (a), partition (t), dry-run confirm (D).
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('5')));
        assert_eq!(state.view, TuiTab::Cairn);
        assert_eq!(state.cairn_submode, CairnSubMode::Projects);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('v')));
        assert_eq!(state.cairn_submode, CairnSubMode::Changes);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('a')));
        assert_eq!(state.cairn_agent_kind(), "claude");
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('t')));
        assert_eq!(state.cairn_partition().as_deref(), Some("batch"));
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('D')));
        assert!(matches!(
            state.pending,
            Some(PendingConfirm::SlurmCairnDagPlan(ref w)) if w.as_inner().root_change_id.is_some()
        ));
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('n')));
        assert!(state.pending.is_none());

        // Slurm (6), Merge (7), Egglog (8) reachable directly.
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('6')));
        assert_eq!(state.view, TuiTab::Slurm);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('7')));
        assert_eq!(state.view, TuiTab::Merge);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('8')));
        assert_eq!(state.view, TuiTab::Egglog);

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

    #[test]
    fn enrich_claim_scopes_and_dry_run_dag_notice_handle_live_shapes() {
        let raw_claims = r#"{
            "claims": [
                {
                    "identity": "id-1",
                    "scope": { "target": { "repository": "onixresearch/kiln" }, "path": { "path": "crates/kiln-cli" } },
                    "fence": 1971
                }
            ]
        }"#;
        let mut rows = vec![ClaimRow {
            identity: "id-1".to_owned(),
            scope: "onixresearch/kiln".to_owned(),
            holder: "antigravity@britton-desktop".to_owned(),
            fence: 1971,
            purpose: "audit".to_owned(),
            expires_ms: None,
            state: None,
        }];
        enrich_claim_scopes_from_json(&mut rows, raw_claims);
        assert_eq!(rows[0].scope, "onixresearch/kiln crates/kiln-cli");

        let dry_resp = serde_json::json!({
            "wave_id": "wave-7",
            "repository": "onixresearch/kiln",
            "agent_kind": "omp",
            "partition": "batch",
            "dry_run": true,
            "submitted_count": 0,
            "skipped_count": 1,
            "nodes": [
                { "change_id": "c1", "stage": "ready" },
                { "change_id": "c2", "stage": "ready" },
                { "change_id": "c3", "stage": "archived", "skipped_reason": "archived" }
            ]
        });
        let msg = format_slurm_cairn_dag_response(&dry_resp);
        assert!(msg.contains("2 planned, 1 skipped"), "{msg}");
        assert!(msg.contains("part=batch"), "{msg}");
    }

    #[test]
    fn confirm_prompt_preserves_yn_suffix_at_narrow_widths() {
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Cairn;
        state.cairn_submode = CairnSubMode::Changes;
        let auth = CallerAuthContext::peer_operator("kiln-cockpit-tui", "tui-operator");
        let empty_deps: Vec<String> = Vec::new();
        let candidates = vec![CairnLaunchCandidate {
            repository: "brittonr/aspen",
            change_id: "add-consensus-fast-path-acceleration",
            archived: false,
            task_done: 1,
            task_total: 4,
            depends_on: &empty_deps,
        }];
        let plan_witness = prove_slurm_cairn_dag_plan(
            &auth,
            &SlurmCairnDagInput {
                candidates: &candidates,
                repository: "brittonr/aspen",
                root_change_id: Some("add-consensus-fast-path-acceleration"),
                project_has_checkout: true,
                agent_kind: Some("claude"),
                partition: Some("batch"),
                cpus: None,
                memory_mb: None,
                time_limit_minutes: None,
                slurm: None,
            },
        )
        .ok();
        assert!(plan_witness.is_some());
        state.pending = plan_witness.map(PendingConfirm::SlurmCairnDagPlan);
        state.notice = Some(
            "Confirm DRY-RUN Slurm Cairn DAG for brittonr/aspen (add-consensus-fast-path-acceleration) [agent=claude part=batch]? [y/n]"
                .to_owned(),
        );

        for (cols, rows) in [(60u16, 20u16), (80, 24), (100, 30)] {
            let frame = build_screen_frame(&state, cols, rows, 11_000, false);
            let status_line = frame
                .iter()
                .map(FrameLine::plain_text)
                .find(|l| l.starts_with("STATUS:"))
                .unwrap_or_default();
            assert!(
                status_line.contains("[y/n]"),
                "confirm [y/n] truncated at {cols}x{rows}: {status_line:?}"
            );
            assert!(
                display_width(&status_line) <= usize::from(cols),
                "confirm status overflow at {cols}x{rows}: {status_line:?}"
            );
        }
    }

    #[test]
    fn filter_mode_isolates_all_hotkeys_and_control_chords() {
        let client = ureq::AgentBuilder::new().build();
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Machines;

        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        );
        assert!(state.editing_filter);

        // Typing every hotkey char inside filter mode must NEVER quit, switch tabs, or confirm.
        for ch in [
            'q', 'p', 'P', 'd', 'r', 'L', 'S', 'D', 'R', 'x', 'm', 'F', 'e', 'E', 'v', 'a', 't',
            '?', '1', '2', '3', '4', '5', '6', '7', '8',
        ] {
            let ctrl = handle_key(
                &client,
                &mut state,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
            assert!(
                matches!(ctrl, LoopControl::Continue),
                "hotkey '{ch}' escaped filter mode"
            );
            assert_eq!(state.view, TuiTab::Machines);
            assert!(state.pending.is_none());
            assert!(!state.show_help);
        }
        assert!(state.filter.contains("qpPdrLS"));

        // Ctrl-U clears filter without inserting 'u'; Alt-q is ignored.
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL),
        );
        assert!(state.filter.is_empty());
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT),
        );
        assert!(state.filter.is_empty());

        // Ctrl-W deletes last word only.
        for ch in "hello world".chars() {
            let _ = handle_key(
                &client,
                &mut state,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
        }
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('w'), KeyModifiers::CONTROL),
        );
        assert_eq!(state.filter, "hello ");

        // Exit filter mode with Enter, then verify Ctrl-p / Alt-q in normal mode do NOT trigger hotkeys.
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(!state.editing_filter);
        let ctrl_p = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('p'), KeyModifiers::CONTROL),
        );
        assert!(matches!(ctrl_p, LoopControl::Continue));
        assert!(state.pending.is_none());
        let alt_q = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('q'), KeyModifiers::ALT),
        );
        assert!(matches!(alt_q, LoopControl::Continue));
    }

    #[test]
    fn unicode_emoji_and_combining_widths_and_panes_preview_non_starvation() {
        assert_eq!(char_display_width('✅'), 2);
        assert_eq!(char_display_width('❌'), 2);
        assert_eq!(char_display_width('⚡'), 2);
        assert_eq!(char_display_width('⭐'), 2);
        assert_eq!(char_display_width('🇯'), 2);
        assert_eq!(char_display_width('\u{0301}'), 0);
        assert_eq!(char_display_width('\u{200D}'), 0);
        assert_eq!(char_display_width('\u{FE0F}'), 0);
        assert_eq!(display_width("e\u{0301}✅⚡"), 5);
        assert_eq!(display_width(&pad_right_to_width("日本語", 7)), 7);

        // Panes preview must remain visible even at 60x20 with 12 panes!
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Panes;
        state.show_help = true;
        let frame = build_screen_frame(&state, 60, 20, 11_000, false);
        assert!(frame.len() <= 20);
        let joined: String = frame
            .iter()
            .map(FrameLine::plain_text)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            joined.contains("PANE CAPTURE"),
            "preview header starved at 60x20:\n{joined}"
        );
        assert!(
            joined.contains("  | output line"),
            "preview content lines starved at 60x20:\n{joined}"
        );
    }

    #[test]
    fn plain_once_snapshot_sanitizes_ansi_and_covers_all_sections() {
        let mut state = rich_test_ui_state();
        state.snapshot.machines[0].name = "aspen-\x1b[31mred\x1b[0m".to_owned();
        state.snapshot.claims[0].purpose = "fix \x1b]7501;spoof\x07 bug".to_owned();
        state.snapshot.work[0].title = "build \x1b[32mgreen\x1b[0m".to_owned();
        let out = format_plain_snapshot_full(
            "http://127.0.0.1:8095",
            &state.snapshot,
            &state.machine_drift,
            &state.extras,
        );
        assert!(
            !out.contains('\x1b'),
            "raw ESC leaked in --once output:\n{out}"
        );
        for section in [
            "MACHINES:",
            "FINALIZERS:",
            "CLAIMS:",
            "WORK QUEUE:",
            "PANES:",
            "FAIR-SHARE:",
            "SLURM (",
            "CAIRN (",
            "MERGE QUEUE (",
            "EGGLOG:",
        ] {
            assert!(
                out.contains(section),
                "--once output missing {section}:\n{out}"
            );
        }
        assert!(out.contains("... (+29 more work items)"), "{out}");
        assert!(out.contains("... (+2 more panes)"), "{out}");
        assert!(out.contains("... (+6 more projects)"), "{out}");
    }

    #[test]
    fn server_error_extractor_surfaces_json_error_concisely() {
        assert_eq!(
            extract_server_error_message(
                r#"{"error":"capture expects an empty JSON object","code":"fleet_body"}"#
            ),
            Some("capture expects an empty JSON object".to_owned())
        );
        assert_eq!(
            extract_server_error_message(r#"{"message":"database \u001b[31mlocked\u001b[0m"}"#),
            Some("database locked".to_owned())
        );
        assert_eq!(
            short_url_path("http://127.0.0.1:8095/v1/machines/aspen3/windows/t2j/capture?lines=20"),
            "/v1/machines/aspen3/windows/t2j/capture?lines=20"
        );

        // Enter on Panes dispatches async CapturePane without blocking UI loop.
        let client = ureq::AgentBuilder::new().build();
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Panes;
        let ctrl = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        );
        assert!(matches!(
            ctrl,
            LoopControl::CapturePane { ref machine, ref pane_id }
                if machine == "aspen-0" && pane_id == "pane-00"
        ));
    }

    #[test]
    fn plain_once_work_queue_reports_status_breakdown_and_sanitizes_deferral_reason() {
        let snap = CockpitSnapshot {
            work: vec![
                WorkRow {
                    priority: 50,
                    repository: "onixresearch/noble-lang".into(),
                    title: "cairn:demo".into(),
                    deferral_reason: Some("no free slot \x1b[31mon host\x1b[0m".into()),
                    ..WorkRow::default()
                },
                WorkRow {
                    priority: 1,
                    repository: "onixresearch/kiln".into(),
                    title: "cairn:ready-item".into(),
                    ..WorkRow::default()
                },
                WorkRow {
                    priority: 5,
                    repository: "onixresearch/kiln".into(),
                    title: "cairn:blocked-item".into(),
                    blocked: true,
                    ..WorkRow::default()
                },
                WorkRow {
                    priority: 10,
                    repository: "onixresearch/kiln".into(),
                    title: "cairn:exhausted-item".into(),
                    exhausted: true,
                    ..WorkRow::default()
                },
            ],
            ..CockpitSnapshot::default()
        };
        let rendered = format_plain_snapshot("http://127.0.0.1:8095", &snap);
        assert!(
            rendered.contains("WORK QUEUE: (ready: 1, deferred: 1, blocked: 1, exhausted: 1)"),
            "{rendered}"
        );
        assert!(
            rendered.contains(
                "[p50 DEFERRED] onixresearch/noble-lang — cairn:demo (no free slot on host)"
            ),
            "{rendered}"
        );
        assert!(!rendered.contains('\x1b'), "raw ESC leaked:\n{rendered}");

        let linear_snap = CockpitSnapshot {
            work: vec![WorkRow {
                priority: 100,
                repository: "onixresearch/kiln".into(),
                title: "ENG-123: Swappable Linear intake".into(),
                source_kind: "linear_issue".into(),
                ..WorkRow::default()
            }],
            ..CockpitSnapshot::default()
        };
        let linear_out = format_plain_snapshot("http://127.0.0.1:8095", &linear_snap);
        assert!(
            linear_out.contains(
                "[p100 READY] onixresearch/kiln — ENG-123: Swappable Linear intake [linear_issue]"
            ),
            "{linear_out}"
        );
    }

    #[test]
    fn tui_cairn_live_launch_refuses_completed_changes_before_confirm() {
        let client = ureq::AgentBuilder::new().build();
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Cairn;
        state.cairn_submode = CairnSubMode::Changes;
        state.extras.cairn_projects.push(CairnProjectRow {
            name: "onix-core".into(),
            repository: "onixcomputer/onix-core".into(),
            checkout: Some("/srv/onix-core".into()),
            mode: "dispatchable".into(),
            open_changes: 2,
            tasks_done: 61,
            tasks_total: 64,
        });
        state.extras.cairn_changes = vec![
            CairnChangeRow {
                repository: "onixcomputer/onix-core".into(),
                change_id: "done-only".into(),
                stage: "ready".into(),
                task_done: 60,
                task_total: 60,
                depends_on: Vec::new(),
                summary: String::new(),
            },
            CairnChangeRow {
                repository: "onixcomputer/onix-core".into(),
                change_id: "still-open".into(),
                stage: "ready".into(),
                task_done: 1,
                task_total: 4,
                depends_on: Vec::new(),
                summary: String::new(),
            },
        ];

        // Pressing 'L' on a 60/60 completed change must refuse locally without setting pending confirm.
        state.set_selected(0);
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE),
        );
        assert!(
            state.pending.is_none(),
            "completed Cairn change must never arm live Slurm launch confirm"
        );
        assert!(
            state
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("already complete")),
            "expected refusal notice, got {:?}",
            state.notice
        );

        // Pressing 'D' (dry-run) on a 60/60 completed change with valid checkout DOES succeed!
        state.notice = None;
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('D'), KeyModifiers::NONE),
        );
        assert!(matches!(
            state.pending,
            Some(PendingConfirm::SlurmCairnDagPlan(_))
        ));
        state.pending = None;

        // Pressing 'L' on an incomplete change DOES arm confirmation.
        state.set_selected(1);
        state.notice = None;
        let _ = handle_key(
            &client,
            &mut state,
            KeyEvent::new(KeyCode::Char('L'), KeyModifiers::NONE),
        );
        assert!(matches!(
            state.pending,
            Some(PendingConfirm::SlurmCairnDagLaunch(_))
        ));
    }

    #[test]
    fn tui_witnesses_block_all_impossible_mutations_t1_through_t9() {
        let client = ureq::AgentBuilder::new().build();
        let press = |code: KeyCode| KeyEvent::new(code, KeyModifiers::NONE);
        let valid_hex = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

        // T1 & T2: 'L' and 'D' when cairn_changes is empty MUST refuse (no bypass!).
        let mut state = rich_test_ui_state();
        state.view = TuiTab::Cairn;
        state.cairn_submode = CairnSubMode::Projects;
        state.extras.cairn_changes.clear();
        state.set_selected(0);
        for key in ['L', 'D'] {
            state.pending = None;
            state.notice = None;
            let _ = handle_key(&client, &mut state, press(KeyCode::Char(key)));
            assert!(
                state.pending.is_none(),
                "'{key}' with empty cairn_changes must refuse"
            );
            assert!(state.notice.is_some());
        }

        // T2 & T5: 'D' on cyclic DAG or checkout: None MUST refuse.
        state.extras.cairn_projects = vec![
            CairnProjectRow {
                name: "cyclic".into(),
                repository: "onixresearch/cyclic".into(),
                checkout: Some("/srv/cyclic".into()),
                mode: "dispatchable".into(),
                open_changes: 2,
                tasks_done: 0,
                tasks_total: 2,
            },
            CairnProjectRow {
                name: "no-checkout".into(),
                repository: "onixresearch/no-checkout".into(),
                checkout: None,
                mode: "dispatchable".into(),
                open_changes: 1,
                tasks_done: 0,
                tasks_total: 1,
            },
        ];
        state.extras.cairn_changes = vec![
            CairnChangeRow {
                repository: "onixresearch/cyclic".into(),
                change_id: "cyc-a".into(),
                stage: "ready".into(),
                task_done: 0,
                task_total: 1,
                depends_on: vec!["cyc-b".into()],
                summary: String::new(),
            },
            CairnChangeRow {
                repository: "onixresearch/cyclic".into(),
                change_id: "cyc-b".into(),
                stage: "ready".into(),
                task_done: 0,
                task_total: 1,
                depends_on: vec!["cyc-a".into()],
                summary: String::new(),
            },
            CairnChangeRow {
                repository: "onixresearch/no-checkout".into(),
                change_id: "open-1".into(),
                stage: "ready".into(),
                task_done: 0,
                task_total: 1,
                depends_on: Vec::new(),
                summary: String::new(),
            },
        ];
        state.set_selected(0);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('D')));
        assert!(state.pending.is_none(), "cyclic DAG must refuse 'D'");
        state.set_selected(1);
        let _ = handle_key(&client, &mut state, press(KeyCode::Char('D')));
        assert!(state.pending.is_none(), "checkout: None must refuse 'D'");

        // T3: 'L' when slurm is None, !configured, !enabled, or active_jobs >= max_in_flight MUST refuse.
        let mut live_state = rich_test_ui_state();
        live_state.view = TuiTab::Cairn;
        live_state.cairn_submode = CairnSubMode::Projects;
        live_state.set_selected(0);
        for bad_slurm in [
            None,
            Some(SlurmStatusRow {
                configured: false,
                enabled: false,
                ..SlurmStatusRow::default()
            }),
            Some(SlurmStatusRow {
                configured: true,
                enabled: false,
                default_partition: "batch".into(),
                allowed_partitions: vec!["batch".into()],
                ..SlurmStatusRow::default()
            }),
            Some(SlurmStatusRow {
                configured: true,
                enabled: true,
                default_partition: "batch".into(),
                allowed_partitions: vec!["batch".into()],
                active_jobs: 4,
                max_in_flight: 4,
                ..SlurmStatusRow::default()
            }),
        ] {
            live_state.extras.slurm = bad_slurm;
            live_state.pending = None;
            let _ = handle_key(&client, &mut live_state, press(KeyCode::Char('L')));
            assert!(
                live_state.pending.is_none(),
                "bad slurm state must refuse live 'L'"
            );
        }

        // T4: parse_slurm_status_json MUST NOT add non-allowlisted partitions into allowed_partitions.
        let parsed_slurm = parse_slurm_status_json(
            r#"{
                "configured": true,
                "enabled": true,
                "default_partition": "cpu",
                "allowed_partitions": ["cpu"],
                "partitions": [
                    { "name": "cpu", "state": "UP" },
                    { "name": "secret-gpu", "state": "UP" }
                ]
            }"#,
        );
        assert!(parsed_slurm.is_some());
        if let Some(s) = parsed_slurm {
            assert_eq!(s.allowed_partitions, vec!["cpu".to_owned()]);
        }

        // T6: 'F' on paused / in-flight / missing-base-sha / empty merge train MUST refuse.
        let mut mt_state = rich_test_ui_state();
        mt_state.view = TuiTab::Merge;
        let queued_entry = MergeQueueEntryRow {
            state: "QUEUED".into(),
            position: Some(1),
            pr_number: 42,
            author: "alice".into(),
            fifo_skips: 0,
            paths_summary: "src/lib.rs".into(),
        };
        for bad_mq in [
            MergeQueueStatusRow {
                repository: "onixresearch/kiln".into(),
                target_base_sha: "abc123".into(),
                paused: true,
                entries: vec![queued_entry.clone()],
                ..MergeQueueStatusRow::default()
            },
            MergeQueueStatusRow {
                repository: "onixresearch/kiln".into(),
                target_base_sha: "abc123".into(),
                active_batch_summary: Some("batch-1".into()),
                entries: vec![queued_entry.clone()],
                ..MergeQueueStatusRow::default()
            },
            MergeQueueStatusRow {
                repository: "onixresearch/kiln".into(),
                target_base_sha: "none".into(),
                entries: vec![queued_entry],
                ..MergeQueueStatusRow::default()
            },
            MergeQueueStatusRow {
                repository: "onixresearch/kiln".into(),
                target_base_sha: "abc123".into(),
                entries: Vec::new(),
                ..MergeQueueStatusRow::default()
            },
        ] {
            mt_state.extras.merge_queue = Some(bad_mq);
            mt_state.pending = None;
            let _ = handle_key(&client, &mut mt_state, press(KeyCode::Char('F')));
            assert!(
                mt_state.pending.is_none(),
                "invalid merge train must refuse 'F'"
            );
        }

        // T7: 'P' on paused degraded machine or budget-saturated host MUST refuse; invalid label refuses 'd'/'P'.
        let mut m_state = rich_test_ui_state();
        m_state.view = TuiTab::Machines;
        m_state.snapshot.machines = vec![
            MachineRow {
                name: "deg-host".into(),
                health: "available".into(),
                drift_state: Some("degraded".into()),
                pause_reason: Some("drift".into()),
                ..MachineRow::default()
            },
            MachineRow {
                name: "budget-host".into(),
                health: "available".into(),
                drift_state: Some("in_sync".into()),
                pause_reason: None,
                ..MachineRow::default()
            },
            MachineRow {
                name: "INVALID_HOST".into(),
                health: "available".into(),
                ..MachineRow::default()
            },
        ];
        m_state.extras.disruption_budgets = vec![FleetDisruptionBudget {
            name: "core".into(),
            hosts: vec!["deg-host".into(), "budget-host".into()],
            max_unavailable: 1,
        }];
        m_state.set_selected(0);
        let _ = handle_key(&client, &mut m_state, press(KeyCode::Char('P')));
        assert!(
            m_state.pending.is_none(),
            "degraded host must refuse resume 'P'"
        );
        m_state.set_selected(1);
        let _ = handle_key(&client, &mut m_state, press(KeyCode::Char('P')));
        assert!(
            m_state.pending.is_none(),
            "budget-saturated host must refuse pause 'P'"
        );
        m_state.set_selected(2);
        let _ = handle_key(&client, &mut m_state, press(KeyCode::Char('d')));
        assert!(
            m_state.pending.is_none(),
            "invalid label must refuse drain 'd'"
        );

        // T8: 'R' / 'x' on fence==0, non-BLAKE3 identity, non-open, or expired claim MUST refuse.
        let mut c_state = rich_test_ui_state();
        c_state.view = TuiTab::Claims;
        c_state.snapshot.observed_at_ms = 5_000;
        c_state.snapshot.claims = vec![
            ClaimRow {
                identity: valid_hex.into(),
                scope: "repo".into(),
                holder: "a@h".into(),
                fence: 0,
                purpose: "p".into(),
                expires_ms: Some(9_000),
                state: Some("open".into()),
            },
            ClaimRow {
                identity: "not-hex".into(),
                scope: "repo".into(),
                holder: "a@h".into(),
                fence: 1,
                purpose: "p".into(),
                expires_ms: Some(9_000),
                state: Some("open".into()),
            },
            ClaimRow {
                identity: valid_hex.into(),
                scope: "repo".into(),
                holder: "a@h".into(),
                fence: 2,
                purpose: "p".into(),
                expires_ms: Some(9_000),
                state: Some("released".into()),
            },
            ClaimRow {
                identity: valid_hex.into(),
                scope: "repo".into(),
                holder: "a@h".into(),
                fence: 3,
                purpose: "p".into(),
                expires_ms: Some(4_000),
                state: Some("open".into()),
            },
        ];
        for idx in 0..4 {
            c_state.set_selected(idx);
            c_state.pending = None;
            let _ = handle_key(&client, &mut c_state, press(KeyCode::Char('R')));
            assert!(c_state.pending.is_none(), "claim[{idx}] must refuse 'R'");
        }
        for idx in 0..3 {
            c_state.set_selected(idx);
            c_state.pending = None;
            let _ = handle_key(&client, &mut c_state, press(KeyCode::Char('x')));
            assert!(c_state.pending.is_none(), "claim[{idx}] must refuse 'x'");
        }

        // T9: 'p' when dispatch_state is connecting/unknown and 'S' when cairn_projects is empty MUST refuse.
        let mut d_state = rich_test_ui_state();
        d_state.snapshot.dispatch_state = "connecting".into();
        let _ = handle_key(&client, &mut d_state, press(KeyCode::Char('p')));
        assert!(
            d_state.pending.is_none(),
            "'p' on connecting dispatch must refuse"
        );
        d_state.view = TuiTab::Cairn;
        d_state.extras.cairn_projects.clear();
        let _ = handle_key(&client, &mut d_state, press(KeyCode::Char('S')));
        assert!(d_state.pending.is_none(), "'S' with 0 projects must refuse");
    }
}
