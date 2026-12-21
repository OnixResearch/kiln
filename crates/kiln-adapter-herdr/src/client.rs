//! Bounded client for the herdr CLI.
//!
//! Every operation is one `bounded-exec` child: the pinned executable, an
//! exact argv starting with `--session <local session>` or `--machine
//! <saved machine>`, a cleared environment plus the inventory's explicit
//! `HOME`/`PATH`/`XDG_*`, a deadline and an output bound. Only the JSON shapes
//! this module names are parsed. Failures are `unavailable` (nothing reached
//! herdr), `rejected` (herdr or the adapter refused; nothing changed) or
//! `unknown` (a mutation may have applied). An unknown mutation must be
//! reconciled by listing before any retry; this client never retries.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use bounded_exec::{
    CommandSpec, Completion, Disposition, EnvironmentMode, ExecutionLimits, ExecutionOutput, Input,
    Operation, OutcomePolicy, RunError, RunRequest, TerminationScope, run, run_with_cancellation,
};
use kiln_types::ContentId;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::hc::{
    HC_LIVE_STATE, agent_from_hc_get, decode_hc_agent_list, decode_hc_get, decode_hc_pane_list,
    decode_hc_read, decode_hc_run_output, enrich_pane_from_hc_get, hc_get_args, hc_interrupt_args,
    hc_keys_args, hc_kill_args, hc_ls_args, hc_read_args, hc_run_args_with_dev_shell,
    hc_run_args_with_env, hc_send_args, hc_worktree_add_args, hc_worktree_list_args,
    hc_worktree_remove_args, observation_from_hc_get, parse_git_worktree_porcelain,
    validate_agent_env_entry, validate_window_keys, validate_window_text,
};
pub use crate::hc::{MAX_WINDOW_KEY_BYTES, MAX_WINDOW_KEYS, MAX_WINDOW_TEXT_BYTES};
use crate::inventory::{
    AgentKind, HerdrBackend, HerdrInventory, HerdrMachine, MAX_PATH_BYTES, absolute_path, token,
};
use crate::placement::{
    AGENT_NAME_PREFIX, MachineLoad, Occupancy, attempt_short, count_occupancy, kiln_agent_name,
};
use crate::worktree::{
    BranchFsWorkspaceLayout, DevShellConfig, branchfs_abort_args, branchfs_compose_args,
    branchfs_export_delta_args, jj_workspace_add_args, jj_workspace_forget_args,
    worktree_path_under_root,
};

pub const MAX_DETAIL_BYTES: usize = 192;
pub const MAX_LISTED_AGENTS: usize = 256;
pub const MAX_LISTED_PANES: usize = 256;
pub const MAX_LISTED_WORKTREES: usize = 512;
pub const MAX_PROMPT_BYTES: usize = 32 * 1_024;
pub const MAX_READ_LINES: u32 = 1_000;
pub const MAX_HANDLE_BYTES: usize = 64;
pub const MAX_BRANCH_BYTES: usize = 200;
pub const MAX_PANE_TITLE_BYTES: usize = 512;
pub const MAX_PANE_PATH_BYTES: usize = 1_024;
pub const MAX_PANE_LABEL_BYTES: usize = 128;
pub const POLL_INTERVAL_MS: u64 = 20;
pub const TEARDOWN_TIMEOUT_MS: u64 = 2_000;
/// No stdin is sent (`Input::Null`), but `bounded-exec` requires a nonzero bound.
pub const STDIN_MAX_BYTES: usize = 1;
/// herdr's exit status for CLI usage and local selection errors.
pub const CLI_USAGE_EXIT: i32 = 2;
/// Read source for transcripts: recent output with soft wraps joined.
pub const READ_SOURCE: &str = "recent-unwrapped";
/// Read source for the browser viewer: the visible screen, rendered with SGR.
pub const ANSI_READ_SOURCE: &str = "visible";
/// Largest pane side, in cells, Kiln reports to the viewer; aligned with
/// `web/herdr-viewer` (`MAX_COLUMNS` / `MAX_ROWS`).
pub const MAX_PANE_CELLS: u16 = 500;
/// Logical key that interrupts an interactive agent turn.
pub const INTERRUPT_KEY: &str = "ctrl+c";
/// Git object names Kiln accepts as an exact base: SHA-1 or SHA-256 hex.
pub const COMMIT_HEX_LENGTHS: [usize; 2] = [40, 64];

/// herdr error codes this client interprets.
pub mod codes {
    pub const AGENT_NOT_FOUND: &str = "agent_not_found";
    pub const PANE_NOT_FOUND: &str = "pane_not_found";
    pub const AGENT_NAME_TAKEN: &str = "agent_name_taken";
    pub const AGENT_NOT_READY: &str = "agent_not_ready";
    pub const AGENT_PROMPT_STALLED: &str = "agent_prompt_stalled";
    pub const SERVER_NOT_RUNNING: &str = "server_not_running";
    pub const TIMEOUT: &str = "timeout";
}

/// Agent lifecycle state as herdr reports it; mirrors the fleet core enum.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    Idle,
    Working,
    Blocked,
    Done,
    Unknown,
}

/// Result of [`HerdrClient::status`]. A missing or exited agent is `Gone`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentObservation {
    Status(AgentStatus),
    Gone,
}

/// Failure class shared by every operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FailureClass {
    Unavailable,
    Rejected,
    Unknown,
}

impl FailureClass {
    /// Stable label for journals and operator output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unavailable => "unavailable",
            Self::Rejected => "rejected",
            Self::Unknown => "unknown",
        }
    }
}

/// One classified failure. `code` is herdr's error code when it sent one;
/// `detail` is bounded and control-free.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct HerdrFailure {
    pub class: FailureClass,
    pub code: Option<String>,
    pub detail: String,
}

impl HerdrFailure {
    fn new(class: FailureClass, detail: impl Into<String>) -> Self {
        Self {
            class,
            code: None,
            detail: detail.into(),
        }
    }

    pub(crate) fn rejected(detail: impl Into<String>) -> Self {
        Self::new(FailureClass::Rejected, detail)
    }

    /// Whether herdr reported this code.
    #[must_use]
    pub fn is_code(&self, code: &str) -> bool {
        self.code.as_deref() == Some(code)
    }
}

impl fmt::Display for HerdrFailure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.code {
            Some(code) => write!(
                formatter,
                "{} ({code}): {}",
                self.class.as_str(),
                self.detail
            ),
            None => write!(formatter, "{}: {}", self.class.as_str(), self.detail),
        }
    }
}

/// One live agent as herdr lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HerdrAgent {
    pub name: Option<String>,
    /// herdr's detected agent label; `None` once the agent process exited.
    pub kind: Option<String>,
    pub status: AgentStatus,
    pub pane_id: String,
    pub workspace_id: String,
}

impl HerdrAgent {
    /// The detected kind when Kiln admits it.
    #[must_use]
    pub fn admitted_kind(&self) -> Option<AgentKind> {
        self.kind.as_deref().and_then(AgentKind::parse)
    }
}

/// Result of [`HerdrClient::start_agent`]. `replayed` means the name already
/// named the same kind in the same pane, so no new agent was started.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StartedAgent {
    pub agent: HerdrAgent,
    pub replayed: bool,
}

/// A worktree workspace created by [`HerdrClient::create_worktree`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreatedWorktree {
    pub workspace_id: String,
    pub pane_id: String,
    pub path: String,
    pub branch: String,
}

/// One Git worktree of a repository checkout.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorktreeEntry {
    pub path: String,
    pub branch: Option<String>,
    pub open_workspace_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Effect {
    Read,
    Mutation,
}

impl Effect {
    /// Class for an outcome that cannot be known: a mutation may have
    /// applied; a read simply did not answer.
    const fn uncertain(self) -> FailureClass {
        match self {
            Self::Read => FailureClass::Unavailable,
            Self::Mutation => FailureClass::Unknown,
        }
    }

    /// Class for a response that could not be understood.
    const fn malformed(self) -> FailureClass {
        match self {
            Self::Read => FailureClass::Rejected,
            Self::Mutation => FailureClass::Unknown,
        }
    }
}

#[derive(Deserialize)]
struct Envelope {
    result: serde_json::Value,
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    #[serde(alias = "kind")]
    code: String,
    message: String,
}

#[derive(Deserialize)]
struct WireAgent {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    agent: Option<String>,
    agent_status: AgentStatus,
    pane_id: String,
    workspace_id: String,
}

impl From<WireAgent> for HerdrAgent {
    fn from(wire: WireAgent) -> Self {
        Self {
            name: wire.name,
            kind: wire.agent,
            status: wire.agent_status,
            pane_id: wire.pane_id,
            workspace_id: wire.workspace_id,
        }
    }
}

#[derive(Deserialize)]
struct AgentList {
    agents: Vec<WireAgent>,
}

#[derive(Deserialize)]
struct AgentResult {
    agent: WireAgent,
}

#[derive(Deserialize)]
struct Empty {}

#[derive(Deserialize)]
struct WireWorkspace {
    workspace_id: String,
}

#[derive(Deserialize)]
struct WirePane {
    pane_id: String,
}

/// Scrollback position and viewport height for one Herdr pane.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct PaneScroll {
    pub offset_from_bottom: u32,
    pub max_offset_from_bottom: u32,
    pub viewport_rows: u16,
}

/// One native terminal pane's public identity and sanitized Herdr metadata;
/// raw terminal contents are never included, and raw `terminal_title` is
/// omitted when serializing public window inventories.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct HerdrPane {
    pub pane_id: String,
    pub workspace_id: String,
    pub tab_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_status: Option<AgentStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, alias = "label", skip_serializing_if = "Option::is_none")]
    pub pane_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<bool>,
    #[serde(default, skip_serializing)]
    pub terminal_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_title_stripped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll: Option<PaneScroll>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_msg: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen_turns: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_cmd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_pane_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub osc7501_reported: Option<bool>,
}

#[derive(Deserialize)]
struct PaneList {
    panes: Vec<HerdrPane>,
}

/// A pane's size in terminal cells, as Herdr's layout reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct PaneSize {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Deserialize)]
struct PaneLayoutResult {
    layout: WireLayout,
}

#[derive(Deserialize)]
struct WireLayout {
    panes: Vec<WireLayoutPane>,
}

#[derive(Deserialize)]
struct WireLayoutPane {
    pane_id: String,
    rect: WireRect,
}

#[derive(Deserialize)]
struct WireRect {
    width: u32,
    height: u32,
}

#[derive(Deserialize)]
struct WireWorktree {
    path: String,
    #[serde(default)]
    branch: Option<String>,
    #[serde(default)]
    open_workspace_id: Option<String>,
}

#[derive(Deserialize)]
struct WorktreeCreated {
    workspace: WireWorkspace,
    root_pane: WirePane,
    worktree: WireWorktree,
}

#[derive(Deserialize)]
struct WorktreeList {
    worktrees: Vec<WireWorktree>,
}

/// An admitted herdr client.
// r[impl kiln.fleet.transport]
#[derive(Debug, Clone)]
pub struct HerdrClient {
    inventory: HerdrInventory,
    cancellation: Option<Arc<AtomicBool>>,
}

impl HerdrClient {
    /// Admit one inventory.
    ///
    /// # Errors
    /// Returns the inventory diagnostic when validation fails.
    pub fn new(inventory: HerdrInventory) -> Result<Self, String> {
        inventory.validate()?;
        Ok(Self {
            inventory,
            cancellation: None,
        })
    }

    /// Stop the running child, with owned-process teardown, when `flag` is
    /// raised. A cancelled mutation is `unknown`.
    #[must_use]
    pub fn with_cancellation(mut self, flag: Arc<AtomicBool>) -> Self {
        self.cancellation = Some(flag);
        self
    }

    /// Return the admitted inventory.
    #[must_use]
    pub const fn inventory(&self) -> &HerdrInventory {
        &self.inventory
    }

    /// Check that the machine's herdr server answers API requests.
    ///
    /// # Errors
    /// Returns the classified failure of `agent list`.
    pub fn probe(&self, machine: &str) -> Result<(), HerdrFailure> {
        self.list_agents(machine).map(|_| ())
    }

    /// List every live agent on one machine, Kiln's and others'.
    ///
    /// # Errors
    /// Returns a classified failure; an unavailable machine is never an empty
    /// list.
    pub fn list_agents(&self, machine: &str) -> Result<Vec<HerdrAgent>, HerdrFailure> {
        let machine = self.machine(machine)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let stdout =
                    self.execute(machine, &["agent", "list"], Effect::Read, self.timeout())?;
                let list: AgentList = decode(&stdout, "agent_list", Effect::Read)?;
                if list.agents.len() > MAX_LISTED_AGENTS {
                    return Err(HerdrFailure::rejected("herdr agent list exceeds its bound"));
                }
                Ok(list.agents.into_iter().map(HerdrAgent::from).collect())
            }
            HerdrBackend::Hc => {
                let args = hc_ls_args();
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &arg_refs, Effect::Read, self.timeout())?;
                decode_hc_agent_list(&stdout, machine)
            }
        }
    }

    /// List terminal panes, including panes with no agent or attempt.
    ///
    /// # Errors
    /// Refuses unknown targets and malformed, oversize or unavailable inventories.
    pub fn list_panes(&self, machine: &str) -> Result<Vec<HerdrPane>, HerdrFailure> {
        self.panes(self.machine(machine)?)
    }

    fn panes(&self, machine: &HerdrMachine) -> Result<Vec<HerdrPane>, HerdrFailure> {
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let stdout =
                    self.execute(machine, &["pane", "list"], Effect::Read, self.timeout())?;
                decode_and_sanitize_pane_list(&stdout)
            }
            HerdrBackend::Hc => {
                let args = hc_ls_args();
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &arg_refs, Effect::Read, self.timeout())?;
                decode_hc_pane_list(&stdout, machine)
            }
        }
    }

    /// Re-observe the selected host and read only a pane listed there by its
    /// exact public ID. The CLI prints plain text, not the socket read envelope.
    ///
    /// # Errors
    /// Refuses an invalid ID or bound, or any pane not in the fresh inventory.
    /// Provider failures, including disappearance after listing, propagate.
    pub fn read_observed_pane(
        &self,
        machine: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, String), HerdrFailure> {
        let (machine, mut pane) = self.observed_pane(machine, pane_id, lines)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let lines = lines.to_string();
                let args = [
                    "pane",
                    "read",
                    &pane.pane_id,
                    "--source",
                    READ_SOURCE,
                    "--lines",
                    &lines,
                    "--format",
                    "text",
                ];
                let stdout = self.execute(machine, &args, Effect::Read, self.timeout())?;
                let capture = String::from_utf8(stdout)
                    .map_err(|_| HerdrFailure::rejected("herdr pane output is not UTF-8"))?;
                Ok((pane, capture))
            }
            HerdrBackend::Hc => {
                let _size = self.hc_enrich_observed_pane(machine, &mut pane)?;
                let read_args = hc_read_args(machine, &pane.pane_id, lines);
                let read_refs: Vec<&str> = read_args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &read_refs, Effect::Read, self.timeout())?;
                let capture = decode_hc_read(&stdout)?;
                Ok((pane, capture))
            }
        }
    }

    /// Re-observe the selected host like [`Self::read_observed_pane`], then
    /// read the pane's layout size and its visible screen with ANSI escapes.
    /// The escapes are untrusted terminal state for a renderer, never markup.
    ///
    /// # Errors
    /// Refuses an invalid ID or bound, any pane not in the fresh inventory,
    /// a malformed layout and non-UTF-8 output. Provider failures propagate.
    pub fn read_observed_pane_ansi(
        &self,
        machine: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(HerdrPane, Option<PaneSize>, String), HerdrFailure> {
        let (machine, mut pane) = self.observed_pane(machine, pane_id, lines)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let layout = self.execute(
                    machine,
                    &["pane", "layout", "--pane", &pane.pane_id],
                    Effect::Read,
                    self.timeout(),
                )?;
                let layout: PaneLayoutResult = decode(&layout, "pane_layout", Effect::Read)?;
                let size = pane_size(&layout.layout, &pane.pane_id)?;
                let lines = lines.to_string();
                let args = [
                    "pane",
                    "read",
                    &pane.pane_id,
                    "--source",
                    ANSI_READ_SOURCE,
                    "--lines",
                    &lines,
                    "--format",
                    "ansi",
                ];
                let stdout = self.execute(machine, &args, Effect::Read, self.timeout())?;
                let capture = String::from_utf8(stdout)
                    .map_err(|_| HerdrFailure::rejected("herdr pane output is not UTF-8"))?;
                Ok((pane, size, capture))
            }
            HerdrBackend::Hc => {
                let size = self.hc_enrich_observed_pane(machine, &mut pane)?;
                let read_args = hc_read_args(machine, &pane.pane_id, lines);
                let read_refs: Vec<&str> = read_args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &read_refs, Effect::Read, self.timeout())?;
                let capture = decode_hc_read(&stdout)?;
                Ok((pane, size, capture))
            }
        }
    }

    fn hc_enrich_observed_pane(
        &self,
        machine: &HerdrMachine,
        pane: &mut HerdrPane,
    ) -> Result<Option<PaneSize>, HerdrFailure> {
        let get_args = hc_get_args(machine, &pane.pane_id);
        let get_refs: Vec<&str> = get_args.iter().map(String::as_str).collect();
        let stdout = self.execute(machine, &get_refs, Effect::Read, self.timeout())?;
        let detail = decode_hc_get(&stdout)?;
        if detail
            .state
            .as_deref()
            .is_some_and(|state| state != HC_LIVE_STATE)
        {
            return Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: Some(codes::PANE_NOT_FOUND.to_owned()),
                detail: "hc terminal is no longer live".to_owned(),
            });
        }
        Ok(enrich_pane_from_hc_get(pane, &detail))
    }

    fn execute_hc_window_mutation(
        &self,
        machine: &str,
        pane_id: &str,
        unsupported_message: &'static str,
        validate: impl FnOnce() -> Result<(), HerdrFailure>,
        build_args: impl FnOnce(&HerdrMachine, &str) -> Vec<String>,
    ) -> Result<(), HerdrFailure> {
        if self.inventory.effective_backend() != HerdrBackend::Hc {
            return Err(HerdrFailure::rejected(unsupported_message));
        }
        validate()?;
        let (machine, pane) = self.observed_pane_handle(machine, pane_id)?;
        let args = build_args(machine, &pane.pane_id);
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let _stdout = self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())?;
        Ok(())
    }

    /// Verify `pane_id` is currently observed in the host's live `hc` inventory
    /// and send literal text to it via `hc send <addr> <text>`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` on legacy `herdr` backends, invalid
    /// machine/pane/text bounds, or unobserved panes. Provider failures propagate.
    pub fn send_window_text(
        &self,
        machine: &str,
        pane_id: &str,
        text: &str,
    ) -> Result<(), HerdrFailure> {
        self.execute_hc_window_mutation(
            machine,
            pane_id,
            "interactive window send requires the hc backend",
            || validate_window_text(text),
            |m, addr| hc_send_args(m, addr, text),
        )
    }

    /// Verify `pane_id` is currently observed in the host's live `hc` inventory
    /// and send validated key tokens to it via `hc keys <addr> <keys...>`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` on legacy `herdr` backends, invalid
    /// machine/pane/key tokens, or unobserved panes. Provider failures propagate.
    pub fn send_window_keys(
        &self,
        machine: &str,
        pane_id: &str,
        keys: &[String],
    ) -> Result<(), HerdrFailure> {
        self.execute_hc_window_mutation(
            machine,
            pane_id,
            "interactive window keys require the hc backend",
            || validate_window_keys(keys),
            |m, addr| hc_keys_args(m, addr, keys),
        )
    }

    /// Verify `pane_id` is currently observed in the host's live `hc` inventory
    /// and send an interrupt signal via `hc interrupt <addr>`.
    ///
    /// # Errors
    /// Returns `FailureClass::Rejected` on legacy `herdr` backends, invalid
    /// machine/pane IDs, or unobserved panes. Provider failures propagate.
    pub fn interrupt_window(&self, machine: &str, pane_id: &str) -> Result<(), HerdrFailure> {
        self.execute_hc_window_mutation(
            machine,
            pane_id,
            "interactive window interrupt requires the hc backend",
            || Ok(()),
            hc_interrupt_args,
        )
    }

    fn observed_pane(
        &self,
        machine: &str,
        pane_id: &str,
        lines: u32,
    ) -> Result<(&HerdrMachine, HerdrPane), HerdrFailure> {
        if !(1..=MAX_READ_LINES).contains(&lines) {
            return Err(HerdrFailure::rejected("pane id or line bound is invalid"));
        }
        self.observed_pane_handle(machine, pane_id)
    }

    fn observed_pane_handle(
        &self,
        machine: &str,
        pane_id: &str,
    ) -> Result<(&HerdrMachine, HerdrPane), HerdrFailure> {
        let machine = self.machine(machine)?;
        if !pane_handle(pane_id) {
            return Err(HerdrFailure::rejected("pane id or line bound is invalid"));
        }
        let pane = self
            .panes(machine)?
            .into_iter()
            .find(|pane| pane.pane_id == pane_id)
            .ok_or_else(|| HerdrFailure {
                class: FailureClass::Rejected,
                code: Some(codes::PANE_NOT_FOUND.to_owned()),
                detail: "pane is not in this host's current inventory".to_owned(),
            })?;
        Ok((machine, pane))
    }

    /// Kiln agents per admitted kind on every inventory machine. A machine
    /// that cannot be listed is recorded as unavailable, not as empty.
    #[must_use]
    pub fn occupancy(&self) -> Occupancy {
        self.occupancy_with_session_counts(|_, _| {})
    }

    /// As [`Self::occupancy`], also reporting the total entries in each list
    /// (including non-Kiln agents), or `None` if the bounded read failed.
    #[must_use]
    pub fn occupancy_with_session_counts(
        &self,
        mut observe: impl FnMut(&str, Option<usize>),
    ) -> Occupancy {
        let machines = self
            .inventory
            .machines
            .iter()
            .map(|machine| {
                let listed = self.list_agents(&machine.label);
                observe(&machine.label, listed.as_ref().ok().map(Vec::len));
                let load = match listed {
                    Ok(agents) => MachineLoad::Available(count_occupancy(&agents)),
                    Err(failure) => MachineLoad::Unavailable(failure),
                };
                (machine.label.clone(), load)
            })
            .collect();
        Occupancy {
            machines,
            pressure: std::collections::BTreeMap::new(),
        }
    }

    // Deviation from the design's `create_worktree(machine, repository,
    // branch, base)`: the attempt is passed to derive the worktree path
    // `<worktree_root>/<attempt12>` and the label `kiln-<attempt12>`.
    /// Create and open a fresh Git worktree workspace at the exact `base`
    /// commit on a new `branch`.
    ///
    /// # Errors
    /// Refuses unknown repositories, invalid branches and non-commit bases
    /// before running herdr; otherwise returns a classified failure. A
    /// response that names another path or branch is `unknown`.
    pub fn create_worktree(
        &self,
        machine: &str,
        repository: &str,
        branch: &str,
        base: &str,
        attempt: &ContentId,
    ) -> Result<CreatedWorktree, HerdrFailure> {
        let machine = self.machine(machine)?;
        let checkout = machine.checkout(repository).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "repository {} is not configured on machine {}",
                bounded(repository),
                machine.label
            ))
        })?;
        if !branch_name(branch) {
            return Err(HerdrFailure::rejected("worktree branch is invalid"));
        }
        if !commit_hex(base) {
            return Err(HerdrFailure::rejected(
                "worktree base must be a full commit id",
            ));
        }
        let short = attempt_short(attempt).map_err(HerdrFailure::rejected)?;
        let path = format!("{}/{short}", machine.worktree_root.trim_end_matches('/'));
        if !absolute_path(&path) || path.len() > MAX_PATH_BYTES {
            return Err(HerdrFailure::rejected("worktree path is invalid"));
        }
        let label = format!("{AGENT_NAME_PREFIX}{short}");
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let args = [
                    "worktree",
                    "create",
                    "--cwd",
                    checkout,
                    "--branch",
                    branch,
                    "--base",
                    base,
                    "--path",
                    &path,
                    "--label",
                    &label,
                    "--no-focus",
                ];
                let stdout = self.execute(machine, &args, Effect::Mutation, self.timeout())?;
                let created: WorktreeCreated =
                    decode(&stdout, "worktree_created", Effect::Mutation)?;
                if created.worktree.path != path
                    || created.worktree.branch.as_deref() != Some(branch)
                {
                    return Err(HerdrFailure::new(
                        FailureClass::Unknown,
                        "herdr created a worktree other than the one requested",
                    ));
                }
                if !handle(&created.workspace.workspace_id) || !handle(&created.root_pane.pane_id) {
                    return Err(HerdrFailure::new(
                        FailureClass::Unknown,
                        "herdr worktree response carries invalid handles",
                    ));
                }
                Ok(CreatedWorktree {
                    workspace_id: created.workspace.workspace_id,
                    pane_id: created.root_pane.pane_id,
                    path,
                    branch: branch.to_owned(),
                })
            }
            HerdrBackend::Hc => {
                let args = hc_worktree_add_args(machine, checkout, branch, &path, base);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let _stdout = self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())?;
                Ok(CreatedWorktree {
                    workspace_id: label,
                    pane_id: path.clone(),
                    path,
                    branch: branch.to_owned(),
                })
            }
        }
    }

    /// List the Git worktrees of one configured checkout; used to reconcile
    /// an unknown [`Self::create_worktree`].
    ///
    /// # Errors
    /// Returns a classified failure.
    pub fn list_worktrees(
        &self,
        machine: &str,
        repository: &str,
    ) -> Result<Vec<WorktreeEntry>, HerdrFailure> {
        let machine = self.machine(machine)?;
        let checkout = machine.checkout(repository).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "repository {} is not configured on machine {}",
                bounded(repository),
                machine.label
            ))
        })?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let args = ["worktree", "list", "--cwd", checkout];
                let stdout = self.execute(machine, &args, Effect::Read, self.timeout())?;
                let list: WorktreeList = decode(&stdout, "worktree_list", Effect::Read)?;
                if list.worktrees.len() > MAX_LISTED_WORKTREES {
                    return Err(HerdrFailure::rejected(
                        "herdr worktree list exceeds its bound",
                    ));
                }
                Ok(list
                    .worktrees
                    .into_iter()
                    .map(|worktree| WorktreeEntry {
                        path: worktree.path,
                        branch: worktree.branch,
                        open_workspace_id: worktree.open_workspace_id,
                    })
                    .collect())
            }
            HerdrBackend::Hc => {
                let args = hc_worktree_list_args(machine, checkout);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &arg_refs, Effect::Read, self.timeout())?;
                parse_git_worktree_porcelain(&stdout, MAX_LISTED_WORKTREES)
            }
        }
    }

    /// Provision a first-class Jujutsu workspace via `jj workspace add --name <slug> <path>`
    /// under `<worktree_root>/<org>/<repo>/<slug>` (typically
    /// `~/.local/state/worktrees/<org>/<repo>/<slug>`), enforcing worktree path
    /// hygiene before spawning any child process.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, unknown repositories, invalid slugs,
    /// non-absolute `jj` executables, or paths under `/tmp`, `/var/tmp`, or
    /// canonical repository checkouts before running `jj`.
    fn local_jj_checkout<'a>(
        &'a self,
        machine: &str,
        repository: &str,
        jj_executable: &Path,
        remote_error: &'static str,
    ) -> Result<(&'a HerdrMachine, &'a str), HerdrFailure> {
        let machine = self.machine(machine)?;
        if machine.herdr_machine.is_some() {
            return Err(HerdrFailure::rejected(remote_error));
        }
        if !jj_executable.is_absolute() {
            return Err(HerdrFailure::rejected(
                "jj executable must be an absolute path",
            ));
        }
        let checkout = machine.checkout(repository).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "repository {} is not configured on machine {}",
                bounded(repository),
                machine.label
            ))
        })?;
        Ok((machine, checkout))
    }

    /// Provision an ephemeral Jujutsu workspace under `<worktree_root>/<org>/<repo>/<slug>`.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, unknown repositories, invalid slugs,
    /// non-absolute `jj` executables, or paths under `/tmp`, `/var/tmp`, or
    /// canonical repository checkouts before running `jj`.
    pub fn provision_jj_workspace(
        &self,
        machine: &str,
        repository: &str,
        slug: &str,
        base_revision: Option<&str>,
        jj_executable: &Path,
    ) -> Result<String, HerdrFailure> {
        let (machine, checkout) = self.local_jj_checkout(
            machine,
            repository,
            jj_executable,
            "local jj workspace provisioning requires a local machine entry",
        )?;
        let path =
            worktree_path_under_root(&machine.worktree_root, repository, slug, Some(checkout))?;
        let args = jj_workspace_add_args(checkout, slug, &path, base_revision)?;
        let _stdout =
            self.execute_program(jj_executable, &args, Effect::Mutation, self.timeout())?;
        Ok(path)
    }

    /// Forget a previously provisioned Jujutsu workspace via `jj workspace forget <slug>`.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, unknown repositories, invalid slugs,
    /// or non-absolute `jj` executables before running `jj`.
    pub fn forget_jj_workspace(
        &self,
        machine: &str,
        repository: &str,
        slug: &str,
        jj_executable: &Path,
    ) -> Result<(), HerdrFailure> {
        let (_machine, checkout) = self.local_jj_checkout(
            machine,
            repository,
            jj_executable,
            "local jj workspace forget requires a local machine entry",
        )?;
        let args = jj_workspace_forget_args(checkout, slug)?;
        let _stdout =
            self.execute_program(jj_executable, &args, Effect::Mutation, self.timeout())?;
        Ok(())
    }

    /// Export a BranchFS workspace's commutative delta into its Pijul repository
    /// via `kiln-branchfs-fuse export-delta ...`.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, non-absolute executables, invalid
    /// layouts/sockets/branches, or malformed UTF-8 output before/after spawning.
    pub fn export_branchfs_delta(
        &self,
        machine: &str,
        layout: &BranchFsWorkspaceLayout,
        branch: &str,
        channel: Option<&str>,
        message: Option<&str>,
        branchfs_executable: &Path,
    ) -> Result<String, HerdrFailure> {
        let machine = self.machine(machine)?;
        if machine.herdr_machine.is_some() {
            return Err(HerdrFailure::rejected(
                "local branchfs export-delta requires a local machine entry",
            ));
        }
        if !branchfs_executable.is_absolute() {
            return Err(HerdrFailure::rejected(
                "kiln-branchfs-fuse executable must be an absolute path",
            ));
        }
        layout.validate(None)?;
        let args = branchfs_export_delta_args(
            &layout.control_socket,
            branch,
            &layout.pijul_repo,
            channel,
            message,
        )?;
        let stdout =
            self.execute_program(branchfs_executable, &args, Effect::Mutation, self.timeout())?;
        String::from_utf8(stdout)
            .map_err(|_| HerdrFailure::rejected("branchfs export-delta output is not UTF-8"))
    }

    /// Compose commutative Pijul changes onto a staging channel (and optionally
    /// emit a deterministic 1-way Git mirror snapshot) via
    /// `kiln-branchfs-fuse compose ...`.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, non-absolute executables, invalid
    /// layouts/channels/changes, or malformed UTF-8 output.
    pub fn compose_branchfs_staging(
        &self,
        machine: &str,
        layout: &BranchFsWorkspaceLayout,
        staging_channel: &str,
        changes: &[String],
        project_git: Option<&str>,
        branchfs_executable: &Path,
    ) -> Result<String, HerdrFailure> {
        let machine = self.machine(machine)?;
        if machine.herdr_machine.is_some() {
            return Err(HerdrFailure::rejected(
                "local branchfs compose requires a local machine entry",
            ));
        }
        if !branchfs_executable.is_absolute() {
            return Err(HerdrFailure::rejected(
                "kiln-branchfs-fuse executable must be an absolute path",
            ));
        }
        layout.validate(None)?;
        let args =
            branchfs_compose_args(&layout.pijul_repo, staging_channel, changes, project_git)?;
        let stdout =
            self.execute_program(branchfs_executable, &args, Effect::Mutation, self.timeout())?;
        String::from_utf8(stdout)
            .map_err(|_| HerdrFailure::rejected("branchfs compose output is not UTF-8"))
    }

    /// Abort a live BranchFS workspace branch over its out-of-band UDS control
    /// socket via `kiln-branchfs-fuse abort ...`.
    ///
    /// # Errors
    /// Refuses unknown or remote machines, non-absolute executables, or invalid
    /// layouts/sockets/branches before spawning any child process.
    pub fn abort_branchfs_workspace(
        &self,
        machine: &str,
        layout: &BranchFsWorkspaceLayout,
        branch: &str,
        branchfs_executable: &Path,
    ) -> Result<(), HerdrFailure> {
        let machine = self.machine(machine)?;
        if machine.herdr_machine.is_some() {
            return Err(HerdrFailure::rejected(
                "local branchfs abort requires a local machine entry",
            ));
        }
        if !branchfs_executable.is_absolute() {
            return Err(HerdrFailure::rejected(
                "kiln-branchfs-fuse executable must be an absolute path",
            ));
        }
        layout.validate(None)?;
        let args = branchfs_abort_args(&layout.control_socket, branch)?;
        let _stdout =
            self.execute_program(branchfs_executable, &args, Effect::Mutation, self.timeout())?;
        Ok(())
    }

    /// Start one configured agent kind in an available shell pane.
    ///
    /// A replayed start, where `name` already names the same kind in the same
    /// pane, is reconciled by reading that agent and returns `replayed`.
    ///
    /// # Errors
    /// Refuses kinds not configured on the machine and names outside
    /// `kiln-` plus herdr's grammar before running herdr. `agent_not_ready`
    /// and deadlines are `unknown`: the agent may be running.
    pub fn start_agent(
        &self,
        machine: &str,
        pane: &str,
        name: &str,
        kind: AgentKind,
    ) -> Result<StartedAgent, HerdrFailure> {
        self.start_agent_with_env(machine, pane, name, kind, &[])
    }

    /// Start one configured agent kind in an available shell pane with explicit
    /// per-attempt environment overrides (`CARGO_TARGET_DIR`, `CARGO_INCREMENTAL`,
    /// `RUSTC_WRAPPER`, `ONIX_MANTLE_STATE_DIR`, etc.).
    ///
    /// # Errors
    /// Refuses invalid env entries, unconfigured kinds, and invalid names/panes.
    pub fn start_agent_with_env(
        &self,
        machine: &str,
        pane: &str,
        name: &str,
        kind: AgentKind,
        extra_env: &[(String, String)],
    ) -> Result<StartedAgent, HerdrFailure> {
        for (key, value) in extra_env {
            validate_agent_env_entry(key, value)?;
        }
        let machine = self.machine(machine)?;
        let configured = machine.agent(kind).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "agent kind {} is not configured on machine {}",
                kind.as_str(),
                machine.label
            ))
        })?;
        if !kiln_agent_name(name) {
            return Err(HerdrFailure::rejected("agent name is invalid"));
        }
        let deadline = self
            .inventory
            .start_timeout_ms
            .saturating_add(self.inventory.timeout_ms);
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                if !handle(pane) {
                    return Err(HerdrFailure::rejected("pane id is invalid"));
                }
                let start_timeout = self.inventory.start_timeout_ms.to_string();
                let mut args = vec![
                    "agent",
                    "start",
                    name,
                    "--kind",
                    kind.as_str(),
                    "--pane",
                    pane,
                    "--timeout",
                    &start_timeout,
                ];
                if !configured.args.is_empty() {
                    args.push("--");
                    args.extend(configured.args.iter().map(String::as_str));
                }
                match self.execute_with_env(machine, &args, Effect::Mutation, deadline, extra_env) {
                    Ok(stdout) => {
                        let started: AgentResult =
                            decode(&stdout, "agent_started", Effect::Mutation)?;
                        let agent = HerdrAgent::from(started.agent);
                        if agent.name.as_deref() != Some(name) || agent.pane_id != pane {
                            return Err(HerdrFailure::new(
                                FailureClass::Unknown,
                                "herdr started an agent other than the one requested",
                            ));
                        }
                        Ok(StartedAgent {
                            agent,
                            replayed: false,
                        })
                    }
                    Err(failure) if failure.is_code(codes::AGENT_NAME_TAKEN) => {
                        self.reconcile_start(machine, pane, name, kind, failure)
                    }
                    Err(failure) => Err(failure),
                }
            }
            HerdrBackend::Hc => {
                let cwd = if absolute_path(pane) {
                    pane
                } else if handle(pane) {
                    let trimmed = machine.worktree_root.trim_end_matches('/');
                    if trimmed.is_empty() { "/" } else { trimmed }
                } else {
                    return Err(HerdrFailure::rejected("pane id is invalid"));
                };
                let args =
                    hc_run_args_with_env(machine, cwd, name, kind, &configured.args, extra_env)?;
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                match self.execute_with_env(
                    machine,
                    &arg_refs,
                    Effect::Mutation,
                    deadline,
                    extra_env,
                ) {
                    Ok(stdout) => {
                        let agent = decode_hc_run_output(&stdout, machine, name, kind, pane)?;
                        Ok(StartedAgent {
                            agent,
                            replayed: false,
                        })
                    }
                    Err(failure) if failure.is_code(codes::AGENT_NAME_TAKEN) => {
                        self.reconcile_hc_start(machine, name, kind, failure)
                    }
                    Err(failure) => Err(failure),
                }
            }
        }
    }

    /// Start one configured agent kind in an available shell pane, optionally
    /// wrapping the launch command in a hermetic `nix develop --command ...`
    /// dev shell when `dev_shell` is `Some`.
    ///
    /// When `dev_shell` is `None`, behaves identically to [`Self::start_agent`].
    ///
    /// # Errors
    /// Refuses invalid dev-shell configs, legacy `herdr` backends when
    /// `dev_shell` is requested (unsupported capability fails closed before
    /// external effects), unconfigured kinds, and invalid names/panes.
    pub fn start_agent_with_dev_shell(
        &self,
        machine: &str,
        pane: &str,
        name: &str,
        kind: AgentKind,
        dev_shell: Option<&DevShellConfig>,
    ) -> Result<StartedAgent, HerdrFailure> {
        let Some(cfg) = dev_shell else {
            return self.start_agent(machine, pane, name, kind);
        };
        cfg.validate()?;
        let machine = self.machine(machine)?;
        let configured = machine.agent(kind).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "agent kind {} is not configured on machine {}",
                kind.as_str(),
                machine.label
            ))
        })?;
        if !kiln_agent_name(name) {
            return Err(HerdrFailure::rejected("agent name is invalid"));
        }
        if self.inventory.effective_backend() != HerdrBackend::Hc {
            return Err(HerdrFailure::rejected(
                "hermetic dev-shell launch wrapping requires the hc backend",
            ));
        }
        let cwd = if absolute_path(pane) {
            pane
        } else if handle(pane) {
            let trimmed = machine.worktree_root.trim_end_matches('/');
            if trimmed.is_empty() { "/" } else { trimmed }
        } else {
            return Err(HerdrFailure::rejected("pane id is invalid"));
        };
        let deadline = self
            .inventory
            .start_timeout_ms
            .saturating_add(self.inventory.timeout_ms);
        let args =
            hc_run_args_with_dev_shell(machine, cwd, name, kind, &configured.args, Some(cfg))?;
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        match self.execute(machine, &arg_refs, Effect::Mutation, deadline) {
            Ok(stdout) => {
                let agent = decode_hc_run_output(&stdout, machine, name, kind, pane)?;
                Ok(StartedAgent {
                    agent,
                    replayed: false,
                })
            }
            Err(failure) if failure.is_code(codes::AGENT_NAME_TAKEN) => {
                self.reconcile_hc_start(machine, name, kind, failure)
            }
            Err(failure) => Err(failure),
        }
    }

    fn reconcile_hc_start(
        &self,
        machine: &HerdrMachine,
        name: &str,
        kind: AgentKind,
        taken: HerdrFailure,
    ) -> Result<StartedAgent, HerdrFailure> {
        let get_args = hc_get_args(machine, name);
        let get_refs: Vec<&str> = get_args.iter().map(String::as_str).collect();
        let stdout = self
            .execute(machine, &get_refs, Effect::Read, self.timeout())
            .map_err(|_| HerdrFailure {
                class: FailureClass::Unknown,
                code: taken.code.clone(),
                detail: "agent name is taken and its holder could not be read".to_owned(),
            })?;
        let detail = decode_hc_get(&stdout).map_err(|_| HerdrFailure {
            class: FailureClass::Unknown,
            code: taken.code.clone(),
            detail: "agent name is taken and its holder could not be read".to_owned(),
        })?;
        let agent = agent_from_hc_get(&detail, machine, name).map_err(|_| HerdrFailure {
            class: FailureClass::Unknown,
            code: taken.code.clone(),
            detail: "agent name is taken and its holder could not be read".to_owned(),
        })?;
        if agent.admitted_kind() == Some(kind) {
            Ok(StartedAgent {
                agent,
                replayed: true,
            })
        } else {
            Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: taken.code,
                detail: "agent name is held by another pane or kind".to_owned(),
            })
        }
    }

    fn reconcile_start(
        &self,
        machine: &HerdrMachine,
        pane: &str,
        name: &str,
        kind: AgentKind,
        taken: HerdrFailure,
    ) -> Result<StartedAgent, HerdrFailure> {
        let agent = self.agent_get(machine, name).map_err(|_| HerdrFailure {
            class: FailureClass::Unknown,
            code: taken.code.clone(),
            detail: "agent name is taken and its holder could not be read".to_owned(),
        })?;
        if agent.pane_id == pane && agent.admitted_kind() == Some(kind) {
            Ok(StartedAgent {
                agent,
                replayed: true,
            })
        } else {
            Err(HerdrFailure {
                class: FailureClass::Rejected,
                code: taken.code,
                detail: "agent name is held by another pane or kind".to_owned(),
            })
        }
    }

    /// Submit one prompt. Submission does not prove the agent began a turn.
    ///
    /// # Errors
    /// `agent_blocked` and a stale name are `rejected`; a deadline is
    /// `unknown` because the text may have been delivered.
    pub fn prompt(&self, machine: &str, agent: &str, text: &str) -> Result<(), HerdrFailure> {
        let machine = self.machine(machine)?;
        agent_target(agent)?;
        if text.is_empty()
            || text.len() > MAX_PROMPT_BYTES
            || text
                .chars()
                .any(|character| character.is_control() && character != '\n' && character != '\t')
        {
            return Err(HerdrFailure::rejected(
                "prompt text is empty, too long or has controls",
            ));
        }
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let args = ["agent", "prompt", agent, text];
                let stdout = self.execute(machine, &args, Effect::Mutation, self.timeout())?;
                let prompted: AgentResult = decode(&stdout, "agent_prompted", Effect::Mutation)?;
                if prompted.agent.name.as_deref() != Some(agent) {
                    return Err(HerdrFailure::new(
                        FailureClass::Unknown,
                        "herdr prompted an agent other than the one requested",
                    ));
                }
                Ok(())
            }
            HerdrBackend::Hc => {
                let args = hc_send_args(machine, agent, text);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let _stdout = self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())?;
                Ok(())
            }
        }
    }

    /// Observe one agent. A missing name, or a name whose agent exited, is
    /// `Gone`; herdr's `unknown` status stays `Unknown`.
    ///
    /// # Errors
    /// Returns a classified failure; an unreachable machine is never `Gone`.
    pub fn status(&self, machine: &str, agent: &str) -> Result<AgentObservation, HerdrFailure> {
        let machine = self.machine(machine)?;
        agent_target(agent)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => match self.agent_get(machine, agent) {
                Ok(found) if found.kind.is_none() => Ok(AgentObservation::Gone),
                Ok(found) => Ok(AgentObservation::Status(found.status)),
                Err(failure) if failure.is_code(codes::AGENT_NOT_FOUND) => {
                    Ok(AgentObservation::Gone)
                }
                Err(failure) => Err(failure),
            },
            HerdrBackend::Hc => {
                let args = hc_get_args(machine, agent);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                match self.execute(machine, &arg_refs, Effect::Read, self.timeout()) {
                    Ok(stdout) => {
                        let detail = decode_hc_get(&stdout)?;
                        Ok(observation_from_hc_get(&detail))
                    }
                    Err(failure)
                        if failure.is_code(codes::AGENT_NOT_FOUND)
                            || failure.is_code("not_found")
                            || failure.is_code("terminal_not_found") =>
                    {
                        Ok(AgentObservation::Gone)
                    }
                    Err(failure) => Err(failure),
                }
            }
        }
    }

    /// Read up to `lines` recent transcript lines. The text is untrusted
    /// agent output.
    ///
    /// # Errors
    /// Returns a classified failure; `lines` must be within
    /// `1..=MAX_READ_LINES`.
    pub fn read(&self, machine: &str, agent: &str, lines: u32) -> Result<String, HerdrFailure> {
        let machine = self.machine(machine)?;
        agent_target(agent)?;
        if !(1..=MAX_READ_LINES).contains(&lines) {
            return Err(HerdrFailure::rejected("read line count is out of range"));
        }
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let lines = lines.to_string();
                let args = [
                    "agent",
                    "read",
                    agent,
                    "--source",
                    READ_SOURCE,
                    "--lines",
                    &lines,
                ];
                let stdout = self.execute(machine, &args, Effect::Read, self.timeout())?;
                Ok(String::from_utf8_lossy(&stdout).into_owned())
            }
            HerdrBackend::Hc => {
                let args = hc_read_args(machine, agent, lines);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let stdout = self.execute(machine, &arg_refs, Effect::Read, self.timeout())?;
                decode_hc_read(&stdout)
            }
        }
    }

    fn execute_backend_mutation(
        &self,
        machine: &HerdrMachine,
        herdr_args: &[&str],
        hc_args: impl FnOnce() -> Vec<String>,
    ) -> Result<(), HerdrFailure> {
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let stdout = self.execute(machine, herdr_args, Effect::Mutation, self.timeout())?;
                decode::<Empty>(&stdout, "ok", Effect::Mutation).map(|_| ())
            }
            HerdrBackend::Hc => {
                let args = hc_args();
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let _stdout = self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())?;
                Ok(())
            }
        }
    }

    /// Send `ctrl+c` to one agent.
    ///
    /// # Errors
    /// Returns a classified failure; a stale name is `rejected` with code
    /// `agent_not_found`.
    pub fn interrupt(&self, machine: &str, agent: &str) -> Result<(), HerdrFailure> {
        let machine = self.machine(machine)?;
        agent_target(agent)?;
        self.execute_backend_mutation(
            machine,
            &["agent", "send-keys", agent, INTERRUPT_KEY],
            || hc_interrupt_args(machine, agent),
        )
    }

    /// Stop one live agent (maps to `hc kill <addr>` under `Hc`, or closing
    /// the agent's workspace under legacy `Herdr`).
    ///
    /// # Errors
    /// Returns a classified failure when the machine or agent is invalid or
    /// the provider refuses or times out.
    pub fn stop_agent(&self, machine: &str, agent: &str) -> Result<(), HerdrFailure> {
        let machine = self.machine(machine)?;
        agent_target(agent)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                let found = self.agent_get(machine, agent)?;
                let args = ["workspace", "close", &found.workspace_id];
                let stdout = self.execute(machine, &args, Effect::Mutation, self.timeout())?;
                decode::<Empty>(&stdout, "ok", Effect::Mutation).map(|_| ())
            }
            HerdrBackend::Hc => {
                let args = hc_kill_args(machine, agent);
                let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                let _stdout = self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())?;
                Ok(())
            }
        }
    }

    /// Close one workspace and its panes (maps to `hc kill <addr>` plus
    /// worktree/target cleanup under `Hc`).
    ///
    /// # Errors
    /// Returns a classified failure; a closed workspace is `rejected` with
    /// code `workspace_not_found`.
    pub fn close_workspace(&self, machine: &str, workspace: &str) -> Result<(), HerdrFailure> {
        self.close_workspace_with_worktree(machine, workspace, None, None)
    }

    /// Close one workspace and, under [`HerdrBackend::Hc`], also prune its git
    /// worktree and `.kiln-target` directory so worktrees never leak on disk.
    ///
    /// Under [`HerdrBackend::Hc`], `workspace` may be either a terminal/agent
    /// handle (such as `"t5x"` or `"kiln-<short>"`) OR an absolute worktree
    /// path strictly nested under `machine.worktree_root`.
    ///
    /// # Errors
    /// Returns a classified failure when validation fails or teardown fails.
    pub fn close_workspace_with_worktree(
        &self,
        machine: &str,
        workspace: &str,
        worktree_path: Option<&str>,
        repository: Option<&str>,
    ) -> Result<(), HerdrFailure> {
        let machine = self.machine(machine)?;
        match self.inventory.effective_backend() {
            HerdrBackend::Herdr => {
                if !handle(workspace) {
                    return Err(HerdrFailure::rejected("workspace id is invalid"));
                }
                let stdout = self.execute(
                    machine,
                    &["workspace", "close", workspace],
                    Effect::Mutation,
                    self.timeout(),
                )?;
                decode::<Empty>(&stdout, "ok", Effect::Mutation).map(|_| ())
            }
            HerdrBackend::Hc => {
                let is_handle = handle(workspace);
                let is_nested_path = is_nested_worktree_path(&machine.worktree_root, workspace);
                if !is_handle && !is_nested_path {
                    return Err(HerdrFailure::rejected("workspace id is invalid"));
                }
                let validated_explicit_path = match worktree_path {
                    Some(path) if is_nested_worktree_path(&machine.worktree_root, path) => {
                        Some(path.to_owned())
                    }
                    Some(_) => {
                        return Err(HerdrFailure::rejected(
                            "worktree path must be strictly nested under worktree_root",
                        ));
                    }
                    None => None,
                };
                let prune_path = validated_explicit_path
                    .or_else(|| is_nested_path.then(|| workspace.to_owned()))
                    .or_else(|| derive_worktree_path_from_handle(machine, workspace));

                let kill_target = if is_handle {
                    Some(workspace.to_owned())
                } else {
                    derive_agent_name_from_worktree_path(workspace)
                };

                if machine.herdr_machine.is_none()
                    && let Some(path) = &prune_path
                {
                    let _ = validate_local_worktree_removal_target(&machine.worktree_root, path)?;
                }

                let mut kill_error: Option<HerdrFailure> = None;
                if let Some(target) = &kill_target {
                    let args = hc_kill_args(machine, target);
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    if let Err(failure) =
                        self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())
                    {
                        let tolerate_missing = prune_path.is_some()
                            && failure.class == FailureClass::Rejected
                            && (failure.is_code(codes::AGENT_NOT_FOUND)
                                || failure.is_code("not_found"));
                        if !tolerate_missing {
                            kill_error = Some(failure);
                        }
                    }
                }

                if let Some(path) = &prune_path {
                    let checkout =
                        repository
                            .and_then(|repo| machine.checkout(repo))
                            .or_else(|| {
                                (machine.repositories.len() == 1)
                                    .then(|| {
                                        machine.repositories.values().next().map(String::as_str)
                                    })
                                    .flatten()
                            });
                    if let Some(checkout_dir) = checkout {
                        let args = hc_worktree_remove_args(machine, checkout_dir, path);
                        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                        if let Err(failure) =
                            self.execute(machine, &arg_refs, Effect::Mutation, self.timeout())
                            && failure.class != FailureClass::Rejected
                            && kill_error.is_none()
                        {
                            kill_error = Some(failure);
                        }
                    }
                    // For local machines, safely remove any leftover `.kiln-target` or worktree dir
                    // only after verifying neither the worktree path, any intermediate segment, nor
                    // `.kiln-target` escapes `worktree_root` via symlink.
                    if machine.herdr_machine.is_none()
                        && let Some(canon_local) =
                            validate_local_worktree_removal_target(&machine.worktree_root, path)?
                    {
                        let target_dir = canon_local.join(".kiln-target");
                        if let Ok(target_meta) = std::fs::symlink_metadata(&target_dir)
                            && !target_meta.file_type().is_symlink()
                        {
                            let _ = std::fs::remove_dir_all(&target_dir);
                        }
                        let _ = std::fs::remove_dir_all(&canon_local);
                    }
                }

                if let Some(failure) = kill_error {
                    return Err(failure);
                }
                Ok(())
            }
        }
    }

    fn agent_get(&self, machine: &HerdrMachine, agent: &str) -> Result<HerdrAgent, HerdrFailure> {
        let stdout = self.execute(
            machine,
            &["agent", "get", agent],
            Effect::Read,
            self.timeout(),
        )?;
        let info: AgentResult = decode(&stdout, "agent_info", Effect::Read)?;
        let found = HerdrAgent::from(info.agent);
        if found.name.as_deref() != Some(agent) {
            return Err(HerdrFailure::rejected(
                "herdr returned an agent other than the one requested",
            ));
        }
        Ok(found)
    }

    fn machine(&self, label: &str) -> Result<&HerdrMachine, HerdrFailure> {
        self.inventory.machine(label).ok_or_else(|| {
            HerdrFailure::rejected(format!(
                "machine {} is not in the fleet inventory",
                bounded(label)
            ))
        })
    }

    const fn timeout(&self) -> u64 {
        self.inventory.timeout_ms
    }

    fn execute_program(
        &self,
        program: &Path,
        args: &[String],
        effect: Effect,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, HerdrFailure> {
        let policy = OutcomePolicy::new(vec![0], true, false).map_err(|_| {
            HerdrFailure::new(
                FailureClass::Unavailable,
                "herdr execution policy is invalid",
            )
        })?;
        let request = RunRequest {
            command: CommandSpec {
                program: program.to_path_buf(),
                args: args.iter().map(OsString::from).collect(),
                current_dir: PathBuf::from(&self.inventory.environment.home),
                environment_mode: EnvironmentMode::Clear,
                environment: self
                    .inventory
                    .environment
                    .entries()
                    .into_iter()
                    .map(|(name, value)| (OsString::from(name), OsString::from(value)))
                    .collect(),
                input: Input::Null,
            },
            limits: ExecutionLimits {
                timeout_ms,
                stdin_max_bytes: STDIN_MAX_BYTES,
                stdout_max_bytes: self.inventory.max_output_bytes,
                stderr_max_bytes: self.inventory.max_output_bytes,
                poll_interval_ms: POLL_INTERVAL_MS,
                teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
            },
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: policy,
        };
        let result = match &self.cancellation {
            Some(flag) => run_with_cancellation(request, flag),
            None => run(request),
        };
        match result {
            Ok(output) if output.disposition == Disposition::Succeeded => Ok(output.stdout.bytes),
            Ok(output) => {
                let text = detail(&output.stderr.bytes).or_else(|| detail(&output.stdout.bytes));
                match (output.completion, output.disposition) {
                    (Completion::TimedOut, _) | (_, Disposition::TimedOut) => {
                        Err(HerdrFailure::new(
                            effect.uncertain(),
                            "worktree command exceeded its deadline",
                        ))
                    }
                    (Completion::Cancelled, _) | (_, Disposition::Cancelled) => Err(
                        HerdrFailure::new(effect.uncertain(), "worktree command was cancelled"),
                    ),
                    (_, Disposition::OutputLimitExceeded(_)) => Err(HerdrFailure::new(
                        effect.malformed(),
                        "worktree command output exceeds its bound",
                    )),
                    _ => Err(HerdrFailure::new(
                        effect.uncertain(),
                        text.unwrap_or_else(|| "worktree command exited with an error".to_owned()),
                    )),
                }
            }
            Err(error) if spawn_failed(&error) => Err(HerdrFailure::new(
                FailureClass::Unavailable,
                "worktree executable could not be started",
            )),
            Err(_) => Err(HerdrFailure::new(
                effect.uncertain(),
                "worktree command execution failed",
            )),
        }
    }

    fn execute(
        &self,
        machine: &HerdrMachine,
        args: &[&str],
        effect: Effect,
        timeout_ms: u64,
    ) -> Result<Vec<u8>, HerdrFailure> {
        self.execute_with_env(machine, args, effect, timeout_ms, &[])
    }

    fn execute_with_env(
        &self,
        machine: &HerdrMachine,
        args: &[&str],
        effect: Effect,
        timeout_ms: u64,
        extra_env: &[(String, String)],
    ) -> Result<Vec<u8>, HerdrFailure> {
        let request = self.request_with_env(machine, args, timeout_ms, extra_env)?;
        let result = match &self.cancellation {
            Some(flag) => run_with_cancellation(request, flag),
            None => run(request),
        };
        let remote = machine.herdr_machine.is_some();
        let backend = self.inventory.effective_backend();
        match result {
            Ok(output) if output.disposition == Disposition::Succeeded => Ok(output.stdout.bytes),
            Ok(output) => Err(classify_output(&output, effect, remote, backend)),
            Err(error) if spawn_failed(&error) => Err(HerdrFailure::new(
                FailureClass::Unavailable,
                "herdr executable could not be started",
            )),
            Err(_) => Err(HerdrFailure::new(
                effect.uncertain(),
                "herdr execution failed",
            )),
        }
    }

    fn request_with_env(
        &self,
        machine: &HerdrMachine,
        args: &[&str],
        timeout_ms: u64,
        extra_env: &[(String, String)],
    ) -> Result<RunRequest, HerdrFailure> {
        let full = build_argv(&self.inventory, machine, args);
        let policy = OutcomePolicy::new(vec![0], true, false).map_err(|_| {
            HerdrFailure::new(
                FailureClass::Unavailable,
                "herdr execution policy is invalid",
            )
        })?;
        let mut environment: Vec<(OsString, OsString)> = self
            .inventory
            .environment
            .entries()
            .into_iter()
            .map(|(name, value)| (OsString::from(name), OsString::from(value)))
            .collect();
        for (name, value) in extra_env {
            let os_name = OsString::from(name);
            environment.retain(|(existing, _)| existing != &os_name);
            environment.push((os_name, OsString::from(value)));
        }
        Ok(RunRequest {
            command: CommandSpec {
                program: self.inventory.executable.clone(),
                args: full,
                current_dir: PathBuf::from(&self.inventory.environment.home),
                environment_mode: EnvironmentMode::Clear,
                environment,
                input: Input::Null,
            },
            limits: ExecutionLimits {
                timeout_ms,
                stdin_max_bytes: STDIN_MAX_BYTES,
                stdout_max_bytes: self.inventory.max_output_bytes,
                stderr_max_bytes: self.inventory.max_output_bytes,
                poll_interval_ms: POLL_INTERVAL_MS,
                teardown_timeout_ms: TEARDOWN_TIMEOUT_MS,
            },
            termination_scope: TerminationScope::ProcessGroup,
            outcome_policy: policy,
        })
    }
}

fn is_nested_worktree_path(worktree_root: &str, candidate: &str) -> bool {
    if !absolute_path(candidate) || candidate.len() > MAX_PATH_BYTES {
        return false;
    }
    let root = worktree_root.trim_end_matches('/');
    if root.is_empty() {
        return false;
    }
    let prefix = format!("{root}/");
    let Some(rest) = candidate.strip_prefix(&prefix) else {
        return false;
    };
    !rest.is_empty()
        && rest
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// Validate a local worktree path before local filesystem removal on the `Hc`
/// backend: rejects direct symlinks, intermediate symlinks escaping
/// `worktree_root`, and symlinked `.kiln-target` directories. Returns `Ok(None)`
/// when the path does not exist on disk.
fn validate_local_worktree_removal_target(
    worktree_root: &str,
    path: &str,
) -> Result<Option<std::path::PathBuf>, HerdrFailure> {
    let local_path = Path::new(path);
    match std::fs::symlink_metadata(local_path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(HerdrFailure::rejected(format!(
                "unable to inspect local worktree path `{path}`: {err}"
            )));
        }
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                return Err(HerdrFailure::rejected(format!(
                    "refusing to remove symlinked local worktree path `{path}`"
                )));
            }
        }
    }
    let canon_root = std::fs::canonicalize(Path::new(worktree_root)).map_err(|err| {
        HerdrFailure::rejected(format!(
            "unable to canonicalize worktree_root `{worktree_root}`: {err}"
        ))
    })?;
    let canon_local = std::fs::canonicalize(local_path).map_err(|err| {
        HerdrFailure::rejected(format!(
            "unable to canonicalize local worktree path `{path}`: {err}"
        ))
    })?;
    if !canon_local.starts_with(&canon_root) || canon_local == canon_root {
        return Err(HerdrFailure::rejected(format!(
            "refusing to remove local worktree path `{path}` escaping worktree_root `{worktree_root}`"
        )));
    }
    let target_dir = canon_local.join(".kiln-target");
    match std::fs::symlink_metadata(&target_dir) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(HerdrFailure::rejected(format!(
                "unable to inspect local worktree target dir `{}`: {err}",
                target_dir.display()
            )));
        }
        Ok(target_meta) if target_meta.file_type().is_symlink() => {
            return Err(HerdrFailure::rejected(format!(
                "refusing to remove symlinked `.kiln-target` inside `{path}`"
            )));
        }
        Ok(_) => {}
    }
    Ok(Some(canon_local))
}

fn derive_worktree_path_from_handle(machine: &HerdrMachine, workspace: &str) -> Option<String> {
    let short = workspace.strip_prefix(AGENT_NAME_PREFIX)?;
    if short.len() == 12 && short.bytes().all(|b| b.is_ascii_hexdigit()) {
        let path = format!("{}/{short}", machine.worktree_root.trim_end_matches('/'));
        is_nested_worktree_path(&machine.worktree_root, &path).then_some(path)
    } else {
        None
    }
}

fn derive_agent_name_from_worktree_path(path: &str) -> Option<String> {
    let leaf = path.trim_end_matches('/').rsplit('/').next()?;
    if leaf.len() == 12 && leaf.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(format!("{AGENT_NAME_PREFIX}{leaf}"))
    } else {
        None
    }
}

/// Build the full argv for one child invocation.
///
/// Legacy `herdr` prepends `--machine <saved>` or `--session <session>`;
/// Herdr Core (`hc`) invokes subcommands directly without global selectors.
pub(crate) fn build_argv(
    inventory: &HerdrInventory,
    machine: &HerdrMachine,
    args: &[&str],
) -> Vec<OsString> {
    let mut full = match inventory.effective_backend() {
        HerdrBackend::Herdr => match &machine.herdr_machine {
            Some(saved) => vec![OsString::from("--machine"), OsString::from(saved)],
            None => vec![
                OsString::from("--session"),
                OsString::from(&inventory.session),
            ],
        },
        HerdrBackend::Hc => Vec::with_capacity(args.len()),
    };
    full.extend(args.iter().map(OsString::from));
    full
}

fn decode<T: DeserializeOwned>(
    stdout: &[u8],
    expected: &str,
    effect: Effect,
) -> Result<T, HerdrFailure> {
    let malformed = |what: &str| {
        HerdrFailure::new(
            effect.malformed(),
            format!("herdr response is malformed: {what}"),
        )
    };
    let envelope: Envelope =
        serde_json::from_slice(stdout).map_err(|_| malformed("not a result envelope"))?;
    let kind = envelope
        .result
        .get("type")
        .and_then(serde_json::Value::as_str);
    if kind != Some(expected) {
        return Err(malformed("unexpected result type"));
    }
    serde_json::from_value(envelope.result).map_err(|_| malformed("unexpected result shape"))
}

fn classify_output(
    output: &ExecutionOutput,
    effect: Effect,
    remote: bool,
    backend: HerdrBackend,
) -> HerdrFailure {
    match (output.completion, output.disposition) {
        (Completion::TimedOut, _) | (_, Disposition::TimedOut) => {
            HerdrFailure::new(effect.uncertain(), "herdr command exceeded its deadline")
        }
        (Completion::Cancelled, _) | (_, Disposition::Cancelled) => {
            HerdrFailure::new(effect.uncertain(), "herdr command was cancelled")
        }
        (_, Disposition::OutputLimitExceeded(_)) => {
            HerdrFailure::new(effect.malformed(), "herdr response exceeds its bound")
        }
        _ => match backend {
            HerdrBackend::Herdr => classify_exit(output, effect, remote),
            HerdrBackend::Hc => classify_hc_exit(output, effect, remote),
        },
    }
}

/// Classify a nonzero exit from `hc`, checking structured JSON errors first and
/// falling back to bounded stderr diagnostics.
fn classify_hc_exit(output: &ExecutionOutput, effect: Effect, remote: bool) -> HerdrFailure {
    let parsed = serde_json::from_slice::<ErrorEnvelope>(&output.stderr.bytes)
        .or_else(|_| serde_json::from_slice::<ErrorEnvelope>(&output.stdout.bytes));
    if let Ok(ErrorEnvelope { error }) = parsed {
        return HerdrFailure {
            class: class_for_code(&error.code, effect, remote),
            detail: detail(error.message.as_bytes())
                .unwrap_or_else(|| "hc refused the request".to_owned()),
            code: Some(bounded(&error.code)),
        };
    }
    let text = detail(&output.stderr.bytes).or_else(|| detail(&output.stdout.bytes));
    if let Some(ref line) = text {
        let lower = line.to_ascii_lowercase();
        if lower.contains("not found")
            || lower.contains("not_found")
            || lower.contains("no such terminal")
            || lower.contains("no terminal ")
            || lower.contains("unknown terminal")
        {
            return HerdrFailure {
                class: FailureClass::Rejected,
                code: Some(codes::AGENT_NOT_FOUND.to_owned()),
                detail: line.clone(),
            };
        }
        if lower.contains("already")
            && (lower.contains("name")
                || lower.contains("in use")
                || lower.contains("exists")
                || lower.contains("taken"))
        {
            return HerdrFailure {
                class: FailureClass::Rejected,
                code: Some(codes::AGENT_NAME_TAKEN.to_owned()),
                detail: line.clone(),
            };
        }
        if lower.contains("unknown machine") {
            return HerdrFailure::new(FailureClass::Unavailable, line.clone());
        }
        if [
            "not running",
            "connection refused",
            "cannot connect",
            "failed to connect",
            "unreachable",
            "server_not_running",
        ]
        .iter()
        .any(|marker| lower.contains(marker))
        {
            let class = if remote {
                effect.uncertain()
            } else {
                FailureClass::Unavailable
            };
            return HerdrFailure::new(class, line.clone());
        }
    }
    if output.exit_code == Some(CLI_USAGE_EXIT) {
        return HerdrFailure::new(
            FailureClass::Rejected,
            text.unwrap_or_else(|| "hc refused the command line".to_owned()),
        );
    }
    HerdrFailure::new(
        effect.uncertain(),
        text.unwrap_or_else(|| "hc failed without a diagnostic".to_owned()),
    )
}

/// Classify a nonzero exit from herdr's stderr JSON error, falling back to
/// its exit status.
fn classify_exit(output: &ExecutionOutput, effect: Effect, remote: bool) -> HerdrFailure {
    let parsed = serde_json::from_slice::<ErrorEnvelope>(&output.stderr.bytes)
        .or_else(|_| serde_json::from_slice::<ErrorEnvelope>(&output.stdout.bytes));
    if let Ok(ErrorEnvelope { error }) = parsed {
        return HerdrFailure {
            class: class_for_code(&error.code, effect, remote),
            detail: detail(error.message.as_bytes())
                .unwrap_or_else(|| "herdr refused the request".to_owned()),
            code: Some(bounded(&error.code)),
        };
    }
    let text = detail(&output.stderr.bytes);
    if output.exit_code == Some(CLI_USAGE_EXIT) {
        let unknown_machine = text
            .as_deref()
            .is_some_and(|line| line.contains("unknown machine"));
        let class = if unknown_machine {
            FailureClass::Unavailable
        } else {
            FailureClass::Rejected
        };
        return HerdrFailure::new(
            class,
            text.unwrap_or_else(|| "herdr refused the command line".to_owned()),
        );
    }
    HerdrFailure::new(
        effect.uncertain(),
        text.unwrap_or_else(|| "herdr failed without a diagnostic".to_owned()),
    )
}

fn class_for_code(code: &str, effect: Effect, remote: bool) -> FailureClass {
    match code {
        codes::SERVER_NOT_RUNNING => FailureClass::Unavailable,
        codes::TIMEOUT | codes::AGENT_PROMPT_STALLED | codes::AGENT_NOT_READY | "internal" => {
            effect.uncertain()
        }
        connection
            if ["unavailable", "unreachable", "connect"]
                .iter()
                .any(|marker| connection.contains(marker)) =>
        {
            // A lost connection to a remote machine does not prove a
            // forwarded mutation was not applied.
            if remote {
                effect.uncertain()
            } else {
                FailureClass::Unavailable
            }
        }
        _ => FailureClass::Rejected,
    }
}

fn spawn_failed(error: &RunError) -> bool {
    matches!(
        error,
        RunError::EmptyProgram
            | RunError::ProgramNotAbsolute
            | RunError::EmptyCurrentDirectory
            | RunError::CurrentDirectoryNotAbsolute
            | RunError::InvalidLimits(_)
            | RunError::DuplicateEnvironmentName
            | RunError::InputLimitExceeded
            | RunError::Io {
                operation: Operation::Spawn,
                ..
            }
    )
}

fn agent_target(agent: &str) -> Result<(), HerdrFailure> {
    if kiln_agent_name(agent) {
        Ok(())
    } else {
        Err(HerdrFailure::rejected("agent name is invalid"))
    }
}

/// The listed pane's cell size; a size outside `1..=MAX_PANE_CELLS` is absent.
fn pane_size(layout: &WireLayout, pane_id: &str) -> Result<Option<PaneSize>, HerdrFailure> {
    if layout.panes.len() > MAX_LISTED_PANES {
        return Err(HerdrFailure::rejected(
            "herdr pane layout exceeds its bound",
        ));
    }
    let side = |cells: u32| {
        u16::try_from(cells)
            .ok()
            .filter(|cells| (1..=MAX_PANE_CELLS).contains(cells))
    };
    Ok(layout
        .panes
        .iter()
        .find(|pane| pane.pane_id == pane_id)
        .and_then(|pane| {
            Some(PaneSize {
                columns: side(pane.rect.width)?,
                rows: side(pane.rect.height)?,
            })
        }))
}

/// herdr workspace, tab and pane handles: `w1`, `w1:t1`, `w1:p1`.
fn handle(value: &str) -> bool {
    !value.starts_with('-')
        && kiln_types::is_valid_ascii_identifier_with_extra(value, MAX_HANDLE_BYTES, b":_-")
}

/// Path-safe native handle syntax; inventory membership, not syntax, admits a read.
///
/// Accepts legacy Herdr pane handles (`w1:p1`, `w1:pA`) and Herdr Core (`hc`)
/// terminal addresses (`t2p`, `t1x`, `t5` — bounded pure ASCII alphanumeric).
#[must_use]
pub fn pane_handle(value: &str) -> bool {
    if value.is_empty() || value.len() > MAX_HANDLE_BYTES {
        return false;
    }
    let is_legacy = handle(value)
        && value.split_once(":p").is_some_and(|(workspace, pane)| {
            !workspace.is_empty()
                && !workspace.contains(':')
                && !pane.is_empty()
                && pane.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    let is_hc = value.bytes().all(|byte| byte.is_ascii_alphanumeric());
    is_legacy || is_hc
}

pub(crate) fn branch_name(value: &str) -> bool {
    token(value, MAX_BRANCH_BYTES)
        && !value.starts_with(['-', '/', '.'])
        && !value.ends_with(['/', '.'])
        && !value.ends_with(".lock")
        && !value.contains("..")
        && !value.contains("//")
        && !value.contains("@{")
        && !value.contains(['~', '^', ':', '?', '*', '[', '\\'])
}

pub(crate) fn commit_hex(value: &str) -> bool {
    COMMIT_HEX_LENGTHS.contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

pub(crate) fn bounded(value: &str) -> String {
    detail(value.as_bytes()).unwrap_or_default()
}

/// Decode a `herdr pane list` result envelope, enforce strict identity
/// validation and list bounds, and sanitize/bound optional metadata fields
/// without rejecting valid panes for long titles or paths.
fn decode_and_sanitize_pane_list(stdout: &[u8]) -> Result<Vec<HerdrPane>, HerdrFailure> {
    let mut list: PaneList = decode(stdout, "pane_list", Effect::Read)?;
    if list.panes.len() > MAX_LISTED_PANES {
        return Err(HerdrFailure::rejected("herdr pane list exceeds its bound"));
    }
    let mut seen = BTreeSet::new();
    if list.panes.iter().any(|pane| {
        !handle(&pane.workspace_id)
            || !handle(&pane.tab_id)
            || !pane_handle(&pane.pane_id)
            || !seen.insert(pane.pane_id.as_str())
    }) {
        return Err(HerdrFailure::rejected(
            "herdr pane list has invalid or duplicate identities",
        ));
    }
    for pane in &mut list.panes {
        sanitize_pane(pane);
    }
    Ok(list.panes)
}

pub(crate) fn sanitize_pane(pane: &mut HerdrPane) {
    pane.agent = sanitize_optional_pane_text(pane.agent.take(), MAX_PANE_LABEL_BYTES);
    pane.name = sanitize_optional_pane_text(pane.name.take(), MAX_PANE_LABEL_BYTES);
    pane.pane_label = sanitize_optional_pane_text(pane.pane_label.take(), MAX_PANE_LABEL_BYTES);
    pane.cwd = sanitize_optional_pane_text(pane.cwd.take(), MAX_PANE_PATH_BYTES);
    pane.foreground_cwd =
        sanitize_optional_pane_text(pane.foreground_cwd.take(), MAX_PANE_PATH_BYTES);
    pane.terminal_title =
        sanitize_optional_pane_text(pane.terminal_title.take(), MAX_PANE_TITLE_BYTES);
    pane.terminal_title_stripped =
        sanitize_optional_pane_text(pane.terminal_title_stripped.take(), MAX_PANE_TITLE_BYTES);
    pane.terminal_id = sanitize_optional_pane_text(pane.terminal_id.take(), MAX_PANE_LABEL_BYTES);
    pane.status_kind = sanitize_optional_pane_text(pane.status_kind.take(), MAX_PANE_LABEL_BYTES);
    pane.status_msg = sanitize_optional_pane_text(pane.status_msg.take(), MAX_PANE_TITLE_BYTES);
    pane.status_progress = pane.status_progress.map(|pct| pct.min(100));
    pane.foreground_cmd =
        sanitize_optional_pane_text(pane.foreground_cmd.take(), MAX_PANE_LABEL_BYTES);
    pane.parent_pane_id =
        sanitize_optional_pane_text(pane.parent_pane_id.take(), MAX_PANE_LABEL_BYTES);
}

/// Strip Unicode control characters and bound UTF-8 byte length cleanly.
fn sanitize_optional_pane_text(value: Option<String>, max_bytes: usize) -> Option<String> {
    kiln_types::sanitize_bounded_text(value.as_deref()?, max_bytes)
}

/// Keep only a bounded, control-free first line of diagnostics.
fn detail(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let line = text.lines().next()?;
    let cleaned: String = line
        .chars()
        .take(MAX_DETAIL_BYTES)
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_classify_by_effect_and_transport() {
        assert_eq!(
            class_for_code("server_not_running", Effect::Mutation, true),
            FailureClass::Unavailable
        );
        assert_eq!(
            class_for_code("timeout", Effect::Mutation, false),
            FailureClass::Unknown
        );
        assert_eq!(
            class_for_code("timeout", Effect::Read, false),
            FailureClass::Unavailable
        );
        assert_eq!(
            class_for_code("machine_unavailable", Effect::Mutation, true),
            FailureClass::Unknown
        );
        assert_eq!(
            class_for_code("machine_unavailable", Effect::Mutation, false),
            FailureClass::Unavailable
        );
        assert_eq!(
            class_for_code("agent_pane_busy", Effect::Mutation, true),
            FailureClass::Rejected
        );
    }

    #[test]
    fn branches_and_bases_are_exact() {
        assert!(branch_name("kiln/impl-0123456789ab-ba9876543210"));
        assert!(!branch_name("-delete"));
        assert!(!branch_name("kiln/../main"));
        assert!(!branch_name("kiln/x.lock"));
        assert!(!branch_name("kiln x"));
        assert!(!branch_name("kiln/@{1}"));
        assert!(commit_hex(&"a".repeat(40)));
        assert!(commit_hex(&"0".repeat(64)));
        assert!(!commit_hex("main"));
        assert!(!commit_hex(&"A".repeat(40)));
    }

    #[test]
    fn handles_and_details_are_bounded() {
        assert!(handle("w12:p3"));
        assert!(!handle("w1 p1"));
        assert!(!handle("--all"));
        assert_eq!(detail(b"first\nsecond").as_deref(), Some("first"));
        assert_eq!(detail(&[0x01, b'a']).as_deref(), Some("a"));
        assert_eq!(
            detail("x".repeat(1_000).as_bytes()).map(|value| value.len()),
            Some(MAX_DETAIL_BYTES)
        );
        assert_eq!(detail(b"   "), None);
    }

    #[test]
    fn decode_checks_result_type_and_shape() {
        let ok = br#"{"id":"cli:pane:close","result":{"type":"ok"}}"#;
        assert!(decode::<Empty>(ok, "ok", Effect::Mutation).is_ok());
        let wrong = decode::<Empty>(ok, "agent_list", Effect::Read)
            .err()
            .map(|failure| failure.class);
        assert_eq!(wrong, Some(FailureClass::Rejected));
        let garbage = decode::<Empty>(b"not json", "ok", Effect::Mutation)
            .err()
            .map(|failure| failure.class);
        assert_eq!(garbage, Some(FailureClass::Unknown));
        let status = br#"{"id":"x","result":{"type":"agent_list","agents":[{"agent_status":"sleeping","pane_id":"w1:p1","workspace_id":"w1"}]}}"#;
        assert!(decode::<AgentList>(status, "agent_list", Effect::Read).is_err());
    }

    #[test]
    fn pane_layout_reports_only_bounded_listed_sizes() {
        let layout = br#"{"result":{"type":"pane_layout","layout":{"panes":[
            {"pane_id":"w1:p1","rect":{"width":120,"height":40,"x":0,"y":0}},
            {"pane_id":"w1:p2","rect":{"width":0,"height":40,"x":0,"y":0}},
            {"pane_id":"w1:p3","rect":{"width":501,"height":40,"x":0,"y":0}},
            {"pane_id":"w1:p4","rect":{"width":500,"height":500,"x":0,"y":0}}]}}}"#;
        let decoded: Result<PaneLayoutResult, _> = decode(layout, "pane_layout", Effect::Read);
        let Ok(decoded) = decoded else {
            unreachable!("layout must decode");
        };
        assert_eq!(
            pane_size(&decoded.layout, "w1:p1").ok().flatten(),
            Some(PaneSize {
                columns: 120,
                rows: 40
            })
        );
        assert_eq!(pane_size(&decoded.layout, "w1:p2").ok().flatten(), None);
        assert_eq!(pane_size(&decoded.layout, "w1:p3").ok().flatten(), None);
        assert_eq!(
            pane_size(&decoded.layout, "w1:p4").ok().flatten(),
            Some(PaneSize {
                columns: 500,
                rows: 500
            })
        );
        assert_eq!(pane_size(&decoded.layout, "w1:p9").ok().flatten(), None);
        let wrong = br#"{"result":{"type":"pane_list","panes":[]}}"#;
        assert!(decode::<PaneLayoutResult>(wrong, "pane_layout", Effect::Read).is_err());
    }

    #[test]
    fn pane_list_decodes_full_herdr_payload_and_omits_raw_terminal_title_on_wire() {
        let live = br#"{"id":"cli:pane:list","result":{"type":"pane_list","panes":[
            {
                "pane_id":"w1:p1",
                "workspace_id":"w1",
                "tab_id":"w1:t1",
                "agent_status":"working",
                "agent":"claude",
                "name":"kiln-0123456789ab",
                "label":"backend-pane",
                "cwd":"/srv/kiln",
                "foreground_cwd":"/srv/kiln/crates/kiln-adapter-herdr",
                "focused":true,
                "seen":false,
                "terminal_title":"\u001b]0;private raw title\u0007",
                "terminal_title_stripped":"Running cargo test",
                "scroll":{"offset_from_bottom":12,"max_offset_from_bottom":240,"viewport_rows":40},
                "revision":42,
                "terminal_id":"term_7"
            },
            {
                "pane_id":"w2:p2",
                "workspace_id":"w2",
                "tab_id":"w2:t1",
                "agent_status":"done",
                "pane_label":"explicit-label"
            }
        ]}}"#;
        let panes = decode_and_sanitize_pane_list(live)
            .unwrap_or_else(|failure| unreachable!("live pane list must decode: {failure}"));
        assert_eq!(panes.len(), 2);
        let first = panes.first().unwrap_or_else(|| unreachable!());
        assert_eq!(first.pane_id, "w1:p1");
        assert_eq!(first.workspace_id, "w1");
        assert_eq!(first.tab_id, "w1:t1");
        assert_eq!(first.agent_status, Some(AgentStatus::Working));
        assert_eq!(first.agent.as_deref(), Some("claude"));
        assert_eq!(first.name.as_deref(), Some("kiln-0123456789ab"));
        assert_eq!(first.pane_label.as_deref(), Some("backend-pane"));
        assert_eq!(first.cwd.as_deref(), Some("/srv/kiln"));
        assert_eq!(
            first.foreground_cwd.as_deref(),
            Some("/srv/kiln/crates/kiln-adapter-herdr")
        );
        assert_eq!(first.focused, Some(true));
        assert_eq!(first.seen, Some(false));
        assert_eq!(
            first.terminal_title.as_deref(),
            Some("]0;private raw title")
        );
        assert_eq!(
            first.terminal_title_stripped.as_deref(),
            Some("Running cargo test")
        );
        assert_eq!(
            first.scroll,
            Some(PaneScroll {
                offset_from_bottom: 12,
                max_offset_from_bottom: 240,
                viewport_rows: 40,
            })
        );
        assert_eq!(first.revision, Some(42));
        assert_eq!(first.terminal_id.as_deref(), Some("term_7"));

        let wire = serde_json::to_value(first)
            .unwrap_or_else(|err| unreachable!("pane must serialize: {err}"));
        assert!(wire.get("terminal_title").is_none());
        assert_eq!(
            wire.get("terminal_title_stripped")
                .and_then(serde_json::Value::as_str),
            Some("Running cargo test")
        );
        assert_eq!(
            wire.get("pane_label").and_then(serde_json::Value::as_str),
            Some("backend-pane")
        );

        let second = panes.get(1).unwrap_or_else(|| unreachable!());
        assert_eq!(second.agent_status, Some(AgentStatus::Done));
        assert_eq!(second.pane_label.as_deref(), Some("explicit-label"));
    }

    #[test]
    fn pane_list_preserves_legacy_three_field_wire_shape() {
        let legacy = br#"{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"}]}}"#;
        let panes = decode_and_sanitize_pane_list(legacy)
            .unwrap_or_else(|failure| unreachable!("legacy pane list must decode: {failure}"));
        let serialized = serde_json::to_string(&panes)
            .unwrap_or_else(|err| unreachable!("legacy pane must serialize: {err}"));
        assert_eq!(
            serialized,
            r#"[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"}]"#
        );
    }

    #[test]
    fn pane_list_sanitizes_control_chars_and_bounds_long_metadata_without_rejecting() {
        let long_title = "🔥".repeat(200);
        let long_path = format!("/{}", "a".repeat(MAX_PANE_PATH_BYTES + 200));
        let long_label = format!("\u{0000}\u{0007}lbl-{}\n\r\u{001b}", "b".repeat(300));
        let payload = serde_json::json!({
            "result": {
                "type": "pane_list",
                "panes": [{
                    "pane_id": "w1:p1",
                    "workspace_id": "w1",
                    "tab_id": "w1:t1",
                    "agent": "\u{001b}[31mclaude\u{0007}\n",
                    "name": "   \u{0000}\u{0007}\n  ",
                    "pane_label": long_label,
                    "cwd": long_path,
                    "foreground_cwd": "/tmp/\u{0000}ok\u{009b}",
                    "terminal_title": long_title,
                    "terminal_title_stripped": long_title,
                    "terminal_id": "term_\u{0001}9"
                }]
            }
        });
        let bytes = serde_json::to_vec(&payload)
            .unwrap_or_else(|err| unreachable!("fixture must serialize: {err}"));
        let panes = decode_and_sanitize_pane_list(&bytes).unwrap_or_else(|failure| {
            unreachable!("long/control metadata must sanitize: {failure}")
        });
        let pane = panes.first().unwrap_or_else(|| unreachable!());
        assert_eq!(pane.agent.as_deref(), Some("[31mclaude"));
        assert_eq!(pane.name, None);
        assert_eq!(
            pane.pane_label.as_ref().map(String::len),
            Some(MAX_PANE_LABEL_BYTES)
        );
        assert!(
            pane.pane_label
                .as_deref()
                .is_some_and(|v| v.starts_with("lbl-") && !v.chars().any(char::is_control))
        );
        assert_eq!(
            pane.cwd.as_ref().map(String::len),
            Some(MAX_PANE_PATH_BYTES)
        );
        assert_eq!(pane.foreground_cwd.as_deref(), Some("/tmp/ok"));
        assert_eq!(
            pane.terminal_title_stripped.as_ref().map(String::len),
            Some(MAX_PANE_TITLE_BYTES)
        );
        assert_eq!(pane.terminal_id.as_deref(), Some("term_9"));
    }

    #[test]
    fn pane_list_still_rejects_invalid_duplicate_or_oversized_identities() {
        for bad in [
            br#"{"result":{"type":"pane_list","panes":[{"pane_id":"bad-id","workspace_id":"w1","tab_id":"w1:t1"}]}}"#.as_slice(),
            br#"{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"--bad","tab_id":"w1:t1"}]}}"#.as_slice(),
            br#"{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"bad tab"}]}}"#.as_slice(),
            br#"{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"},{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1"}]}}"#.as_slice(),
            br#"{"result":{"type":"pane_list","panes":[{"pane_id":"w1:p1","workspace_id":"w1","tab_id":"w1:t1","agent_status":"sleeping"}]}}"#.as_slice(),
        ] {
            let err = decode_and_sanitize_pane_list(bad)
                .err()
                .unwrap_or_else(|| unreachable!("invalid pane list must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected);
        }
    }

    #[test]
    fn pane_handle_accepts_legacy_and_hc_addresses_and_rejects_unsafe_inputs() {
        for valid in ["w1:p1", "w12:pA", "t2p", "t1x", "t5", "abc123"] {
            assert!(pane_handle(valid), "{valid:?} must be accepted");
        }
        let oversized = "t".repeat(MAX_HANDLE_BYTES + 1);
        for invalid in [
            "",
            "bad-id",
            "--all",
            "..",
            "../t1",
            "aspen3/t2p",
            "t2 p",
            "t2p\n",
            "t2p\u{7}",
            "w1:t1",
            "w1:p",
            ":p1",
            oversized.as_str(),
        ] {
            assert!(!pane_handle(invalid), "{invalid:?} must be rejected");
        }
    }

    #[test]
    fn build_argv_omits_global_selectors_for_hc_backend() {
        use std::collections::BTreeMap;

        use crate::inventory::{HerdrEnvironment, INVENTORY_SCHEMA};

        let local = HerdrMachine {
            label: "desktop".to_owned(),
            herdr_machine: None,
            ssh_target: None,
            worktree_root: "/srv/wt".to_owned(),
            repositories: BTreeMap::new(),
            agents: Vec::new(),
        };
        let remote = HerdrMachine {
            label: "aspen3".to_owned(),
            herdr_machine: Some("aspen3".to_owned()),
            ssh_target: None,
            worktree_root: "/srv/wt".to_owned(),
            repositories: BTreeMap::new(),
            agents: Vec::new(),
        };
        let mut inv = HerdrInventory {
            schema: INVENTORY_SCHEMA.to_owned(),
            executable: PathBuf::from("/run/current-system/sw/bin/herdr"),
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
            machines: vec![local.clone(), remote.clone()],
        };

        assert_eq!(
            build_argv(&inv, &local, &["pane", "list"]),
            vec!["--session", "kiln", "pane", "list"]
        );
        assert_eq!(
            build_argv(&inv, &remote, &["pane", "list"]),
            vec!["--machine", "aspen3", "pane", "list"]
        );

        inv.executable = PathBuf::from("/run/current-system/sw/bin/hc");
        assert_eq!(
            build_argv(&inv, &local, &["ls", "--json"]),
            vec!["ls", "--json"]
        );
        assert_eq!(
            build_argv(&inv, &remote, &["get", "aspen3/t2p", "--json"]),
            vec!["get", "aspen3/t2p", "--json"]
        );
    }

    #[test]
    fn window_control_methods_reject_legacy_backend_and_invalid_inputs() {
        use std::collections::BTreeMap;

        use crate::inventory::{HerdrEnvironment, INVENTORY_SCHEMA};

        let local = HerdrMachine {
            label: "desktop".to_owned(),
            herdr_machine: None,
            ssh_target: None,
            worktree_root: "/srv/wt".to_owned(),
            repositories: BTreeMap::new(),
            agents: Vec::new(),
        };
        let legacy_inv = HerdrInventory {
            schema: INVENTORY_SCHEMA.to_owned(),
            executable: PathBuf::from("/run/current-system/sw/bin/herdr"),
            backend: Some(HerdrBackend::Herdr),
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
            machines: vec![local.clone()],
        };
        let legacy = HerdrClient::new(legacy_inv)
            .unwrap_or_else(|err| unreachable!("legacy inventory must build: {err}"));

        for failure in [
            legacy.send_window_text("desktop", "t2p", "hi"),
            legacy.send_window_keys("desktop", "t2p", &["ctrl+c".to_owned()]),
            legacy.interrupt_window("desktop", "t2p"),
        ] {
            let err = failure
                .err()
                .unwrap_or_else(|| unreachable!("legacy backend must reject hc window controls"));
            assert_eq!(err.class, FailureClass::Rejected);
        }

        let hc_inv = HerdrInventory {
            schema: INVENTORY_SCHEMA.to_owned(),
            executable: PathBuf::from("/run/current-system/sw/bin/hc"),
            backend: Some(HerdrBackend::Hc),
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
            machines: vec![local],
        };
        let hc = HerdrClient::new(hc_inv)
            .unwrap_or_else(|err| unreachable!("hc inventory must build: {err}"));

        for failure in [
            hc.send_window_text("desktop", "t2p", ""),
            hc.send_window_text("desktop", "t2p", "a\0b"),
            hc.send_window_text("desktop", "bad-id", "hello"),
            hc.send_window_keys("desktop", "t2p", &[]),
            hc.send_window_keys("desktop", "t2p", &["-c".to_owned()]),
            hc.interrupt_window("desktop", "../bad"),
            hc.interrupt_window("unknown", "t2p"),
        ] {
            let err = failure
                .err()
                .unwrap_or_else(|| unreachable!("invalid window control input must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected);
        }
    }

    #[test]
    fn client_worktree_hygiene_and_jj_and_dev_shell_fail_closed_before_spawning() {
        use std::collections::BTreeMap;

        use crate::inventory::{AgentSlots, HerdrEnvironment, INVENTORY_SCHEMA};

        let tmp_machine = HerdrMachine {
            label: "bad-tmp".to_owned(),
            herdr_machine: None,
            ssh_target: None,
            worktree_root: "/tmp/kiln-worktrees".to_owned(),
            repositories: BTreeMap::from([(
                "OnixResearch/kiln".to_owned(),
                "/home/brittonr/git/OnixResearch/kiln".to_owned(),
            )]),
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots: 1,
                args: Vec::new(),
            }],
        };
        let remote_machine = HerdrMachine {
            label: "aspen3".to_owned(),
            herdr_machine: Some("aspen3".to_owned()),
            ssh_target: Some("brittonr@aspen3".to_owned()),
            worktree_root: "/home/brittonr/.local/state/worktrees".to_owned(),
            repositories: BTreeMap::from([(
                "OnixResearch/kiln".to_owned(),
                "/home/brittonr/git/OnixResearch/kiln".to_owned(),
            )]),
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots: 1,
                args: Vec::new(),
            }],
        };
        let inv = HerdrInventory {
            schema: INVENTORY_SCHEMA.to_owned(),
            executable: PathBuf::from("/run/current-system/sw/bin/herdr"),
            backend: Some(HerdrBackend::Herdr),
            session: "kiln".to_owned(),
            environment: HerdrEnvironment {
                home: "/home/brittonr".to_owned(),
                path: "/bin".to_owned(),
                xdg_runtime_dir: None,
                xdg_config_home: None,
                ssh_auth_sock: None,
            },
            timeout_ms: 1_000,
            start_timeout_ms: 1_000,
            max_output_bytes: 4_096,
            machines: vec![tmp_machine, remote_machine],
        };
        let client =
            HerdrClient::new(inv).unwrap_or_else(|err| unreachable!("inventory must build: {err}"));

        // /tmp worktree_root is rejected before spawning for jj workspace provisioning.
        let jj_tmp_err = client
            .provision_jj_workspace(
                "bad-tmp",
                "OnixResearch/kiln",
                "fix-6",
                None,
                Path::new("/run/current-system/sw/bin/jj"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("jj workspace under /tmp must be rejected"));
        assert_eq!(jj_tmp_err.class, FailureClass::Rejected);

        // Remote machine refused for local jj workspace provisioning/forgetting.
        let jj_remote_err = client
            .provision_jj_workspace(
                "aspen3",
                "OnixResearch/kiln",
                "fix-6",
                None,
                Path::new("/run/current-system/sw/bin/jj"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("remote jj workspace must be rejected"));
        assert_eq!(jj_remote_err.class, FailureClass::Rejected);

        let jj_forget_remote_err = client
            .forget_jj_workspace(
                "aspen3",
                "OnixResearch/kiln",
                "fix-6",
                Path::new("/run/current-system/sw/bin/jj"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("remote jj forget must be rejected"));
        assert_eq!(jj_forget_remote_err.class, FailureClass::Rejected);

        // Relative jj binary path refused before spawning.
        let jj_rel_err = client
            .forget_jj_workspace("bad-tmp", "OnixResearch/kiln", "fix-6", Path::new("jj"))
            .err()
            .unwrap_or_else(|| unreachable!("relative jj binary must be rejected"));
        assert_eq!(jj_rel_err.class, FailureClass::Rejected);

        // Legacy herdr backend refuses dev-shell launch wrapping before external effects.
        let dev_shell = DevShellConfig::new();
        let legacy_dev_err = client
            .start_agent_with_dev_shell(
                "bad-tmp",
                "w1:p1",
                "kiln-0123456789ab",
                AgentKind::Omp,
                Some(&dev_shell),
            )
            .err()
            .unwrap_or_else(|| unreachable!("legacy backend must reject dev-shell wrapping"));
        assert_eq!(legacy_dev_err.class, FailureClass::Rejected);

        // BranchFS local client operations fail closed on remote machines, relative executables,
        // or unsafe layouts before spawning any child process.
        let valid_layout = crate::worktree::canonical_branchfs_layout(
            "/home/brittonr",
            "onixresearch/kiln",
            "kiln-0123456789ab",
        )
        .unwrap_or_else(|err| unreachable!("canonical branchfs layout must build: {err}"));

        let remote_abort_err = client
            .abort_branchfs_workspace(
                "aspen3",
                &valid_layout,
                "kiln-0123456789ab",
                Path::new("/run/current-system/sw/bin/kiln-branchfs-fuse"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("remote branchfs abort must be rejected"));
        assert_eq!(remote_abort_err.class, FailureClass::Rejected);

        let rel_export_err = client
            .export_branchfs_delta(
                "bad-tmp",
                &valid_layout,
                "kiln-0123456789ab",
                Some("main"),
                None,
                Path::new("kiln-branchfs-fuse"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("relative branchfs executable must be rejected"));
        assert_eq!(rel_export_err.class, FailureClass::Rejected);

        let empty_compose_err = client
            .compose_branchfs_staging(
                "bad-tmp",
                &valid_layout,
                "staging-1",
                &[],
                None,
                Path::new("/run/current-system/sw/bin/kiln-branchfs-fuse"),
            )
            .err()
            .unwrap_or_else(|| unreachable!("empty compose changes must be rejected"));
        assert_eq!(empty_compose_err.class, FailureClass::Rejected);
    }
}
