//! Pure functional core for the Rex (by Superlogical) terminal multiplexer backend.
//!
//! Translates between Kiln's provider-neutral pane/agent operations and the
//! verified `rex 1.0.1` (API revision 31) CLI & block-method JSON contracts:
//! - Session & block discovery (`rex ls --json`, `session.list_blocks`)
//! - **OSC 7501 Program Status Protocol** (`com.superlogical.terminal.program_status`)
//! - **OSC 7577 Program Resume Protocol** (`com.superlogical.terminal.program_resume_records`)
//! - **OSC 7 Working Directory** (`com.superlogical.terminal.pwd`)
//! - Process tree (`com.superlogical.terminal.process`), listening TCP ports
//!   (`com.superlogical.terminal.ports`), title (`com.superlogical.terminal.title`),
//!   and viewport size (`com.superlogical.terminal.size`)
//! - Screen capture (`rex capture`), text/key injection (`rex send`, `rex send-key`),
//!   agent launch (`rex run`), and block teardown (`rex block close`).
//!
//! Zero I/O, zero `unsafe`, zero secret leakage (OSC 7577 `command`/`env` flags
//! are never copied into wire DTOs — only the redacted `program` basename).

use std::collections::BTreeSet;

use serde::Deserialize;

use crate::client::{
    AgentStatus, HerdrAgent, HerdrFailure, HerdrPane, MAX_LISTED_AGENTS, MAX_LISTED_PANES,
    MAX_PANE_CELLS, PaneSize, pane_handle, sanitize_pane,
};
use crate::hc::{strip_ansi_sequences, validate_window_keys, validate_window_text};
use crate::inventory::{AgentKind, HerdrMachine};
use crate::worktree::{DevShellConfig, wrap_dev_shell_command};

/// Hard maximum number of Rex sessions inspected per host inventory call.
pub const MAX_REX_SESSIONS: usize = 64;
/// Hard maximum number of listening TCP ports reported per pane.
pub const MAX_REX_PORTS: usize = 16;
/// Maximum number of Rex blocks enriched via per-block API calls per listing.
pub const MAX_REX_ENRICHED_BLOCKS: usize = 32;
/// Rex terminal creator identifier (`com.superlogical.terminal`).
pub const REX_TERMINAL_CREATOR: &str = "com.superlogical.terminal";
/// Default Rex global flag preventing read probes from starting a stopped server.
pub const REX_NO_AUTOSTART_FLAG: &str = "--autostart=false";

/// Prefix global `rex` CLI selector flags for `machine`:
/// `--autostart=false`, plus `-S <server>` when `machine.herdr_machine` names a remote Rex host.
#[must_use]
pub fn rex_global_args(machine: &HerdrMachine) -> Vec<String> {
    let mut args = vec![REX_NO_AUTOSTART_FLAG.to_owned()];
    if let Some(server) = machine
        .herdr_machine
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("-S".to_owned());
        args.push(server.to_owned());
    }
    args
}

/// Build `rex ls --json` subcommand arguments.
#[must_use]
pub fn rex_ls_sessions_args() -> Vec<String> {
    vec!["ls".to_owned(), "--json".to_owned()]
}

/// Build `rex api call -s <session_id> session.list_blocks` arguments.
#[must_use]
pub fn rex_list_blocks_args(session_id: &str) -> Vec<String> {
    vec![
        "api".to_owned(),
        "call".to_owned(),
        "-s".to_owned(),
        session_id.to_owned(),
        "session.list_blocks".to_owned(),
    ]
}

/// Build `rex block call -s <session_id> -b <block_id> <method>` arguments.
#[must_use]
pub fn rex_block_call_args(session_id: &str, block_id: &str, method: &str) -> Vec<String> {
    vec![
        "block".to_owned(),
        "call".to_owned(),
        "-s".to_owned(),
        session_id.to_owned(),
        "-b".to_owned(),
        block_id.to_owned(),
        method.to_owned(),
    ]
}

/// Build `rex capture -b <block_id> ...` arguments (plain unwrapped text or raw VT ANSI).
#[must_use]
pub fn rex_capture_args(block_id: &str, ansi: bool) -> Vec<String> {
    let mut args = vec![
        "capture".to_owned(),
        "-b".to_owned(),
        block_id.to_owned(),
        "--format".to_owned(),
        if ansi { "vt" } else { "text" }.to_owned(),
    ];
    if !ansi {
        args.push("--unwrap".to_owned());
        args.push("--trim".to_owned());
    }
    args
}

/// Build `rex send -b <block_id> -- <text>` arguments.
#[must_use]
pub fn rex_send_args(block_id: &str, text: &str) -> Vec<String> {
    vec![
        "send".to_owned(),
        "-b".to_owned(),
        block_id.to_owned(),
        "--".to_owned(),
        text.to_owned(),
    ]
}

/// Build `rex send-key -b <block_id> <keys...>` arguments.
#[must_use]
pub fn rex_send_keys_args(block_id: &str, keys: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(keys.len().saturating_add(3));
    args.push("send-key".to_owned());
    args.push("-b".to_owned());
    args.push(block_id.to_owned());
    args.extend(keys.iter().cloned());
    args
}

/// Build `rex send-key -b <block_id> ctrl+c` arguments.
#[must_use]
pub fn rex_interrupt_args(block_id: &str) -> Vec<String> {
    vec![
        "send-key".to_owned(),
        "-b".to_owned(),
        block_id.to_owned(),
        "ctrl+c".to_owned(),
    ]
}

/// Build `rex block close <block_id>` arguments.
#[must_use]
pub fn rex_close_block_args(block_id: &str) -> Vec<String> {
    vec!["block".to_owned(), "close".to_owned(), block_id.to_owned()]
}

/// Build `rex block stream <block_id>` arguments for live PTY streaming.
#[must_use]
pub fn rex_stream_args(machine: &HerdrMachine, block_id: &str) -> Vec<String> {
    let mut args = rex_global_args(machine);
    args.push("block".to_owned());
    args.push("stream".to_owned());
    args.push(block_id.to_owned());
    args
}

/// Build `rex run --shell=none --focus=false --cwd <cwd> --label <name> --json -- <cmd...>` args.
///
/// # Errors
/// Returns `Rejected` when optional `dev_shell` wrapping fails validation.
pub fn rex_run_args(
    cwd: &str,
    name: &str,
    kind: AgentKind,
    extra_args: &[String],
    dev_shell: Option<&DevShellConfig>,
) -> Result<Vec<String>, HerdrFailure> {
    let mut inner = Vec::with_capacity(extra_args.len().saturating_add(1));
    inner.push(kind.as_str().to_owned());
    inner.extend(extra_args.iter().cloned());
    let wrapped = wrap_dev_shell_command(dev_shell, &inner)?;
    let mut args = Vec::with_capacity(wrapped.len().saturating_add(9));
    args.push("run".to_owned());
    args.push("--shell=none".to_owned());
    args.push("--focus=false".to_owned());
    args.push("--cwd".to_owned());
    args.push(cwd.to_owned());
    args.push("--label".to_owned());
    args.push(name.to_owned());
    args.push("--json".to_owned());
    args.push("--".to_owned());
    args.extend(wrapped);
    Ok(args)
}

#[derive(Debug, Deserialize)]
struct RexSessionsResponse {
    #[serde(default)]
    sessions: Option<Vec<RexSessionItem>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
pub struct RexSessionItem {
    pub session_id: String,
    #[serde(default)]
    pub label: String,
}

#[derive(Debug, Deserialize)]
struct RexBlocksResponse {
    #[serde(default)]
    blocks: Option<Vec<RexBlockItem>>,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
pub struct RexBlockItem {
    pub block_id: Option<String>,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub creator_name: Option<String>,
    #[serde(default)]
    pub flavor: Option<String>,
    #[serde(default)]
    pub placement: String,
    #[serde(default)]
    pub window_id: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RexProgramStatusResponse {
    #[serde(default)]
    records: Vec<RexProgramStatusRecord>,
}

#[derive(Clone, Debug, Deserialize)]
struct RexProgramStatusRecord {
    state: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default)]
    progress: Option<u8>,
    #[serde(default)]
    app: Option<String>,
    #[serde(default)]
    effective_app: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    msg: Option<String>,
    #[serde(default)]
    updated_at: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RexResumeRecordsResponse {
    #[serde(default)]
    records: Vec<RexResumeRecord>,
}

#[derive(Debug, Deserialize)]
struct RexResumeRecord {
    #[serde(default)]
    chosen: bool,
    program: String,
}

#[derive(Debug, Deserialize)]
struct RexProcessResponse {
    #[serde(default)]
    foreground: Option<RexProcessInfo>,
    #[serde(default)]
    child: Option<RexProcessInfo>,
}

#[derive(Debug, Deserialize)]
struct RexProcessInfo {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    argv0: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RexPortsResponse {
    #[serde(default)]
    ports: Vec<RexPortEntry>,
}

#[derive(Debug, Deserialize)]
struct RexPortEntry {
    port: u16,
    #[serde(default)]
    protocol: String,
}

#[derive(Debug, Deserialize)]
struct RexPwdResponse {
    #[serde(default)]
    pwd: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RexTitleResponse {
    #[serde(default)]
    title: String,
}

#[derive(Debug, Deserialize)]
struct RexSizeResponse {
    #[serde(default)]
    columns: Option<u32>,
    #[serde(default)]
    rows: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct RexRunResponse {
    #[serde(default)]
    block_id: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
}

/// Decode `rex ls --json` into bounded [`RexSessionItem`] entries.
///
/// # Errors
/// Returns `Rejected` when stdout is malformed JSON or exceeds bounds.
pub fn decode_rex_sessions(stdout: &[u8]) -> Result<Vec<RexSessionItem>, HerdrFailure> {
    let parsed: RexSessionsResponse = serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("rex ls --json response is malformed"))?;
    let mut sessions = parsed.sessions.unwrap_or_default();
    if sessions.len() > MAX_REX_SESSIONS {
        sessions.truncate(MAX_REX_SESSIONS);
    }
    Ok(sessions)
}

/// Decode `session.list_blocks` JSON into terminal [`RexBlockItem`] entries.
///
/// Non-terminal Rex block plugins (e.g. tunnels or viewers whose `creator_name`
/// is present and != `com.superlogical.terminal`) are skipped cleanly.
///
/// # Errors
/// Returns `Rejected` when stdout is malformed JSON.
pub fn decode_rex_terminal_blocks(stdout: &[u8]) -> Result<Vec<RexBlockItem>, HerdrFailure> {
    let parsed: RexBlocksResponse = serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("rex session.list_blocks response is malformed"))?;
    let blocks = parsed
        .blocks
        .unwrap_or_default()
        .into_iter()
        .filter(|b| {
            b.block_id.as_deref().is_some_and(pane_handle)
                && b.creator_name
                    .as_deref()
                    .is_none_or(|c| c == REX_TERMINAL_CREATOR)
        })
        .take(MAX_LISTED_PANES)
        .collect();
    Ok(blocks)
}

/// Construct a base [`HerdrPane`] from one Rex session + block entry before
/// enriching it with OSC 7501 / OSC 7577 / process / ports / title / pwd calls.
#[must_use]
pub fn base_pane_from_rex_block(session: &RexSessionItem, block: &RexBlockItem) -> HerdrPane {
    let block_id = block.block_id.clone().unwrap_or_default();
    let workspace_id = if session.label.trim().is_empty() {
        session.session_id.clone()
    } else {
        session.label.trim().to_owned()
    };
    let tab_id = block
        .window_id
        .clone()
        .unwrap_or_else(|| format!("{workspace_id}:{}", block.placement));
    let label = (!block.label.trim().is_empty()).then(|| block.label.trim().to_owned());
    let mut pane = HerdrPane {
        pane_id: block_id.clone(),
        workspace_id,
        tab_id,
        agent_status: None,
        agent: None,
        name: label.clone(),
        pane_label: label.clone(),
        cwd: None,
        foreground_cwd: None,
        focused: Some(block.owner.is_some()),
        seen: None,
        terminal_title: None,
        terminal_title_stripped: label,
        scroll: None,
        revision: None,
        terminal_id: Some(block_id),
        status_kind: None,
        status_msg: None,
        status_progress: None,
        status_ms: None,
        turn: None,
        unseen_turns: None,
        foreground_cmd: None,
        parent_pane_id: None,
        osc7501_reported: Some(false),
        backend: Some("rex".to_owned()),
        listening_ports: None,
        resume_program: None,
        status_records_count: None,
    };
    sanitize_pane(&mut pane);
    pane.terminal_title = None;
    pane
}

fn osc7501_state_priority(state: &str) -> u8 {
    match state.trim().to_ascii_lowercase().as_str() {
        "blocked" => 0,
        "error" => 1,
        "working" => 2,
        "done" => 3,
        "idle" => 4,
        _ => 5,
    }
}

fn parse_rex_status_state(raw: &str) -> AgentStatus {
    match raw.trim().to_ascii_lowercase().as_str() {
        "idle" => AgentStatus::Idle,
        "working" => AgentStatus::Working,
        "blocked" | "error" => AgentStatus::Blocked,
        "done" => AgentStatus::Done,
        _ => AgentStatus::Unknown,
    }
}

/// Apply `com.superlogical.terminal.program_status` (OSC 7501) JSON to `pane`,
/// picking the highest-urgency active record across root + hierarchical child `id`s.
pub fn enrich_pane_from_rex_program_status(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexProgramStatusResponse>(stdout) else {
        return;
    };
    if resp.records.is_empty() {
        pane.osc7501_reported = Some(false);
        return;
    }
    pane.osc7501_reported = Some(true);
    pane.status_records_count = u16::try_from(resp.records.len().min(usize::from(u16::MAX))).ok();
    let best = resp
        .records
        .iter()
        .min_by_key(|rec| (osc7501_state_priority(&rec.state), rec.id.is_some()));
    let Some(rec) = best else {
        return;
    };
    pane.agent_status = Some(parse_rex_status_state(&rec.state));
    if let Some(app) = rec
        .effective_app
        .as_deref()
        .or(rec.app.as_deref())
        .filter(|s| !s.trim().is_empty())
    {
        pane.agent = Some(app.trim().to_owned());
    }
    pane.status_kind = rec
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    pane.status_msg = rec
        .msg
        .as_deref()
        .map(strip_ansi_sequences)
        .filter(|s| !s.is_empty());
    pane.status_progress = rec.progress.map(|p| p.min(100));
    if let Some(title) = rec
        .title
        .as_deref()
        .map(strip_ansi_sequences)
        .filter(|s| !s.is_empty())
    {
        pane.terminal_title_stripped = Some(title);
    }
    if let Some(ts) = rec.updated_at.as_deref().and_then(parse_rfc3339_to_epoch_ms) {
        pane.status_ms = Some(ts);
    }
    sanitize_pane(pane);
    pane.terminal_title = None;
}

/// Apply `com.superlogical.terminal.program_resume_records` (OSC 7577) JSON to `pane`.
///
/// Only the redacted `program` basename is retained; full `command` argv and `env`
/// are deliberately ignored so secrets in flags or env vars never cross the wire.
pub fn enrich_pane_from_rex_resume_records(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexResumeRecordsResponse>(stdout) else {
        return;
    };
    let chosen = resp
        .records
        .iter()
        .find(|r| r.chosen)
        .or_else(|| resp.records.first());
    if let Some(rec) = chosen {
        let cleaned = strip_ansi_sequences(&rec.program);
        let base = cleaned.rsplit('/').next().unwrap_or(&cleaned).trim();
        if !base.is_empty() {
            pane.resume_program = Some(base.to_owned());
            sanitize_pane(pane);
        }
    }
}

/// Apply `com.superlogical.terminal.process` JSON to `pane` (`foreground_cmd`, `cwd`, `foreground_cwd`).
pub fn enrich_pane_from_rex_process(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexProcessResponse>(stdout) else {
        return;
    };
    if let Some(fg) = resp.foreground {
        let cmd = fg
            .name
            .as_deref()
            .or(fg.argv0.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(c) = cmd {
            pane.foreground_cmd = Some(c.to_owned());
            if pane.agent.is_none() {
                pane.agent = Some(c.to_owned());
            }
        }
        if let Some(cwd) = fg.cwd.filter(|s| !s.trim().is_empty()) {
            pane.foreground_cwd = Some(cwd.clone());
            if pane.cwd.is_none() {
                pane.cwd = Some(cwd);
            }
        }
    }
    if pane.cwd.is_none()
        && let Some(child_cwd) = resp
            .child
            .and_then(|c| c.cwd)
            .filter(|s| !s.trim().is_empty())
    {
        pane.cwd = Some(child_cwd);
    }
    sanitize_pane(pane);
    pane.terminal_title = None;
}

/// Apply `com.superlogical.terminal.ports` JSON to `pane` (deduplicated, sorted, bounded to 16).
pub fn enrich_pane_from_rex_ports(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexPortsResponse>(stdout) else {
        return;
    };
    let ports: Vec<u16> = resp
        .ports
        .into_iter()
        .filter(|entry| entry.protocol.eq_ignore_ascii_case("tcp") && entry.port > 0)
        .map(|entry| entry.port)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .take(MAX_REX_PORTS)
        .collect();
    if !ports.is_empty() {
        pane.listening_ports = Some(ports);
    }
}

/// Apply `com.superlogical.terminal.pwd` (OSC 7) JSON to `pane`.
pub fn enrich_pane_from_rex_pwd(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexPwdResponse>(stdout) else {
        return;
    };
    if let Some(decoded) = resp.pwd.as_deref().and_then(parse_osc7_pwd_local) {
        if pane.cwd.is_none() {
            pane.cwd = Some(decoded.clone());
        }
        if pane.foreground_cwd.is_none() {
            pane.foreground_cwd = Some(decoded);
        }
        sanitize_pane(pane);
    }
}

/// Apply `com.superlogical.terminal.title` JSON to `pane` (ANSI-stripped only).
pub fn enrich_pane_from_rex_title(pane: &mut HerdrPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexTitleResponse>(stdout) else {
        return;
    };
    let stripped = strip_ansi_sequences(&resp.title);
    if !stripped.is_empty() && pane.terminal_title_stripped.is_none() {
        pane.terminal_title_stripped = Some(stripped);
        sanitize_pane(pane);
    }
}

/// Decode `com.superlogical.terminal.size` JSON into a bounded [`PaneSize`].
#[must_use]
pub fn decode_rex_pane_size(stdout: &[u8]) -> Option<PaneSize> {
    let resp: RexSizeResponse = serde_json::from_slice(stdout).ok()?;
    let cols = u16::try_from(resp.columns?)
        .ok()
        .filter(|&c| (1..=MAX_PANE_CELLS).contains(&c))?;
    let rows = u16::try_from(resp.rows?)
        .ok()
        .filter(|&r| (1..=MAX_PANE_CELLS).contains(&r))?;
    Some(PaneSize {
        columns: cols,
        rows,
    })
}

/// Decode `rex run --json` output into `(block_id, session_id)`.
///
/// # Errors
/// Returns `Rejected` when stdout is malformed or omits a valid `block_id`.
pub fn decode_rex_run_output(stdout: &[u8]) -> Result<(String, Option<String>), HerdrFailure> {
    let parsed: RexRunResponse = serde_json::from_slice(stdout)
        .map_err(|_| HerdrFailure::rejected("rex run --json output is malformed"))?;
    let Some(block_id) = parsed.block_id.filter(|id| pane_handle(id)) else {
        return Err(HerdrFailure::rejected(
            "rex run --json did not return a valid block_id",
        ));
    };
    Ok((block_id, parsed.session_id))
}

/// Project enriched Rex panes into [`HerdrAgent`] entries bounded by `MAX_LISTED_AGENTS`.
#[must_use]
pub fn agents_from_rex_panes(panes: &[HerdrPane]) -> Vec<HerdrAgent> {
    panes
        .iter()
        .take(MAX_LISTED_AGENTS)
        .map(|pane| HerdrAgent {
            name: pane.name.clone(),
            kind: pane.agent.clone().or_else(|| pane.foreground_cmd.clone()),
            status: pane.agent_status.unwrap_or(AgentStatus::Unknown),
            pane_id: pane.pane_id.clone(),
            workspace_id: pane.workspace_id.clone(),
        })
        .collect()
}

/// Validate text/keys before dispatching to Rex (reusing Kiln's strict bounds).
///
/// # Errors
/// Returns `Rejected` when `text` violates window input limits.
pub fn validate_rex_text(text: &str) -> Result<(), HerdrFailure> {
    validate_window_text(text)
}

/// Validate key sequence before dispatching to Rex `send-key`.
///
/// # Errors
/// Returns `Rejected` when `keys` violates key bounds or contains control chars.
pub fn validate_rex_keys(keys: &[String]) -> Result<(), HerdrFailure> {
    validate_window_keys(keys)
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn parse_osc7_pwd_local(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1_024 || trimmed.chars().any(char::is_control) {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix("file://") {
        let slash = rest.find('/')?;
        rest.get(slash..)?
    } else if trimmed.starts_with('/') {
        trimmed
    } else {
        return None;
    };
    let bytes = path_part.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        let b = *bytes.get(i)?;
        if b == b'%' {
            let hi = hex_nibble(*bytes.get(i + 1)?)?;
            let lo = hex_nibble(*bytes.get(i + 2)?)?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    let decoded = String::from_utf8(out).ok()?;
    if !decoded.starts_with('/') || decoded.chars().any(char::is_control) {
        return None;
    }
    Some(decoded)
}

/// Pure RFC 3339 UTC timestamp parser (`YYYY-MM-DDTHH:MM:SS[.frac]Z`) -> Unix epoch ms.
#[must_use]
pub fn parse_rfc3339_to_epoch_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d_parts = date.split('-');
    let year: i64 = d_parts.next()?.parse().ok()?;
    let month: i64 = d_parts.next()?.parse().ok()?;
    let day: i64 = d_parts.next()?.parse().ok()?;
    if d_parts.next().is_some() || !(1970..=9999).contains(&year) || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_z = rest.strip_suffix('Z')?;
    let (hms, frac) = match time_z.split_once('.') {
        Some((t, f)) => (t, Some(f)),
        None => (time_z, None),
    };
    let mut t_parts = hms.split(':');
    let hour: u64 = t_parts.next()?.parse().ok()?;
    let min: u64 = t_parts.next()?.parse().ok()?;
    let sec: u64 = t_parts.next()?.parse().ok()?;
    if t_parts.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let ms = match frac {
        Some(f) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => {
            let mut val = 0u64;
            for idx in 0..3 {
                let digit = f
                    .as_bytes()
                    .get(idx)
                    .map_or(0, |b| u64::from(b - b'0'));
                val = val * 10 + digit;
            }
            val
        }
        Some(_) => return None,
        None => 0,
    };
    let days = days_from_civil(year, month, day)?;
    let total_secs = days.checked_mul(86_400)? + hour * 3_600 + min * 60 + sec;
    total_secs.checked_mul(1_000)?.checked_add(ms)
}

/// Howard Hinnant's civil-date to Unix days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> Option<u64> {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days).ok()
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
                args: Vec::new(),
            }],
        }
    }

    fn remote_machine() -> HerdrMachine {
        HerdrMachine {
            herdr_machine: Some("aspen3".to_owned()),
            ..local_machine()
        }
    }

    #[test]
    fn rex_arg_builders_match_verified_cli_v1_contract() {
        assert_eq!(rex_global_args(&local_machine()), vec!["--autostart=false"]);
        assert_eq!(
            rex_global_args(&remote_machine()),
            vec!["--autostart=false", "-S", "aspen3"]
        );
        assert_eq!(rex_ls_sessions_args(), vec!["ls", "--json"]);
        assert_eq!(
            rex_list_blocks_args("session:abc"),
            vec!["api", "call", "-s", "session:abc", "session.list_blocks"]
        );
        assert_eq!(
            rex_capture_args("block:1234", false),
            vec!["capture", "-b", "block:1234", "--format", "text", "--unwrap", "--trim"]
        );
        assert_eq!(
            rex_capture_args("block:1234", true),
            vec!["capture", "-b", "block:1234", "--format", "vt"]
        );
        assert_eq!(
            rex_interrupt_args("block:1234"),
            vec!["send-key", "-b", "block:1234", "ctrl+c"]
        );
    }

    #[test]
    fn rex_decoders_enrich_osc7501_osc7577_osc7_process_ports_and_redact_secrets() {
        let sessions = decode_rex_sessions(
            br#"{"sessions":[{"session_id":"session:1111","label":"kiln-dev"}]}"#,
        )
        .unwrap_or_else(|e| unreachable!("valid sessions json: {e}"));
        assert_eq!(sessions.len(), 1);
        let session = sessions.first().unwrap_or_else(|| unreachable!());

        let blocks = decode_rex_terminal_blocks(
            br#"{
                "blocks": [
                    {
                        "block_id": "block:01234567-89ab-cdef-0123-456789abcde1",
                        "label": "agent-1",
                        "creator_name": "com.superlogical.terminal",
                        "flavor": "com.superlogical.terminal.shell",
                        "placement": "placed",
                        "window_id": "window:aaaa",
                        "owner": "client:bbbb"
                    },
                    {
                        "block_id": "block:tunnel-ignored",
                        "label": "tun",
                        "creator_name": "com.superlogical.tunnel",
                        "placement": "detached"
                    }
                ]
            }"#,
        )
        .unwrap_or_else(|e| unreachable!("valid blocks json: {e}"));
        // Non-terminal tunnel block is excluded cleanly.
        assert_eq!(blocks.len(), 1);
        let block = blocks.first().unwrap_or_else(|| unreachable!());

        let mut pane = base_pane_from_rex_block(session, block);
        assert_eq!(pane.backend.as_deref(), Some("rex"));
        assert_eq!(pane.workspace_id, "kiln-dev");
        assert_eq!(pane.pane_id, "block:01234567-89ab-cdef-0123-456789abcde1");

        // OSC 7501 multi-record status: child `blocked` wins over root `working`!
        enrich_pane_from_rex_program_status(
            &mut pane,
            br#"{
                "records": [
                    {
                        "state": "working",
                        "app": "claude",
                        "progress": 50,
                        "msg": "Building",
                        "updated_at": "2026-12-03T19:25:11.500Z"
                    },
                    {
                        "id": "build/test",
                        "state": "blocked",
                        "kind": "permission",
                        "effective_app": "claude",
                        "title": "Run cargo test",
                        "msg": "Approve cargo test --workspace?",
                        "progress": 75,
                        "updated_at": "2026-12-03T19:25:12.250Z"
                    }
                ]
            }"#,
        );
        assert_eq!(pane.agent_status, Some(AgentStatus::Blocked));
        assert_eq!(pane.agent.as_deref(), Some("claude"));
        assert_eq!(pane.status_kind.as_deref(), Some("permission"));
        assert_eq!(
            pane.status_msg.as_deref(),
            Some("Approve cargo test --workspace?")
        );
        assert_eq!(pane.status_progress, Some(75));
        assert_eq!(pane.status_records_count, Some(2));
        assert_eq!(pane.osc7501_reported, Some(true));
        assert_eq!(pane.status_ms, parse_rfc3339_to_epoch_ms("2026-12-03T19:25:12.250Z"));

        // OSC 7577 resume records: captures redacted program basename ONLY (no secrets!).
        enrich_pane_from_rex_resume_records(
            &mut pane,
            br#"{
                "records": [
                    {
                        "chosen": true,
                        "program": "/usr/bin/claude",
                        "command": ["/usr/bin/claude", "--api-key", "SECRET_TOKEN_NEVER_LEAK"],
                        "env": ["API_KEY=SECRET_TOKEN_NEVER_LEAK"],
                        "owner": {"pid": 123, "name": "claude"},
                        "reported_at": "2026-12-03T19:25:10Z"
                    }
                ]
            }"#,
        );
        assert_eq!(pane.resume_program.as_deref(), Some("claude"));

        // Listening TCP ports (sorted, deduplicated, UDP ignored).
        enrich_pane_from_rex_ports(
            &mut pane,
            br#"{
                "status": "ok",
                "ports": [
                    {"port": 8095, "address": "127.0.0.1", "protocol": "tcp", "first_seen_at": "2026-12-03T19:25:10Z"},
                    {"port": 3000, "address": "::1", "protocol": "tcp", "first_seen_at": "2026-12-03T19:25:10Z"},
                    {"port": 3000, "address": "127.0.0.1", "protocol": "tcp", "first_seen_at": "2026-12-03T19:25:10Z"},
                    {"port": 5353, "address": "0.0.0.0", "protocol": "udp", "first_seen_at": "2026-12-03T19:25:10Z"}
                ],
                "processes": []
            }"#,
        );
        assert_eq!(pane.listening_ports, Some(vec![3000, 8095]));

        // OSC 7 PWD + Process + Size.
        enrich_pane_from_rex_pwd(
            &mut pane,
            br#"{"pwd": "file://britton-desktop/home/brittonr/my%20kiln"}"#,
        );
        assert_eq!(pane.cwd.as_deref(), Some("/home/brittonr/my kiln"));
        enrich_pane_from_rex_process(
            &mut pane,
            br#"{"foreground":{"name":"cargo","cwd":"/home/brittonr/git/kiln"}}"#,
        );
        assert_eq!(pane.foreground_cmd.as_deref(), Some("cargo"));
        assert_eq!(
            decode_rex_pane_size(br#"{"columns":120,"rows":40}"#),
            Some(PaneSize { columns: 120, rows: 40 })
        );
        // Reject out-of-bounds pane size.
        assert_eq!(decode_rex_pane_size(br#"{"columns":0,"rows":40}"#), None);
        assert_eq!(decode_rex_pane_size(br#"{"columns":9999,"rows":40}"#), None);
    }

    #[test]
    fn rfc3339_timestamp_parser_handles_valid_and_malformed_inputs() {
        assert_eq!(parse_rfc3339_to_epoch_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_to_epoch_ms("1970-01-01T00:00:01.25Z"),
            Some(1_250)
        );
        assert_eq!(parse_rfc3339_to_epoch_ms("not-a-timestamp"), None);
        assert_eq!(parse_rfc3339_to_epoch_ms("2026-13-01T00:00:00Z"), None);
    }
}
