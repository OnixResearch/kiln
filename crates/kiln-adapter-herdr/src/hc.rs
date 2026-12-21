//! Pure Herdr Core (`hc`) argument builders, address routing, and JSON decoders.
//!
//! No I/O, processes, clocks, or network calls live here. [`crate::client::HerdrClient`]
//! owns child execution and calls into this module to construct exact `hc` argv
//! lists and decode/sanitize bounded JSON responses.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::client::{
    AgentObservation, AgentStatus, FailureClass, HerdrAgent, HerdrFailure, HerdrPane,
    MAX_LISTED_AGENTS, MAX_LISTED_PANES, MAX_PANE_CELLS, PaneSize, bounded, codes, pane_handle,
    sanitize_pane,
};
use crate::inventory::{AgentKind, HerdrMachine};
use crate::worktree::{DevShellConfig, wrap_dev_shell_command};

/// Default workspace handle when an `hc` terminal has no `where` label.
pub const HC_DEFAULT_WORKSPACE_ID: &str = "hc";
/// Default tab suffix when an `hc` terminal has no secondary `where` segment.
pub const HC_DEFAULT_TAB_SUFFIX: &str = "t1";
/// Maximum byte length for one sanitized workspace or tab slug (`31 + 1 + 31 = 63 <= 64`).
pub const HC_MAX_SLUG_BYTES: usize = 31;
/// Terminal lifecycle state string for live `hc` terminals.
pub const HC_LIVE_STATE: &str = "live";
/// Machine state string for connected remote `hc` machines.
pub const HC_CONNECTED_STATE: &str = "connected";
/// Maximum payload bytes sent to a window via `hc send`.
pub const MAX_WINDOW_TEXT_BYTES: usize = 8 * 1_024;
/// Maximum key tokens sent in one `hc keys` call.
pub const MAX_WINDOW_KEYS: usize = 32;
/// Maximum byte length of a single key token sent via `hc keys`.
pub const MAX_WINDOW_KEY_BYTES: usize = 64;

/// Resolve the full `hc` terminal address for one target on `machine`.
///
/// Local machines (`herdr_machine: None`) address targets directly (`"t2p"`);
/// remote machines (`herdr_machine: Some("aspen3")`) prefix `"aspen3/t2p"`.
#[must_use]
pub fn hc_address(machine: &HerdrMachine, target: &str) -> String {
    match &machine.herdr_machine {
        Some(alias) => format!("{alias}/{target}"),
        None => target.to_owned(),
    }
}

/// Build `hc ls --json` arguments.
#[must_use]
pub fn hc_ls_args() -> Vec<String> {
    vec!["ls".to_owned(), "--json".to_owned()]
}

fn hc_target_arg(
    subcommand: &str,
    machine: &HerdrMachine,
    target: &str,
    trailing: &str,
) -> Vec<String> {
    vec![
        subcommand.to_owned(),
        hc_address(machine, target),
        trailing.to_owned(),
    ]
}

fn hc_machine_args(prefix: &[&str], machine: &HerdrMachine, tail: &[&str]) -> Vec<String> {
    let mut args: Vec<String> = prefix.iter().map(|s| (*s).to_owned()).collect();
    if let Some(alias) = &machine.herdr_machine {
        args.push("--on".to_owned());
        args.push(alias.clone());
    }
    args.extend(tail.iter().map(|s| (*s).to_owned()));
    args
}

fn hc_run_prefix(machine: &HerdrMachine, cwd: &str, name: &str) -> Vec<String> {
    hc_machine_args(
        &["run", "--bg"],
        machine,
        &["--cwd", cwd, "--name", name, "--"],
    )
}

/// Build `hc get <addr> --json` arguments.
#[must_use]
pub fn hc_get_args(machine: &HerdrMachine, target: &str) -> Vec<String> {
    hc_target_arg("get", machine, target, "--json")
}

/// Build `hc read <addr> --lines <N> --json` arguments.
#[must_use]
pub fn hc_read_args(machine: &HerdrMachine, target: &str, lines: u32) -> Vec<String> {
    vec![
        "read".to_owned(),
        hc_address(machine, target),
        "--lines".to_owned(),
        lines.to_string(),
        "--json".to_owned(),
    ]
}

/// Build `hc run --bg [--on <alias>] --cwd <path> --name <agent_name> -- <cmd> <args...>` arguments.
#[must_use]
pub fn hc_run_args(
    machine: &HerdrMachine,
    cwd: &str,
    name: &str,
    kind: AgentKind,
    extra_args: &[String],
) -> Vec<String> {
    let mut args = hc_run_prefix(machine, cwd, name);
    args.push(kind.as_str().to_owned());
    args.extend(extra_args.iter().cloned());
    args
}

/// Validate one `(key, value)` environment variable pair passed into a booted agent.
///
/// # Errors
/// Returns `FailureClass::Rejected` if the key is not a valid ASCII identifier
/// or the value contains NUL/control characters or exceeds bounds.
pub fn validate_agent_env_entry(key: &str, value: &str) -> Result<(), HerdrFailure> {
    const MAX_ENV_KEY_BYTES: usize = 128;
    const MAX_ENV_VALUE_BYTES: usize = 1_024;
    let valid_key = !key.is_empty()
        && key.len() <= MAX_ENV_KEY_BYTES
        && key
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
    if !valid_key {
        return Err(HerdrFailure::rejected("agent environment key is invalid"));
    }
    if value.len() > MAX_ENV_VALUE_BYTES || value.chars().any(char::is_control) {
        return Err(HerdrFailure::rejected("agent environment value is invalid"));
    }
    Ok(())
}

/// Build `hc run --bg [--on <alias>] --cwd <path> --name <agent_name> -- [env K=V ...] <cmd> <args...>`
/// arguments. When `extra_env` is empty, returns the exact same argv as [`hc_run_args`].
///
/// # Errors
/// Returns `FailureClass::Rejected` when any environment key or value fails validation.
pub fn hc_run_args_with_env(
    machine: &HerdrMachine,
    cwd: &str,
    name: &str,
    kind: AgentKind,
    extra_args: &[String],
    extra_env: &[(String, String)],
) -> Result<Vec<String>, HerdrFailure> {
    if extra_env.is_empty() {
        return Ok(hc_run_args(machine, cwd, name, kind, extra_args));
    }
    let mut args = hc_run_prefix(machine, cwd, name);
    args.push("env".to_owned());
    for (key, value) in extra_env {
        validate_agent_env_entry(key, value)?;
        args.push(format!("{key}={value}"));
    }
    args.push(kind.as_str().to_owned());
    args.extend(extra_args.iter().cloned());
    Ok(args)
}

/// Build `hc run --bg [--on <alias>] --cwd <path> --name <agent_name> -- <cmd> <args...>` arguments,
/// optionally wrapping the launched command in a hermetic `nix develop --command ...` dev shell.
///
/// When `dev_shell` is `None`, returns the exact same argv as [`hc_run_args`].
///
/// # Errors
/// Returns `FailureClass::Rejected` when `dev_shell` or any argument fails validation.
pub fn hc_run_args_with_dev_shell(
    machine: &HerdrMachine,
    cwd: &str,
    name: &str,
    kind: AgentKind,
    extra_args: &[String],
    dev_shell: Option<&DevShellConfig>,
) -> Result<Vec<String>, HerdrFailure> {
    let mut inner = Vec::with_capacity(1usize.saturating_add(extra_args.len()));
    inner.push(kind.as_str().to_owned());
    inner.extend(extra_args.iter().cloned());
    let wrapped = wrap_dev_shell_command(dev_shell, &inner)?;
    let mut args = hc_run_prefix(machine, cwd, name);
    args.extend(wrapped);
    Ok(args)
}

/// Build `hc send <addr> <text>` arguments.
#[must_use]
pub fn hc_send_args(machine: &HerdrMachine, target: &str, text: &str) -> Vec<String> {
    hc_target_arg("send", machine, target, text)
}

/// Build `hc keys <addr> <keys...>` arguments.
#[must_use]
pub fn hc_keys_args(machine: &HerdrMachine, target: &str, keys: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(2 + keys.len());
    args.push("keys".to_owned());
    args.push(hc_address(machine, target));
    args.extend(keys.iter().cloned());
    args
}

/// Validate interactive text bound for `hc send`: non-empty, `<= MAX_WINDOW_TEXT_BYTES`, no NUL.
///
/// # Errors
/// Returns `FailureClass::Rejected` when the text is empty, oversized, or contains NUL.
pub fn validate_window_text(text: &str) -> Result<(), HerdrFailure> {
    if text.is_empty() || text.len() > MAX_WINDOW_TEXT_BYTES || text.contains('\0') {
        return Err(HerdrFailure::rejected(
            "window text is empty, oversized, or contains NUL",
        ));
    }
    Ok(())
}

/// Validate key tokens for `hc keys`: 1..=`MAX_WINDOW_KEYS` non-empty ASCII graphic tokens
/// without control characters, whitespace, or a leading `-`.
///
/// # Errors
/// Returns `FailureClass::Rejected` when the list or any token is invalid.
pub fn validate_window_keys(keys: &[String]) -> Result<(), HerdrFailure> {
    if keys.is_empty() || keys.len() > MAX_WINDOW_KEYS {
        return Err(HerdrFailure::rejected(
            "window key list must contain between 1 and 32 tokens",
        ));
    }
    for key in keys {
        if key.is_empty()
            || key.len() > MAX_WINDOW_KEY_BYTES
            || key.starts_with('-')
            || !key.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(HerdrFailure::rejected(
                "window key token must be non-empty ASCII without controls or leading '-'",
            ));
        }
    }
    Ok(())
}

/// Build `hc interrupt <addr>` arguments.
#[must_use]
pub fn hc_interrupt_args(machine: &HerdrMachine, target: &str) -> Vec<String> {
    vec!["interrupt".to_owned(), hc_address(machine, target)]
}

/// Build `hc kill <addr>` arguments.
#[must_use]
pub fn hc_kill_args(machine: &HerdrMachine, target: &str) -> Vec<String> {
    vec!["kill".to_owned(), hc_address(machine, target)]
}

/// Build `hc exec [--on <alias>] -- git -C <checkout> worktree list --porcelain` arguments.
#[must_use]
pub fn hc_worktree_list_args(machine: &HerdrMachine, checkout: &str) -> Vec<String> {
    hc_machine_args(
        &["exec"],
        machine,
        &[
            "--",
            "git",
            "-C",
            checkout,
            "worktree",
            "list",
            "--porcelain",
        ],
    )
}

/// Build `hc exec [--on <alias>] -- git -C <checkout> worktree add -B <branch> <path> <base>` arguments.
#[must_use]
pub fn hc_worktree_add_args(
    machine: &HerdrMachine,
    checkout: &str,
    branch: &str,
    path: &str,
    base: &str,
) -> Vec<String> {
    hc_machine_args(
        &["exec"],
        machine,
        &[
            "--", "git", "-C", checkout, "worktree", "add", "-B", branch, path, base,
        ],
    )
}

/// Build `hc exec [--on <alias>] -- git -C <checkout> worktree remove --force --force <path>` arguments.
#[must_use]
pub fn hc_worktree_remove_args(machine: &HerdrMachine, checkout: &str, path: &str) -> Vec<String> {
    hc_machine_args(
        &["exec"],
        machine,
        &[
            "--", "git", "-C", checkout, "worktree", "remove", "--force", "--force", path,
        ],
    )
}

/// Parse `git worktree list --porcelain` output into bounded [`WorktreeEntry`] records.
///
/// # Errors
/// Returns `FailureClass::Rejected` if the parsed worktree count exceeds `max_entries`.
pub(crate) fn parse_git_worktree_porcelain(
    stdout: &[u8],
    max_entries: usize,
) -> Result<Vec<crate::client::WorktreeEntry>, HerdrFailure> {
    let text = String::from_utf8_lossy(stdout);
    let mut entries = Vec::new();
    let mut current_path: Option<String> = None;
    let mut current_branch: Option<String> = None;

    let flush = |entries: &mut Vec<crate::client::WorktreeEntry>,
                 path: &mut Option<String>,
                 branch: &mut Option<String>|
     -> Result<(), HerdrFailure> {
        if let Some(worktree_path) = path.take() {
            if entries.len() >= max_entries {
                return Err(HerdrFailure::rejected(
                    "herdr worktree list exceeds its bound",
                ));
            }
            entries.push(crate::client::WorktreeEntry {
                path: worktree_path,
                branch: branch.take(),
                open_workspace_id: None,
            });
        } else {
            *branch = None;
        }
        Ok(())
    };

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut entries, &mut current_path, &mut current_branch)?;
            continue;
        }
        if let Some(path) = trimmed.strip_prefix("worktree ") {
            flush(&mut entries, &mut current_path, &mut current_branch)?;
            current_path = Some(path.to_owned());
        } else if let Some(ref_name) = trimmed.strip_prefix("branch ") {
            let stripped = ref_name.strip_prefix("refs/heads/").unwrap_or(ref_name);
            current_branch = Some(stripped.to_owned());
        }
    }
    flush(&mut entries, &mut current_path, &mut current_branch)?;
    Ok(entries)
}

#[derive(Debug, Deserialize)]
struct HcLsResponse {
    #[serde(default)]
    machines: Vec<HcMachineEntry>,
    terminals: Vec<HcLsTerminal>,
}

#[derive(Debug, Deserialize)]
struct HcMachineEntry {
    name: String,
    state: String,
}

#[derive(Debug, Deserialize)]
struct HcLsTerminal {
    address: String,
    #[serde(default)]
    agent: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    state: String,
    #[serde(default)]
    status: Option<HcStatusField>,
    #[serde(default)]
    turn: Option<u64>,
    #[serde(default, rename = "where")]
    where_label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(untagged)]
pub(crate) enum HcStatusField {
    Text(String),
    Object(HcStatusObject),
}

impl HcStatusField {
    pub(crate) fn state_str(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text.as_str()),
            Self::Object(obj) => obj.state.as_deref(),
        }
    }

    const fn object(&self) -> Option<&HcStatusObject> {
        match self {
            Self::Text(_) => None,
            Self::Object(obj) => Some(obj),
        }
    }

    pub(crate) fn app_str(&self) -> Option<&str> {
        self.object().and_then(|obj| obj.app.as_deref())
    }

    pub(crate) fn kind_str(&self) -> Option<&str> {
        self.object().and_then(|obj| obj.kind.as_deref())
    }

    pub(crate) fn msg_str(&self) -> Option<&str> {
        self.object().and_then(|obj| obj.msg.as_deref())
    }

    pub(crate) fn progress_pct(&self) -> Option<u8> {
        self.object()
            .and_then(|obj| obj.progress.map(|p| p.min(100)))
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct HcStatusObject {
    #[serde(default)]
    pub(crate) app: Option<String>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) kind: Option<String>,
    #[serde(default)]
    pub(crate) msg: Option<String>,
    #[serde(default)]
    pub(crate) progress: Option<u8>,
}

/// Decoded payload of `hc get <addr> --json`.
#[derive(Debug, Deserialize)]
pub(crate) struct HcGetResponse {
    #[serde(default)]
    pub(crate) address: Option<String>,
    #[serde(default)]
    pub(crate) cols: Option<u32>,
    #[serde(default)]
    pub(crate) rows: Option<u32>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
    #[serde(default)]
    pub(crate) foreground: Option<HcForeground>,
    #[serde(default)]
    pub(crate) labels: BTreeMap<String, String>,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) parent: Option<String>,
    #[serde(default)]
    pub(crate) reported: Option<bool>,
    #[serde(default)]
    pub(crate) state: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<HcStatusField>,
    #[serde(default)]
    pub(crate) status_ms: Option<u64>,
    #[serde(default)]
    pub(crate) title: Option<String>,
    #[serde(default)]
    pub(crate) turn: Option<u64>,
}

/// Foreground process metadata inside `hc get <addr> --json`.
#[derive(Debug, Deserialize)]
pub(crate) struct HcForeground {
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
struct HcReadResponse {
    text: String,
}

#[derive(Debug, Deserialize)]
struct HcRunJsonResponse {
    address: String,
    #[serde(default)]
    status: Option<HcStatusField>,
    #[serde(default, rename = "where")]
    where_label: Option<String>,
}

/// Parse an `hc` status string into [`AgentStatus`].
#[must_use]
pub fn parse_hc_status(raw: &str) -> AgentStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "idle" => AgentStatus::Idle,
        "working" => AgentStatus::Working,
        "blocked" => AgentStatus::Blocked,
        "done" => AgentStatus::Done,
        _ => AgentStatus::Unknown,
    }
}

/// Match an `hc` terminal address to `machine`, returning the local terminal ID.
///
/// - When `machine.herdr_machine` is `None` (local host), matches addresses
///   without `/` and returns the address unchanged.
/// - When `machine.herdr_machine` is `Some(alias)`, matches addresses beginning
///   with `"{alias}/"` and returns the stripped suffix.
#[must_use]
pub fn match_terminal_to_machine<'a>(address: &'a str, machine: &HerdrMachine) -> Option<&'a str> {
    match &machine.herdr_machine {
        None => (!address.contains('/')).then_some(address),
        Some(alias) => address
            .strip_prefix(alias.as_str())
            .and_then(|rest| rest.strip_prefix('/')),
    }
}

fn filter_ls_terminals(
    stdout: &[u8],
    machine: &HerdrMachine,
) -> Result<Vec<(String, HcLsTerminal)>, HerdrFailure> {
    let response: HcLsResponse = serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("hc ls response is malformed"))?;

    if let Some(alias) = &machine.herdr_machine
        && let Some(entry) = response.machines.iter().find(|entry| entry.name == *alias)
        && entry.state != HC_CONNECTED_STATE
    {
        return Err(HerdrFailure {
            class: FailureClass::Unavailable,
            code: None,
            detail: format!("hc machine {} is {}", bounded(alias), bounded(&entry.state)),
        });
    }

    let matched: Vec<(String, HcLsTerminal)> = response
        .terminals
        .into_iter()
        .filter(|term| term.state == HC_LIVE_STATE)
        .filter_map(|term| {
            let local_id = match_terminal_to_machine(&term.address, machine)?.to_owned();
            Some((local_id, term))
        })
        .collect();

    if let Some(alias) = &machine.herdr_machine
        && !response.machines.is_empty()
        && !response.machines.iter().any(|entry| entry.name == *alias)
        && matched.is_empty()
    {
        return Err(HerdrFailure {
            class: FailureClass::Unavailable,
            code: None,
            detail: format!("hc machine {} is not connected", bounded(alias)),
        });
    }

    Ok(matched)
}

/// Decode `hc ls --json` into sanitized [`HerdrPane`] entries for `machine`.
///
/// # Errors
/// Returns `Unavailable` when a remote machine alias is reported disconnected
/// or absent from a populated `machines` list, or `Rejected` when JSON is
/// malformed, oversized, or carries invalid/duplicate terminal addresses.
pub fn decode_hc_pane_list(
    stdout: &[u8],
    machine: &HerdrMachine,
) -> Result<Vec<HerdrPane>, HerdrFailure> {
    let matched = filter_ls_terminals(stdout, machine)?;
    if matched.len() > MAX_LISTED_PANES {
        return Err(HerdrFailure::rejected("hc pane list exceeds its bound"));
    }
    let mut seen = BTreeSet::new();
    let mut panes = Vec::with_capacity(matched.len());
    for (local_id, term) in matched {
        if !pane_handle(&local_id) || !seen.insert(local_id.clone()) {
            return Err(HerdrFailure::rejected(
                "hc pane list has invalid or duplicate identities",
            ));
        }
        let (workspace_id, tab_id) = derive_workspace_and_tab(term.where_label.as_deref());
        let agent = term.agent.or_else(|| {
            term.status
                .as_ref()
                .and_then(HcStatusField::app_str)
                .map(str::to_owned)
        });
        let agent_status = term
            .status
            .as_ref()
            .and_then(HcStatusField::state_str)
            .map(parse_hc_status);
        let stripped_title = term
            .where_label
            .clone()
            .or_else(|| term.name.clone())
            .or_else(|| agent.clone());
        let mut pane = HerdrPane {
            pane_id: local_id,
            workspace_id,
            tab_id,
            agent_status,
            agent,
            name: term.name,
            pane_label: term.where_label,
            cwd: term.cwd.clone(),
            foreground_cwd: term.cwd,
            focused: None,
            seen: None,
            terminal_title: None,
            terminal_title_stripped: stripped_title,
            scroll: None,
            revision: None,
            terminal_id: Some(term.address),
            status_kind: term
                .status
                .as_ref()
                .and_then(HcStatusField::kind_str)
                .map(str::to_owned),
            status_msg: term
                .status
                .as_ref()
                .and_then(HcStatusField::msg_str)
                .map(str::to_owned),
            status_progress: term.status.as_ref().and_then(HcStatusField::progress_pct),
            status_ms: None,
            turn: term.turn,
            unseen_turns: None,
            foreground_cmd: None,
            parent_pane_id: None,
            osc7501_reported: None,
        };
        sanitize_pane(&mut pane);
        pane.terminal_title = None;
        panes.push(pane);
    }
    Ok(panes)
}

/// Decode `hc ls --json` into [`HerdrAgent`] entries for `machine`.
///
/// # Errors
/// Returns `Unavailable` for a disconnected remote alias or `Rejected` for
/// malformed/oversized/duplicate responses.
pub fn decode_hc_agent_list(
    stdout: &[u8],
    machine: &HerdrMachine,
) -> Result<Vec<HerdrAgent>, HerdrFailure> {
    let matched = filter_ls_terminals(stdout, machine)?;
    if matched.len() > MAX_LISTED_AGENTS {
        return Err(HerdrFailure::rejected("hc agent list exceeds its bound"));
    }
    let mut seen = BTreeSet::new();
    let mut agents = Vec::with_capacity(matched.len());
    for (local_id, term) in matched {
        if !pane_handle(&local_id) || !seen.insert(local_id.clone()) {
            return Err(HerdrFailure::rejected(
                "hc agent list has invalid or duplicate identities",
            ));
        }
        let (workspace_id, _) = derive_workspace_and_tab(term.where_label.as_deref());
        let kind = term.agent.or_else(|| {
            term.status
                .as_ref()
                .and_then(HcStatusField::app_str)
                .map(str::to_owned)
        });
        let status = term
            .status
            .as_ref()
            .and_then(HcStatusField::state_str)
            .map_or(AgentStatus::Unknown, parse_hc_status);
        agents.push(HerdrAgent {
            name: term.name,
            kind,
            status,
            pane_id: local_id,
            workspace_id,
        });
    }
    Ok(agents)
}

/// Decode `hc get <addr> --json`.
///
/// # Errors
/// Returns `Rejected` when stdout is not a valid `hc get` JSON object.
pub(crate) fn decode_hc_get(stdout: &[u8]) -> Result<HcGetResponse, HerdrFailure> {
    serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("hc get response is malformed"))
}

/// Extract a bounded [`PaneSize`] from `hc get` `cols` / `rows`.
#[must_use]
pub(crate) fn hc_pane_size(detail: &HcGetResponse) -> Option<PaneSize> {
    let side = |cells: u32| {
        u16::try_from(cells)
            .ok()
            .filter(|cells| (1..=MAX_PANE_CELLS).contains(cells))
    };
    Some(PaneSize {
        columns: side(detail.cols?)?,
        rows: side(detail.rows?)?,
    })
}

/// Enrich an observed [`HerdrPane`] with metadata from `hc get <addr> --json`
/// and return its bounded cell size. Never populates raw `terminal_title`.
pub(crate) fn enrich_pane_from_hc_get(
    pane: &mut HerdrPane,
    detail: &HcGetResponse,
) -> Option<PaneSize> {
    if let Some(turn) = detail.turn {
        pane.turn = Some(turn);
    }
    if let Some(raw_seen) = detail.labels.get("herdr.seen") {
        let trimmed = raw_seen.trim();
        if trimmed == "true" {
            pane.seen = Some(true);
        } else if trimmed == "false" {
            pane.seen = Some(false);
        } else if let Ok(seen_turn) = trimmed.parse::<u64>() {
            if let Some(turn) = detail.turn.or(pane.turn) {
                pane.seen = Some(seen_turn >= turn);
                pane.unseen_turns = Some(turn.saturating_sub(seen_turn));
            } else {
                pane.seen = Some(seen_turn > 0);
            }
        }
    }
    if let Some(status_ms) = detail.status_ms {
        pane.status_ms = Some(status_ms);
    }
    if let Some(kind) = detail.status.as_ref().and_then(HcStatusField::kind_str) {
        pane.status_kind = Some(kind.to_owned());
    }
    if let Some(msg) = detail.status.as_ref().and_then(HcStatusField::msg_str) {
        pane.status_msg = Some(msg.to_owned());
    }
    if let Some(progress) = detail.status.as_ref().and_then(HcStatusField::progress_pct) {
        pane.status_progress = Some(progress);
    }
    if let Some(fg_name) = detail.foreground.as_ref().and_then(|fg| fg.name.as_ref()) {
        pane.foreground_cmd = Some(fg_name.clone());
    }
    if let Some(parent) = detail.parent.as_ref() {
        pane.parent_pane_id = Some(parent.clone());
    }
    if let Some(reported) = detail.reported {
        pane.osc7501_reported = Some(reported);
    }
    if let Some(cwd) = detail.cwd.as_ref() {
        pane.cwd = Some(cwd.clone());
    }
    if let Some(fg_cwd) = detail.foreground.as_ref().and_then(|fg| fg.cwd.as_ref()) {
        pane.foreground_cwd = Some(fg_cwd.clone());
    } else if pane.foreground_cwd.is_none()
        && let Some(cwd) = detail.cwd.as_ref()
    {
        pane.foreground_cwd = Some(cwd.clone());
    }
    if let Some(app) = detail.status.as_ref().and_then(HcStatusField::app_str) {
        pane.agent = Some(app.to_owned());
    } else if pane.agent.is_none()
        && let Some(fg_name) = detail.foreground.as_ref().and_then(|fg| fg.name.as_ref())
    {
        pane.agent = Some(fg_name.clone());
    }
    if let Some(state) = detail.status.as_ref().and_then(HcStatusField::state_str) {
        pane.agent_status = Some(parse_hc_status(state));
    }
    if let Some(name) = detail.name.as_ref() {
        pane.name = Some(name.clone());
    }
    if let Some(where_label) = detail.labels.get("where") {
        pane.pane_label = Some(where_label.clone());
    }
    if let Some(raw_title) = detail.title.as_deref() {
        let stripped = strip_ansi_sequences(raw_title);
        if !stripped.trim().is_empty() {
            pane.terminal_title_stripped = Some(stripped);
        }
    }
    if let Some(addr) = detail.address.as_ref() {
        pane.terminal_id = Some(addr.clone());
    }
    pane.terminal_title = None;
    sanitize_pane(pane);
    pane.terminal_title = None;
    hc_pane_size(detail)
}

/// Convert `hc get` into [`AgentObservation`] for [`crate::client::HerdrClient::status`].
#[must_use]
pub(crate) fn observation_from_hc_get(detail: &HcGetResponse) -> AgentObservation {
    if detail.state.as_deref() != Some(HC_LIVE_STATE) {
        return AgentObservation::Gone;
    }
    let kind = detail
        .status
        .as_ref()
        .and_then(HcStatusField::app_str)
        .or_else(|| detail.foreground.as_ref().and_then(|fg| fg.name.as_deref()));
    if kind.is_none() {
        return AgentObservation::Gone;
    }
    let status = detail
        .status
        .as_ref()
        .and_then(HcStatusField::state_str)
        .map_or(AgentStatus::Unknown, parse_hc_status);
    AgentObservation::Status(status)
}

/// Convert `hc get` into [`HerdrAgent`] for start reconciliation.
pub(crate) fn agent_from_hc_get(
    detail: &HcGetResponse,
    machine: &HerdrMachine,
    expected_name: &str,
) -> Result<HerdrAgent, HerdrFailure> {
    if detail.state.as_deref() != Some(HC_LIVE_STATE) {
        return Err(HerdrFailure {
            class: FailureClass::Rejected,
            code: Some(codes::AGENT_NOT_FOUND.to_owned()),
            detail: "hc terminal is not live".to_owned(),
        });
    }
    let address = detail
        .address
        .as_deref()
        .ok_or_else(|| HerdrFailure::rejected("hc get response is missing address"))?;
    let local_id = match_terminal_to_machine(address, machine)
        .filter(|id| pane_handle(id))
        .ok_or_else(|| HerdrFailure::rejected("hc get returned an address for another machine"))?;
    if detail.name.as_deref() != Some(expected_name) {
        return Err(HerdrFailure::rejected(
            "hc returned an agent other than the one requested",
        ));
    }
    let kind = detail
        .status
        .as_ref()
        .and_then(HcStatusField::app_str)
        .or_else(|| detail.foreground.as_ref().and_then(|fg| fg.name.as_deref()))
        .map(str::to_owned);
    let status = detail
        .status
        .as_ref()
        .and_then(HcStatusField::state_str)
        .map_or(AgentStatus::Unknown, parse_hc_status);
    let (workspace_id, _) =
        derive_workspace_and_tab(detail.labels.get("where").map(String::as_str));
    Ok(HerdrAgent {
        name: detail.name.clone(),
        kind,
        status,
        pane_id: local_id.to_owned(),
        workspace_id,
    })
}

/// Decode `hc read <addr> --lines <N> --json` into terminal text.
///
/// # Errors
/// Returns `Rejected` when stdout is not a valid `hc read` JSON object.
pub fn decode_hc_read(stdout: &[u8]) -> Result<String, HerdrFailure> {
    let response: HcReadResponse = serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("hc read response is malformed"))?;
    Ok(response.text)
}

/// Decode `hc run --bg ...` stdout (JSON or plain address line) into [`HerdrAgent`].
///
/// # Errors
/// Returns `Unknown` if stdout carries a malformed address or an address
/// belonging to another machine (because the mutation may have started a terminal).
pub(crate) fn decode_hc_run_output(
    stdout: &[u8],
    machine: &HerdrMachine,
    name: &str,
    kind: AgentKind,
    fallback_pane: &str,
) -> Result<HerdrAgent, HerdrFailure> {
    let text = String::from_utf8_lossy(stdout);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        let pane_id = if pane_handle(fallback_pane) {
            fallback_pane.to_owned()
        } else {
            name.to_owned()
        };
        return Ok(HerdrAgent {
            name: Some(name.to_owned()),
            kind: Some(kind.as_str().to_owned()),
            status: AgentStatus::Working,
            pane_id,
            workspace_id: HC_DEFAULT_WORKSPACE_ID.to_owned(),
        });
    }
    if trimmed.starts_with('{') {
        let parsed: HcRunJsonResponse =
            serde_json::from_str(trimmed).map_err(|_| HerdrFailure {
                class: FailureClass::Unknown,
                code: None,
                detail: "hc run response is malformed".to_owned(),
            })?;
        let local_id = resolve_run_local_address(&parsed.address, machine)?;
        let status = parsed
            .status
            .as_ref()
            .and_then(HcStatusField::state_str)
            .map_or(AgentStatus::Working, parse_hc_status);
        let (workspace_id, _) = derive_workspace_and_tab(parsed.where_label.as_deref());
        return Ok(HerdrAgent {
            name: Some(name.to_owned()),
            kind: Some(kind.as_str().to_owned()),
            status,
            pane_id: local_id,
            workspace_id,
        });
    }
    let first_token = trimmed
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .unwrap_or_default();
    let local_id = resolve_run_local_address(first_token, machine)?;
    Ok(HerdrAgent {
        name: Some(name.to_owned()),
        kind: Some(kind.as_str().to_owned()),
        status: AgentStatus::Working,
        pane_id: local_id,
        workspace_id: HC_DEFAULT_WORKSPACE_ID.to_owned(),
    })
}

fn resolve_run_local_address(
    raw_address: &str,
    machine: &HerdrMachine,
) -> Result<String, HerdrFailure> {
    let local_id = match_terminal_to_machine(raw_address, machine)
        .or_else(|| (!raw_address.contains('/')).then_some(raw_address))
        .filter(|id| pane_handle(id))
        .ok_or_else(|| HerdrFailure {
            class: FailureClass::Unknown,
            code: None,
            detail: "hc run returned an invalid or mismatched terminal address".to_owned(),
        })?;
    Ok(local_id.to_owned())
}

/// Derive valid `(workspace_id, tab_id)` handles from an optional `hc` `where` label.
///
/// Always returns handles that satisfy `handle(...)` (ASCII alphanumeric/`_`/`-`/`:`,
/// non-empty, not leading with `-`, bounded to `<= 64` bytes). Falls back to
/// `("hc", "hc:t1")`.
#[must_use]
pub fn derive_workspace_and_tab(where_label: Option<&str>) -> (String, String) {
    let Some(raw) = where_label else {
        return (
            HC_DEFAULT_WORKSPACE_ID.to_owned(),
            format!("{HC_DEFAULT_WORKSPACE_ID}:{HC_DEFAULT_TAB_SUFFIX}"),
        );
    };
    let mut segments = raw.split('/').filter_map(sanitize_handle_slug);
    let Some(workspace) = segments.next() else {
        return (
            HC_DEFAULT_WORKSPACE_ID.to_owned(),
            format!("{HC_DEFAULT_WORKSPACE_ID}:{HC_DEFAULT_TAB_SUFFIX}"),
        );
    };
    let tab = match segments.next() {
        Some(tab_slug) => format!("{workspace}:{tab_slug}"),
        None => format!("{workspace}:{HC_DEFAULT_TAB_SUFFIX}"),
    };
    (workspace, tab)
}

fn sanitize_handle_slug(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len().min(HC_MAX_SLUG_BYTES));
    let mut last_dash = false;
    for ch in raw.chars() {
        if out.len() >= HC_MAX_SLUG_BYTES {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            last_dash = false;
        } else if (ch == '-' || ch == '.' || ch.is_ascii_whitespace())
            && !out.is_empty()
            && !last_dash
        {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() || trimmed.starts_with('-') {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

/// Strip ANSI CSI (`ESC [ ...`) and OSC (`ESC ] ... BEL/ST`) sequences from a title.
#[must_use]
pub(crate) fn strip_ansi_sequences(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch != '\u{1b}' {
            if !ch.is_control() {
                out.push(ch);
            }
            continue;
        }
        match chars.peek().copied() {
            Some('[') => {
                let _ = chars.next();
                for next in chars.by_ref() {
                    if ('@'..='~').contains(&next) {
                        break;
                    }
                }
            }
            Some(']') => {
                let _ = chars.next();
                let mut prev_esc = false;
                for next in chars.by_ref() {
                    if next == '\u{7}' || (prev_esc && next == '\\') {
                        break;
                    }
                    prev_esc = next == '\u{1b}';
                }
            }
            Some(_) => {
                let _ = chars.next();
            }
            None => {}
        }
    }
    out.trim().to_owned()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::inventory::AgentSlots;

    fn local_machine() -> HerdrMachine {
        HerdrMachine {
            label: "britton-desktop".to_owned(),
            herdr_machine: None,
            ssh_target: None,
            worktree_root: "/home/brittonr/worktrees".to_owned(),
            repositories: BTreeMap::new(),
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots: 2,
                args: vec!["--model".to_owned(), "fast".to_owned()],
            }],
        }
    }

    fn remote_machine(alias: &str) -> HerdrMachine {
        HerdrMachine {
            label: alias.to_owned(),
            herdr_machine: Some(alias.to_owned()),
            ssh_target: Some(format!("brittonr@{alias}")),
            worktree_root: "/home/brittonr/worktrees".to_owned(),
            repositories: BTreeMap::new(),
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots: 1,
                args: Vec::new(),
            }],
        }
    }

    #[test]
    fn hc_arg_builders_match_verified_cli_contract() {
        let local = local_machine();
        let remote = remote_machine("aspen3");

        assert_eq!(hc_ls_args(), vec!["ls", "--json"]);
        assert_eq!(hc_get_args(&local, "t2p"), vec!["get", "t2p", "--json"]);
        assert_eq!(
            hc_get_args(&remote, "t2p"),
            vec!["get", "aspen3/t2p", "--json"]
        );
        assert_eq!(
            hc_read_args(&local, "t2p", 120),
            vec!["read", "t2p", "--lines", "120", "--json"]
        );
        assert_eq!(
            hc_read_args(&remote, "t2p", 50),
            vec!["read", "aspen3/t2p", "--lines", "50", "--json"]
        );
        assert_eq!(
            hc_run_args(
                &local,
                "/srv/worktrees/abc",
                "kiln-0123456789ab",
                AgentKind::Omp,
                &["--model".to_owned(), "fast".to_owned()]
            ),
            vec![
                "run",
                "--bg",
                "--cwd",
                "/srv/worktrees/abc",
                "--name",
                "kiln-0123456789ab",
                "--",
                "omp",
                "--model",
                "fast",
            ]
        );
        assert_eq!(
            hc_run_args(
                &remote,
                "/srv/worktrees/abc",
                "kiln-0123456789ab",
                AgentKind::Claude,
                &[]
            ),
            vec![
                "run",
                "--bg",
                "--on",
                "aspen3",
                "--cwd",
                "/srv/worktrees/abc",
                "--name",
                "kiln-0123456789ab",
                "--",
                "claude",
            ]
        );
        assert_eq!(
            hc_send_args(&remote, "kiln-0123456789ab", "hello"),
            vec!["send", "aspen3/kiln-0123456789ab", "hello"]
        );
        assert_eq!(
            hc_keys_args(&remote, "t2p", &["ctrl+c".to_owned(), "enter".to_owned()]),
            vec!["keys", "aspen3/t2p", "ctrl+c", "enter"]
        );
        assert_eq!(
            hc_interrupt_args(&local, "kiln-0123456789ab"),
            vec!["interrupt", "kiln-0123456789ab"]
        );
        assert_eq!(hc_kill_args(&remote, "t2p"), vec!["kill", "aspen3/t2p"]);
    }

    #[test]
    fn window_text_and_keys_validation_accepts_valid_and_rejects_unsafe() {
        assert!(validate_window_text("echo hello\n").is_ok());
        for bad_text in [
            String::new(),
            "abc\0def".to_owned(),
            "x".repeat(MAX_WINDOW_TEXT_BYTES + 1),
        ] {
            let err = validate_window_text(&bad_text)
                .err()
                .unwrap_or_else(|| unreachable!("invalid text must fail"));
            assert_eq!(err.class, FailureClass::Rejected);
        }

        assert!(validate_window_keys(&["ctrl+c".to_owned(), "enter".to_owned()]).is_ok());
        let too_many = vec!["a".to_owned(); MAX_WINDOW_KEYS + 1];
        let too_long = vec!["k".repeat(MAX_WINDOW_KEY_BYTES + 1)];
        for bad_keys in [
            Vec::new(),
            vec!["".to_owned()],
            vec!["-flag".to_owned()],
            vec!["ctrl c".to_owned()],
            vec!["ctrl\nc".to_owned()],
            vec!["\u{0003}".to_owned()],
            too_many,
            too_long,
        ] {
            let err = validate_window_keys(&bad_keys)
                .err()
                .unwrap_or_else(|| unreachable!("invalid keys must fail"));
            assert_eq!(err.class, FailureClass::Rejected);
        }
    }

    #[test]
    fn hc_ls_routes_local_and_remote_live_terminals_cleanly() {
        let payload = br#"{
            "hidden_finished": 2,
            "machines": [
                {"name": "britton-desktop", "state": "connected"},
                {"name": "aspen1", "state": "connected"},
                {"name": "aspen3", "state": "unreachable"}
            ],
            "terminals": [
                {
                    "address": "t2p",
                    "agent": "omp",
                    "name": "kiln-0123456789ab",
                    "cwd": "/home/brittonr/git/rwkv-clm",
                    "state": "live",
                    "status": "working",
                    "turn": 0,
                    "where": "rwkv-clm / noble"
                },
                {
                    "address": "t9z",
                    "agent": "omp",
                    "state": "finished",
                    "status": "done"
                },
                {
                    "address": "aspen1/t5",
                    "agent": "fish",
                    "cwd": "/home/brittonr",
                    "state": "live",
                    "turn": 1
                }
            ]
        }"#;

        let local_panes = decode_hc_pane_list(payload, &local_machine())
            .unwrap_or_else(|err| unreachable!("local decode failed: {err}"));
        assert_eq!(local_panes.len(), 1);
        let p = local_panes.first().unwrap_or_else(|| unreachable!());
        assert_eq!(p.pane_id, "t2p");
        assert_eq!(p.workspace_id, "rwkv-clm");
        assert_eq!(p.tab_id, "rwkv-clm:noble");
        assert_eq!(p.agent_status, Some(AgentStatus::Working));
        assert_eq!(p.agent.as_deref(), Some("omp"));
        assert_eq!(p.name.as_deref(), Some("kiln-0123456789ab"));
        assert_eq!(p.pane_label.as_deref(), Some("rwkv-clm / noble"));
        assert_eq!(p.cwd.as_deref(), Some("/home/brittonr/git/rwkv-clm"));
        assert_eq!(
            p.foreground_cwd.as_deref(),
            Some("/home/brittonr/git/rwkv-clm")
        );
        assert_eq!(p.terminal_title, None);
        assert_eq!(
            p.terminal_title_stripped.as_deref(),
            Some("rwkv-clm / noble")
        );
        assert_eq!(p.terminal_id.as_deref(), Some("t2p"));

        let aspen1_panes = decode_hc_pane_list(payload, &remote_machine("aspen1"))
            .unwrap_or_else(|err| unreachable!("aspen1 decode failed: {err}"));
        assert_eq!(aspen1_panes.len(), 1);
        let r = aspen1_panes.first().unwrap_or_else(|| unreachable!());
        assert_eq!(r.pane_id, "t5");
        assert_eq!(r.workspace_id, "hc");
        assert_eq!(r.tab_id, "hc:t1");
        assert_eq!(r.agent_status, None);
        assert_eq!(r.agent.as_deref(), Some("fish"));
        assert_eq!(r.terminal_title_stripped.as_deref(), Some("fish"));
        assert_eq!(r.terminal_id.as_deref(), Some("aspen1/t5"));

        // Unreachable remote machine is Unavailable, never an empty list.
        let err = decode_hc_pane_list(payload, &remote_machine("aspen3"))
            .err()
            .unwrap_or_else(|| unreachable!("aspen3 must be unavailable"));
        assert_eq!(err.class, FailureClass::Unavailable);
    }

    #[test]
    fn hc_ls_rejects_malformed_json_and_invalid_or_duplicate_addresses() {
        let local = local_machine();
        let remote = remote_machine("aspen3");

        for bad in [
            b"not json".as_slice(),
            br#"{"terminals":[{"address":"bad-id","state":"live"}]}"#.as_slice(),
            br#"{"terminals":[{"address":"..","state":"live"}]}"#.as_slice(),
            br#"{"terminals":[{"address":"t2 p","state":"live"}]}"#.as_slice(),
            br#"{"terminals":[{"address":"t2p","state":"live"},{"address":"t2p","state":"live"}]}"#
                .as_slice(),
        ] {
            let err = decode_hc_pane_list(bad, &local)
                .err()
                .unwrap_or_else(|| unreachable!("invalid hc ls must fail"));
            assert_eq!(err.class, FailureClass::Rejected);
        }

        for bad_remote in [
            br#"{"terminals":[{"address":"aspen3/nested/t1","state":"live"}]}"#.as_slice(),
            br#"{"terminals":[{"address":"aspen3/..","state":"live"}]}"#.as_slice(),
            br#"{"terminals":[{"address":"aspen3/bad-id","state":"live"}]}"#.as_slice(),
        ] {
            let err = decode_hc_pane_list(bad_remote, &remote)
                .err()
                .unwrap_or_else(|| unreachable!("invalid remote hc ls must be rejected"));
            assert_eq!(err.class, FailureClass::Rejected);
        }
    }

    #[test]
    fn hc_get_enriches_pane_size_seen_title_and_never_leaks_raw_title() {
        let ls_bytes = br#"{"terminals":[{"address":"t2p","agent":"omp","cwd":"/repo","state":"live","status":"idle"}]}"#;
        let mut panes = decode_hc_pane_list(ls_bytes, &local_machine())
            .unwrap_or_else(|err| unreachable!("{err}"));
        let pane = panes.first_mut().unwrap_or_else(|| unreachable!());

        let get_bytes = br#"{
            "address": "t2p",
            "cols": 120,
            "rows": 42,
            "cwd": "/repo",
            "foreground": {"name": "omp", "cwd": "/repo/crates/kiln-fleet", "pid": 123},
            "labels": {
                "herdr.seen": "0",
                "herdr.space": "kiln",
                "herdr.tab": "main",
                "where": "kiln / fleet"
            },
            "name": "kiln-0123456789ab",
            "state": "live",
            "status": {"app": "omp", "state": "working"},
            "title": "\u001b]0;Running cargo test\u0007\u001b[32mok\u001b[0m"
        }"#;
        let detail = decode_hc_get(get_bytes).unwrap_or_else(|err| unreachable!("{err}"));
        let size = enrich_pane_from_hc_get(pane, &detail);

        assert_eq!(
            size,
            Some(PaneSize {
                columns: 120,
                rows: 42
            })
        );
        assert_eq!(pane.seen, Some(false));
        assert_eq!(
            pane.foreground_cwd.as_deref(),
            Some("/repo/crates/kiln-fleet")
        );
        assert_eq!(pane.agent_status, Some(AgentStatus::Working));
        assert_eq!(pane.name.as_deref(), Some("kiln-0123456789ab"));
        assert_eq!(pane.pane_label.as_deref(), Some("kiln / fleet"));
        assert_eq!(pane.terminal_title, None);
        assert_eq!(pane.terminal_title_stripped.as_deref(), Some("ok"));

        let wire = serde_json::to_value(&*pane).unwrap_or_else(|_| unreachable!());
        assert!(wire.get("terminal_title").is_none());

        // Oversized dimensions yield None instead of rejecting.
        let huge = decode_hc_get(br#"{"address":"t2p","cols":999,"rows":40,"state":"live"}"#)
            .unwrap_or_else(|err| unreachable!("{err}"));
        assert_eq!(hc_pane_size(&huge), None);
    }

    #[test]
    fn hc_read_decodes_text_and_rejects_malformed() {
        let ok = br#"{"complete":true,"how":"history","text":"line 1\nline 2\n"}"#;
        assert_eq!(decode_hc_read(ok).as_deref(), Ok("line 1\nline 2\n"));

        for bad in [
            b"plain text".as_slice(),
            br#"{"complete":true}"#.as_slice(),
            br#"{"text":123}"#.as_slice(),
        ] {
            let err = decode_hc_read(bad)
                .err()
                .unwrap_or_else(|| unreachable!("bad hc read must fail"));
            assert_eq!(err.class, FailureClass::Rejected);
        }
    }

    #[test]
    fn workspace_and_tab_derivation_handles_edge_cases() {
        assert_eq!(
            derive_workspace_and_tab(Some("rwkv-clm / noble")),
            ("rwkv-clm".to_owned(), "rwkv-clm:noble".to_owned())
        );
        assert_eq!(
            derive_workspace_and_tab(Some("kiln")),
            ("kiln".to_owned(), "kiln:t1".to_owned())
        );
        assert_eq!(
            derive_workspace_and_tab(None),
            ("hc".to_owned(), "hc:t1".to_owned())
        );
        assert_eq!(
            derive_workspace_and_tab(Some("  --- / !!!  ")),
            ("hc".to_owned(), "hc:t1".to_owned())
        );
    }

    #[test]
    fn hc_run_args_with_dev_shell_wraps_nix_develop_and_preserves_none_passthrough() {
        let local = local_machine();
        let extra = vec!["--model".to_owned(), "fast".to_owned()];
        let plain = hc_run_args_with_dev_shell(
            &local,
            "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-6",
            "kiln-0123456789ab",
            AgentKind::Omp,
            &extra,
            None,
        )
        .unwrap_or_else(|err| unreachable!("None dev_shell must pass through: {err}"));
        assert_eq!(
            plain,
            hc_run_args(
                &local,
                "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-6",
                "kiln-0123456789ab",
                AgentKind::Omp,
                &extra,
            )
        );

        let dev_shell = DevShellConfig::new().with_flake_ref(".#default");
        let wrapped = hc_run_args_with_dev_shell(
            &local,
            "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-6",
            "kiln-0123456789ab",
            AgentKind::Omp,
            &extra,
            Some(&dev_shell),
        )
        .unwrap_or_else(|err| unreachable!("dev_shell hc run args must build: {err}"));
        assert_eq!(
            wrapped,
            vec![
                "run",
                "--bg",
                "--cwd",
                "/home/brittonr/.local/state/worktrees/onixresearch/kiln/fix-6",
                "--name",
                "kiln-0123456789ab",
                "--",
                "nix",
                "develop",
                ".#default",
                "--command",
                "omp",
                "--model",
                "fast",
            ]
        );
    }

    #[test]
    fn hc_get_enrichment_decodes_osc7501_fields_and_herdr_seen_turn_math() {
        let local = local_machine();
        let ls_json = br#"{
            "terminals": [
                {
                    "address": "t11",
                    "state": "live",
                    "name": "kiln-worker",
                    "cwd": "/home/brittonr/git/kiln",
                    "turn": 45,
                    "status": {
                        "state": "blocked",
                        "app": "claude",
                        "kind": "permission",
                        "msg": "Approve git push?",
                        "progress": 60
                    }
                }
            ]
        }"#;
        let mut panes = decode_hc_pane_list(ls_json, &local)
            .unwrap_or_else(|err| unreachable!("valid hc ls json must decode: {err}"));
        let pane = panes
            .first_mut()
            .unwrap_or_else(|| unreachable!("expected one pane"));
        assert_eq!(pane.status_kind.as_deref(), Some("permission"));
        assert_eq!(pane.status_msg.as_deref(), Some("Approve git push?"));
        assert_eq!(pane.status_progress, Some(60));
        assert_eq!(pane.turn, Some(45));

        let get_json = br#"{
            "address": "t11",
            "state": "live",
            "status_ms": 1700000123456,
            "turn": 45,
            "parent": "t1",
            "reported": true,
            "title": "Waiting on permission",
            "foreground": {
                "name": "claude",
                "cwd": "/home/brittonr/git/kiln/crates"
            },
            "labels": {
                "herdr.seen": "42"
            },
            "status": {
                "state": "blocked",
                "app": "claude",
                "kind": "permission",
                "msg": "Approve git push?",
                "progress": 85
            }
        }"#;
        let detail = decode_hc_get(get_json)
            .unwrap_or_else(|err| unreachable!("valid hc get json must decode: {err}"));
        enrich_pane_from_hc_get(pane, &detail);
        assert_eq!(pane.seen, Some(false));
        assert_eq!(pane.unseen_turns, Some(3));
        assert_eq!(pane.status_progress, Some(85));
        assert_eq!(pane.status_ms, Some(1_700_000_123_456));
        assert_eq!(pane.foreground_cmd.as_deref(), Some("claude"));
        assert_eq!(pane.parent_pane_id.as_deref(), Some("t1"));
        assert_eq!(pane.osc7501_reported, Some(true));

        // Caught-up turn marks pane as seen with zero unseen turns.
        let caught_up = decode_hc_get(br#"{"turn":45,"labels":{"herdr.seen":"45"}}"#)
            .unwrap_or_else(|err| unreachable!("valid hc get json must decode: {err}"));
        enrich_pane_from_hc_get(pane, &caught_up);
        assert_eq!(pane.seen, Some(true));
        assert_eq!(pane.unseen_turns, Some(0));

        // Malformed herdr.seen does not panic or overwrite seen with bogus value.
        pane.seen = None;
        pane.unseen_turns = None;
        let malformed = decode_hc_get(br#"{"turn":45,"labels":{"herdr.seen":"bogus"}}"#)
            .unwrap_or_else(|err| unreachable!("valid hc get json must decode: {err}"));
        enrich_pane_from_hc_get(pane, &malformed);
        assert_eq!(pane.seen, None);
        assert_eq!(pane.unseen_turns, None);
    }
}
