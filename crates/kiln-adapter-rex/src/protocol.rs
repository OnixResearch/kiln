//! Pure functional core for Rex (by Superlogical) CLI/API rev 31 and terminal protocols.
//!
//! Zero I/O, zero `unsafe`, zero secret leakage (OSC 7577 `command`/`env` flags
//! are never copied into wire DTOs — only the redacted `program` basename).

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// Hard maximum byte length of a Rex block ID (`block:<uuid>`).
pub const MAX_REX_BLOCK_ID_BYTES: usize = 128;
/// Hard maximum number of Rex sessions inspected per host listing.
pub const MAX_REX_SESSIONS: usize = 64;
/// Hard maximum number of Rex terminal blocks returned per host listing.
pub const MAX_REX_PANES: usize = 256;
/// Hard maximum number of listening TCP ports reported per block.
pub const MAX_REX_PORTS: usize = 16;
/// Maximum number of Rex blocks enriched via per-block API calls per listing.
pub const MAX_REX_ENRICHED_BLOCKS: usize = 32;
/// Maximum pane dimension in cells.
pub const MAX_REX_PANE_CELLS: u16 = 500;
/// Maximum text bytes accepted by `rex send`.
pub const MAX_REX_TEXT_BYTES: usize = 4_096;
/// Maximum key tokens accepted by `rex send-key`.
pub const MAX_REX_KEYS: usize = 64;
/// Maximum byte length of one key token passed to `rex send-key`.
pub const MAX_REX_KEY_BYTES: usize = 32;
/// Rex terminal block creator identifier (`com.superlogical.terminal`).
pub const REX_TERMINAL_CREATOR: &str = "com.superlogical.terminal";
/// Global flag preventing read probes from starting a stopped Rex server.
pub const REX_NO_AUTOSTART_FLAG: &str = "--autostart=false";

const MAX_LABEL_BYTES: usize = 128;
const MAX_PATH_BYTES: usize = 1_024;
const MAX_TITLE_BYTES: usize = 512;

/// Validate a Rex block handle (`block:<alphanumeric-or-hyphen>`).
#[must_use]
pub fn is_rex_block_id(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_REX_BLOCK_ID_BYTES {
        return false;
    }
    raw.strip_prefix("block:").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Validate a Rex server address/label (`-S <server>`).
#[must_use]
pub fn is_valid_rex_server(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= MAX_LABEL_BYTES
        && !s.starts_with('-')
        && !s.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Validate literal text sent to a Rex block via `rex send`.
///
/// # Errors
/// Returns a diagnostic if `text` is empty, oversized, or contains NUL bytes.
pub fn validate_rex_text(text: &str) -> Result<(), String> {
    if text.is_empty() || text.len() > MAX_REX_TEXT_BYTES {
        return Err(format!(
            "rex send text must be 1..={MAX_REX_TEXT_BYTES} bytes"
        ));
    }
    if text.contains('\0') {
        return Err("rex send text must not contain NUL bytes".to_owned());
    }
    Ok(())
}

/// Validate key tokens sent to a Rex block via `rex send-key`.
///
/// # Errors
/// Returns a diagnostic if `keys` is empty, oversized, or contains unsafe tokens.
pub fn validate_rex_keys(keys: &[String]) -> Result<(), String> {
    if keys.is_empty() || keys.len() > MAX_REX_KEYS {
        return Err(format!("rex send-key expects 1..={MAX_REX_KEYS} keys"));
    }
    for key in keys {
        if key.is_empty()
            || key.len() > MAX_REX_KEY_BYTES
            || key.starts_with('-')
            || key
                .bytes()
                .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        {
            return Err("invalid rex key token".to_owned());
        }
    }
    Ok(())
}

/// Prefix global `rex` CLI flags: `--autostart=false`, plus `-S <server>` when remote.
#[must_use]
pub fn rex_global_args(server: Option<&str>) -> Vec<String> {
    let mut args = vec![REX_NO_AUTOSTART_FLAG.to_owned()];
    if let Some(target) = server.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-S".to_owned());
        args.push(target.to_owned());
    }
    args
}

#[must_use]
pub fn rex_server_status_args() -> Vec<String> {
    vec![
        "server".to_owned(),
        "status".to_owned(),
        "--json".to_owned(),
    ]
}

#[must_use]
pub fn rex_ls_sessions_args() -> Vec<String> {
    vec!["ls".to_owned(), "--json".to_owned()]
}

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

#[must_use]
pub fn rex_block_call_args(session_id: Option<&str>, block_id: &str, method: &str) -> Vec<String> {
    let mut args = vec!["block".to_owned(), "call".to_owned()];
    if let Some(sid) = session_id {
        args.push("-s".to_owned());
        args.push(sid.to_owned());
    }
    args.push("-b".to_owned());
    args.push(block_id.to_owned());
    args.push(method.to_owned());
    args
}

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

#[must_use]
pub fn rex_send_keys_args(block_id: &str, keys: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(keys.len().saturating_add(3));
    args.push("send-key".to_owned());
    args.push("-b".to_owned());
    args.push(block_id.to_owned());
    args.extend(keys.iter().cloned());
    args
}

#[must_use]
pub fn rex_interrupt_args(block_id: &str) -> Vec<String> {
    vec![
        "send-key".to_owned(),
        "-b".to_owned(),
        block_id.to_owned(),
        "ctrl+c".to_owned(),
    ]
}

#[must_use]
pub fn rex_close_block_args(block_id: &str) -> Vec<String> {
    vec!["block".to_owned(), "close".to_owned(), block_id.to_owned()]
}

#[must_use]
pub fn rex_stream_args(server: Option<&str>, block_id: &str) -> Vec<String> {
    let mut args = rex_global_args(server);
    args.push("block".to_owned());
    args.push("stream".to_owned());
    args.push(block_id.to_owned());
    args
}

#[must_use]
pub fn rex_events_args(server: Option<&str>) -> Vec<String> {
    let mut args = rex_global_args(server);
    args.push("events".to_owned());
    args.push("--all".to_owned());
    args.push("--json".to_owned());
    args
}

#[must_use]
pub fn rex_run_args(cwd: &str, label: &str, command: &[String]) -> Vec<String> {
    let mut args = Vec::with_capacity(command.len().saturating_add(9));
    args.push("run".to_owned());
    args.push("--shell=none".to_owned());
    args.push("--focus=false".to_owned());
    args.push("--cwd".to_owned());
    args.push(cwd.to_owned());
    args.push("--label".to_owned());
    args.push(label.to_owned());
    args.push("--json".to_owned());
    args.push("--".to_owned());
    args.extend(command.iter().cloned());
    args
}

/// Program execution state reported by Rex OSC 7501 `program_status`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RexProgramState {
    Idle,
    Working,
    Blocked,
    Done,
    Error,
    Unknown,
}

impl RexProgramState {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Blocked => "blocked",
            Self::Done => "done",
            Self::Error => "error",
            Self::Unknown => "unknown",
        }
    }
}

/// Terminal viewport dimensions reported by `com.superlogical.terminal.size`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RexPaneSize {
    pub columns: u16,
    pub rows: u16,
}

/// Enriched Rex terminal block snapshot carrying full OSC 7501, OSC 7577 (redacted),
/// OSC 7, listening TCP ports, and foreground process telemetry.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RexPane {
    pub block_id: String,
    pub session_id: String,
    pub session_label: String,
    pub window_id: Option<String>,
    pub label: Option<String>,
    pub focused: bool,
    pub status: Option<RexProgramState>,
    pub status_kind: Option<String>,
    pub status_msg: Option<String>,
    pub status_progress: Option<u8>,
    pub status_ms: Option<u64>,
    pub status_records_count: Option<u16>,
    pub osc7501_reported: bool,
    pub app: Option<String>,
    pub title_stripped: Option<String>,
    pub cwd: Option<String>,
    pub foreground_cwd: Option<String>,
    pub foreground_cmd: Option<String>,
    pub listening_ports: Vec<u16>,
    /// Safe redacted basename from OSC 7577 `program_resume_records` (never argv secrets or env).
    pub resume_program: Option<String>,
}

/// Summary returned by `rex server status`.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize)]
pub struct RexServerStatus {
    #[serde(default)]
    pub endpoint: String,
    #[serde(default)]
    pub rex_version: String,
    #[serde(default)]
    pub api_revision: u32,
    #[serde(default)]
    pub session_count: usize,
    #[serde(default)]
    pub host_id: String,
}

/// Parsed event emitted by `rex events --all --json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RexEvent {
    SessionCreated { session_id: String },
    SessionDestroyed { session_id: String },
    ProgramStatusChanged { block_id: Option<String> },
    ProgramResumeChanged { block_id: Option<String> },
    PortsChanged { block_id: Option<String> },
    TitleChanged { block_id: Option<String> },
    PwdChanged { block_id: Option<String> },
    ProcessChanged { block_id: Option<String> },
    Other { event_type: String },
}

#[derive(Debug, Deserialize)]
struct RawRexEvent {
    #[serde(rename = "type")]
    event_type: String,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    block_id: Option<String>,
}

/// Parse one NDJSON event line from `rex events --all --json`.
#[must_use]
pub fn parse_rex_event_line(line: &str) -> Option<RexEvent> {
    let raw: RawRexEvent = serde_json::from_str(line.trim()).ok()?;
    let ev = match raw.event_type.as_str() {
        "session_created" => RexEvent::SessionCreated {
            session_id: raw.session_id.unwrap_or_default(),
        },
        "session_destroyed" => RexEvent::SessionDestroyed {
            session_id: raw.session_id.unwrap_or_default(),
        },
        "program_status_changed" => RexEvent::ProgramStatusChanged {
            block_id: raw.block_id,
        },
        "program_resume_changed" => RexEvent::ProgramResumeChanged {
            block_id: raw.block_id,
        },
        "ports_changed" => RexEvent::PortsChanged {
            block_id: raw.block_id,
        },
        "title_changed" => RexEvent::TitleChanged {
            block_id: raw.block_id,
        },
        "pwd_changed" => RexEvent::PwdChanged {
            block_id: raw.block_id,
        },
        "process" | "process_changed" => RexEvent::ProcessChanged {
            block_id: raw.block_id,
        },
        other => RexEvent::Other {
            event_type: other.to_owned(),
        },
    };
    Some(ev)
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

/// Decode `rex server status` JSON.
///
/// # Errors
/// Returns a diagnostic if stdout is not a valid server status object.
pub fn decode_rex_server_status(stdout: &[u8]) -> Result<RexServerStatus, String> {
    serde_json::from_slice(stdout).map_err(|_| "rex server status response is malformed".to_owned())
}

/// Decode `rex ls --json` into bounded [`RexSessionItem`] entries.
///
/// # Errors
/// Returns a diagnostic if stdout is malformed JSON.
pub fn decode_rex_sessions(stdout: &[u8]) -> Result<Vec<RexSessionItem>, String> {
    let parsed: RexSessionsResponse = serde_json::from_slice(stdout)
        .map_err(|_| "rex ls --json response is malformed".to_owned())?;
    let mut sessions = parsed.sessions.unwrap_or_default();
    if sessions.len() > MAX_REX_SESSIONS {
        sessions.truncate(MAX_REX_SESSIONS);
    }
    Ok(sessions)
}

/// Decode `session.list_blocks` JSON into terminal [`RexBlockItem`] entries.
///
/// Non-terminal Rex block plugins (e.g. `com.superlogical.tunnel`) are filtered out.
///
/// # Errors
/// Returns a diagnostic if stdout is malformed JSON.
pub fn decode_rex_terminal_blocks(stdout: &[u8]) -> Result<Vec<RexBlockItem>, String> {
    let parsed: RexBlocksResponse = serde_json::from_slice(stdout)
        .map_err(|_| "rex session.list_blocks response is malformed".to_owned())?;
    let blocks = parsed
        .blocks
        .unwrap_or_default()
        .into_iter()
        .filter(|b| {
            b.block_id.as_deref().is_some_and(is_rex_block_id)
                && b.creator_name
                    .as_deref()
                    .is_none_or(|c| c == REX_TERMINAL_CREATOR)
        })
        .take(MAX_REX_PANES)
        .collect();
    Ok(blocks)
}

/// Build a base [`RexPane`] from one session + block entry before enrichment.
#[must_use]
pub fn base_pane_from_block(session: &RexSessionItem, block: &RexBlockItem) -> RexPane {
    let block_id = block.block_id.clone().unwrap_or_default();
    let label = sanitize_text(Some(block.label.as_str()), MAX_LABEL_BYTES);
    let session_label = sanitize_text(Some(session.label.as_str()), MAX_LABEL_BYTES)
        .unwrap_or_else(|| session.session_id.clone());
    RexPane {
        block_id,
        session_id: session.session_id.clone(),
        session_label,
        window_id: block.window_id.clone(),
        label: label.clone(),
        focused: block.owner.is_some(),
        status: None,
        status_kind: None,
        status_msg: None,
        status_progress: None,
        status_ms: None,
        status_records_count: None,
        osc7501_reported: false,
        app: None,
        title_stripped: label,
        cwd: None,
        foreground_cwd: None,
        foreground_cmd: None,
        listening_ports: Vec::new(),
        resume_program: None,
    }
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

fn parse_program_state(raw: &str) -> RexProgramState {
    match raw.trim().to_ascii_lowercase().as_str() {
        "idle" => RexProgramState::Idle,
        "working" => RexProgramState::Working,
        "blocked" => RexProgramState::Blocked,
        "done" => RexProgramState::Done,
        "error" => RexProgramState::Error,
        _ => RexProgramState::Unknown,
    }
}

/// Apply `com.superlogical.terminal.program_status` (OSC 7501) JSON to `pane`.
pub fn enrich_from_program_status(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexProgramStatusResponse>(stdout) else {
        return;
    };
    if resp.records.is_empty() {
        pane.osc7501_reported = false;
        return;
    }
    pane.osc7501_reported = true;
    pane.status_records_count = u16::try_from(resp.records.len().min(usize::from(u16::MAX))).ok();
    let best = resp
        .records
        .iter()
        .min_by_key(|rec| (osc7501_state_priority(&rec.state), rec.id.is_some()));
    let Some(rec) = best else {
        return;
    };
    pane.status = Some(parse_program_state(&rec.state));
    if let Some(app) = sanitize_text(
        rec.effective_app.as_deref().or(rec.app.as_deref()),
        MAX_LABEL_BYTES,
    ) {
        pane.app = Some(app);
    }
    pane.status_kind = sanitize_text(rec.kind.as_deref(), MAX_LABEL_BYTES);
    pane.status_msg = sanitize_text(
        rec.msg.as_deref().map(strip_ansi).as_deref(),
        MAX_TITLE_BYTES,
    );
    pane.status_progress = rec.progress.map(|p| p.min(100));
    if let Some(title) = sanitize_text(
        rec.title.as_deref().map(strip_ansi).as_deref(),
        MAX_TITLE_BYTES,
    ) {
        pane.title_stripped = Some(title);
    }
    if let Some(ts) = rec
        .updated_at
        .as_deref()
        .and_then(parse_rfc3339_to_epoch_ms)
    {
        pane.status_ms = Some(ts);
    }
}

/// Apply `com.superlogical.terminal.program_resume_records` (OSC 7577) JSON to `pane`.
///
/// Only the redacted `program` basename is retained; full `command` argv and `env`
/// are deliberately ignored so secrets never cross the wire.
pub fn enrich_from_resume_records(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexResumeRecordsResponse>(stdout) else {
        return;
    };
    let chosen = resp
        .records
        .iter()
        .find(|r| r.chosen)
        .or_else(|| resp.records.first());
    if let Some(rec) = chosen {
        let cleaned = strip_ansi(&rec.program);
        let base = cleaned.rsplit('/').next().unwrap_or(&cleaned);
        pane.resume_program = sanitize_text(Some(base), MAX_LABEL_BYTES);
    }
}

/// Apply `com.superlogical.terminal.process` JSON to `pane`.
pub fn enrich_from_process(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexProcessResponse>(stdout) else {
        return;
    };
    if let Some(fg) = resp.foreground {
        if let Some(cmd) =
            sanitize_text(fg.name.as_deref().or(fg.argv0.as_deref()), MAX_LABEL_BYTES)
        {
            pane.foreground_cmd = Some(cmd.clone());
            if pane.app.is_none() {
                pane.app = Some(cmd);
            }
        }
        if let Some(cwd) = sanitize_text(fg.cwd.as_deref(), MAX_PATH_BYTES) {
            pane.foreground_cwd = Some(cwd.clone());
            if pane.cwd.is_none() {
                pane.cwd = Some(cwd);
            }
        }
    }
    if pane.cwd.is_none()
        && let Some(child_cwd) = sanitize_text(
            resp.child.as_ref().and_then(|c| c.cwd.as_deref()),
            MAX_PATH_BYTES,
        )
    {
        pane.cwd = Some(child_cwd);
    }
}

/// Apply `com.superlogical.terminal.ports` JSON to `pane` (sorted, deduped, bounded to 16).
pub fn enrich_from_ports(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexPortsResponse>(stdout) else {
        return;
    };
    pane.listening_ports = resp
        .ports
        .into_iter()
        .filter(|entry| entry.protocol.eq_ignore_ascii_case("tcp") && entry.port > 0)
        .map(|entry| entry.port)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .take(MAX_REX_PORTS)
        .collect();
}

const fn hex_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

const fn is_control_char(ch: char) -> bool {
    matches!(ch as u32, 0x00..=0x1F | 0x7F | 0x80..=0x9F)
}

/// Decode an OSC 7 working-directory URI (`file://hostname/abs/path`) or plain
/// absolute path (as returned by Rex `com.superlogical.terminal.pwd`).
///
/// Rejects control characters, malformed percent-escapes, and relative paths.
#[must_use]
pub fn parse_osc7_pwd(raw: &str) -> Option<String> {
    const MAX_PWD_BYTES: usize = 1_024;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PWD_BYTES || trimmed.chars().any(is_control_char) {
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
    if !decoded.starts_with('/') || decoded.chars().any(is_control_char) {
        return None;
    }
    Some(decoded)
}

/// Apply `com.superlogical.terminal.pwd` (OSC 7) JSON to `pane`.
pub fn enrich_from_pwd(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexPwdResponse>(stdout) else {
        return;
    };
    if let Some(decoded) = resp.pwd.as_deref().and_then(parse_osc7_pwd) {
        if pane.cwd.is_none() {
            pane.cwd = Some(decoded.clone());
        }
        if pane.foreground_cwd.is_none() {
            pane.foreground_cwd = Some(decoded);
        }
    }
}

/// Apply `com.superlogical.terminal.title` JSON to `pane` (ANSI-stripped only).
pub fn enrich_from_title(pane: &mut RexPane, stdout: &[u8]) {
    let Ok(resp) = serde_json::from_slice::<RexTitleResponse>(stdout) else {
        return;
    };
    if pane.title_stripped.is_none() {
        pane.title_stripped = sanitize_text(Some(&strip_ansi(&resp.title)), MAX_TITLE_BYTES);
    }
}

/// Decode `com.superlogical.terminal.size` JSON into a bounded [`RexPaneSize`].
#[must_use]
pub fn decode_pane_size(stdout: &[u8]) -> Option<RexPaneSize> {
    let resp: RexSizeResponse = serde_json::from_slice(stdout).ok()?;
    let columns = u16::try_from(resp.columns?)
        .ok()
        .filter(|&c| (1..=MAX_REX_PANE_CELLS).contains(&c))?;
    let rows = u16::try_from(resp.rows?)
        .ok()
        .filter(|&r| (1..=MAX_REX_PANE_CELLS).contains(&r))?;
    Some(RexPaneSize { columns, rows })
}

fn sanitize_text(raw: Option<&str>, max_bytes: usize) -> Option<String> {
    let raw = raw?;
    let mut out = String::with_capacity(raw.len().min(max_bytes));
    for ch in raw.chars() {
        if ch.is_control() {
            continue;
        }
        if out.len().saturating_add(ch.len_utf8()) > max_bytes {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn strip_ansi(raw: &str) -> String {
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

fn parse_fixed_ascii_u64(raw: &str, width: usize) -> Option<u64> {
    if raw.len() != width || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn days_in_month(year: i64, month: i64) -> Option<i64> {
    let is_leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => Some(31),
        4 | 6 | 9 | 11 => Some(30),
        2 if is_leap => Some(29),
        2 => Some(28),
        _ => None,
    }
}

/// Pure RFC 3339 UTC timestamp parser (`YYYY-MM-DDTHH:MM:SS[.frac]Z`) -> Unix epoch ms.
#[must_use]
pub fn parse_rfc3339_to_epoch_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d_parts = date.split('-');
    let year_u = parse_fixed_ascii_u64(d_parts.next()?, 4)?;
    let month_u = parse_fixed_ascii_u64(d_parts.next()?, 2)?;
    let day_u = parse_fixed_ascii_u64(d_parts.next()?, 2)?;
    if d_parts.next().is_some() {
        return None;
    }
    let year = i64::try_from(year_u).ok()?;
    let month = i64::try_from(month_u).ok()?;
    let day = i64::try_from(day_u).ok()?;
    let max_day = days_in_month(year, month)?;
    if !(1970..=9999).contains(&year) || !(1..=max_day).contains(&day) {
        return None;
    }
    let time_z = rest.strip_suffix('Z')?;
    let (hms, frac) = match time_z.split_once('.') {
        Some((t, f)) => (t, Some(f)),
        None => (time_z, None),
    };
    let mut t_parts = hms.split(':');
    let hour = parse_fixed_ascii_u64(t_parts.next()?, 2)?;
    let min = parse_fixed_ascii_u64(t_parts.next()?, 2)?;
    let sec = parse_fixed_ascii_u64(t_parts.next()?, 2)?;
    if t_parts.next().is_some() || hour > 23 || min > 59 || sec > 60 {
        return None;
    }
    let ms = match frac {
        Some(f) if !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()) => {
            let mut val = 0u64;
            for idx in 0..3 {
                let digit = f.as_bytes().get(idx).map_or(0, |b| u64::from(b - b'0'));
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
    use super::*;

    #[test]
    fn rex_block_ids_and_arg_builders_match_rex_v1_contract() {
        assert!(is_rex_block_id(
            "block:01234567-89ab-cdef-0123-456789abcde1"
        ));
        assert!(!is_rex_block_id("t11"));
        assert!(!is_rex_block_id("w1:p1"));
        assert!(!is_rex_block_id("block:"));
        assert!(!is_rex_block_id("block:../escape"));

        assert_eq!(rex_global_args(None), vec!["--autostart=false"]);
        assert_eq!(
            rex_global_args(Some("aspen3")),
            vec!["--autostart=false", "-S", "aspen3"]
        );
        assert_eq!(
            rex_events_args(Some("aspen3")),
            vec![
                "--autostart=false",
                "-S",
                "aspen3",
                "events",
                "--all",
                "--json"
            ]
        );
        assert_eq!(
            rex_stream_args(None, "block:abc"),
            vec!["--autostart=false", "block", "stream", "block:abc"]
        );
    }

    #[test]
    fn rex_protocol_decoders_handle_osc7501_osc7577_osc7_ports_process_and_events() {
        let sessions = decode_rex_sessions(
            br#"{"sessions":[{"session_id":"session:1111","label":"kiln-dev"}]}"#,
        )
        .unwrap_or_else(|e| unreachable!("{e}"));
        let session = sessions.first().unwrap_or_else(|| unreachable!());
        let blocks = decode_rex_terminal_blocks(
            br#"{
                "blocks": [
                    {
                        "block_id": "block:01234567-89ab-cdef-0123-456789abcde1",
                        "label": "agent-1",
                        "creator_name": "com.superlogical.terminal",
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
        .unwrap_or_else(|e| unreachable!("{e}"));
        assert_eq!(blocks.len(), 1);
        let mut pane =
            base_pane_from_block(session, blocks.first().unwrap_or_else(|| unreachable!()));

        enrich_from_program_status(
            &mut pane,
            br#"{
                "records": [
                    {"state":"working","app":"claude","progress":40,"updated_at":"2026-12-03T19:25:11Z"},
                    {"id":"build/test","state":"blocked","kind":"permission","effective_app":"claude","title":"Run tests","msg":"Approve cargo test?","progress":75,"updated_at":"2026-12-03T19:25:12.250Z"}
                ]
            }"#,
        );
        assert_eq!(pane.status, Some(RexProgramState::Blocked));
        assert_eq!(pane.app.as_deref(), Some("claude"));
        assert_eq!(pane.status_kind.as_deref(), Some("permission"));
        assert_eq!(pane.status_msg.as_deref(), Some("Approve cargo test?"));
        assert_eq!(pane.status_progress, Some(75));
        assert_eq!(pane.status_records_count, Some(2));
        assert!(pane.osc7501_reported);

        enrich_from_resume_records(
            &mut pane,
            br#"{"records":[{"chosen":true,"program":"/usr/bin/claude","command":["/usr/bin/claude","--token","SECRET"],"env":["KEY=SECRET"],"owner":{"pid":9,"name":"claude"},"reported_at":"2026-12-03T19:25:10Z"}]}"#,
        );
        assert_eq!(pane.resume_program.as_deref(), Some("claude"));

        enrich_from_ports(
            &mut pane,
            br#"{"status":"ok","ports":[{"port":8095,"address":"127.0.0.1","protocol":"tcp","first_seen_at":"2026-12-03T19:25:10Z"},{"port":3000,"address":"::1","protocol":"tcp","first_seen_at":"2026-12-03T19:25:10Z"},{"port":5353,"address":"0.0.0.0","protocol":"udp","first_seen_at":"2026-12-03T19:25:10Z"}],"processes":[]}"#,
        );
        assert_eq!(pane.listening_ports, vec![3000, 8095]);

        enrich_from_pwd(
            &mut pane,
            br#"{"pwd":"file://britton-desktop/home/brittonr/my%20repo"}"#,
        );
        assert_eq!(pane.cwd.as_deref(), Some("/home/brittonr/my repo"));

        enrich_from_process(
            &mut pane,
            br#"{"foreground":{"name":"cargo","cwd":"/home/brittonr/git/kiln"}}"#,
        );
        assert_eq!(pane.foreground_cmd.as_deref(), Some("cargo"));

        assert_eq!(
            decode_pane_size(br#"{"columns":120,"rows":40}"#),
            Some(RexPaneSize {
                columns: 120,
                rows: 40
            })
        );
        assert_eq!(decode_pane_size(br#"{"columns":0,"rows":40}"#), None);

        // Event stream decoding (positive + negative).
        assert_eq!(
            parse_rex_event_line(r#"{"type":"program_status_changed","block_id":"block:1"}"#),
            Some(RexEvent::ProgramStatusChanged {
                block_id: Some("block:1".to_owned())
            })
        );
        assert_eq!(
            parse_rex_event_line(r#"{"type":"program_resume_changed","block_id":"block:1"}"#),
            Some(RexEvent::ProgramResumeChanged {
                block_id: Some("block:1".to_owned())
            })
        );
        assert_eq!(
            parse_rex_event_line(r#"{"type":"ports_changed","block_id":"block:1"}"#),
            Some(RexEvent::PortsChanged {
                block_id: Some("block:1".to_owned())
            })
        );
        assert_eq!(parse_rex_event_line("not json"), None);

        // ChaosControl regression: impossible Gregorian dates and malformed widths must be rejected.
        for bad in [
            "2026-02-29T00:00:00Z",
            "2026-02-30T00:00:00Z",
            "2026-02-31T00:00:00Z",
            "2026-04-31T00:00:00Z",
            "1900-02-29T00:00:00Z",
            "2026-2-5T00:00:00Z",
            "+2026-01-01T00:00:00Z",
        ] {
            assert_eq!(
                parse_rfc3339_to_epoch_ms(bad),
                None,
                "invalid RFC3339 date must be rejected: {bad}"
            );
        }
        assert!(parse_rfc3339_to_epoch_ms("2024-02-29T00:00:00Z").is_some());
        assert!(parse_rfc3339_to_epoch_ms("2000-02-29T00:00:00Z").is_some());
    }
}
