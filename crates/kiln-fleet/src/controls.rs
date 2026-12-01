//! Pure operator control transitions, query validators, pane sanitization,
//! machine census projection, and bounded persistence for fleet controls.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use durable_file_publication::core::{
    DurabilityMode, PublicationDisposition, PublicationRequest, ReplacementMode,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
use durable_file_publication::shell::LinuxDirectory;
use durable_file_publication::shell::{StageNameSource, publish_one_file};

use kiln_adapter_herdr::client::MAX_READ_LINES;
use kiln_adapter_herdr::{HerdrMachine, MachineLoad, Occupancy};
use kiln_fleet_core::wire_types::HcConnectionId;
use kiln_fleet_core::{ClaimState, FOREIGN_CLAIM_STALE_MS, FleetClaim, ForeignClaim};
use kiln_types::ContentId;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::read_bounded;

pub const CONTROLS_SCHEMA: &str = "kiln.fleet-controls.v1";
pub const MAX_CONTROLS_BYTES: u64 = 256 * 1_024;
const CONTROLS_FILE_MODE: u32 = 0o600;
const CONTROLS_STAGE_ATTEMPTS: usize = 16;
pub const MAX_REASON_BYTES: usize = 400;
pub const MAX_REQUEST_ID_BYTES: usize = 128;
pub const MAX_RECORDED_REQUEST_IDS: usize = 256;
pub const DEFAULT_PANE_LINES: u32 = 200;
pub const MAX_PANE_LINES: u32 = MAX_READ_LINES;
pub const MAX_PANE_TEXT_BYTES: usize = 128 * 1_024;
pub const MAX_EXPIRED_CLAIMS: usize = 100;
pub const MAX_DEFERRED_ITEMS: usize = 32;

/// Recorded drain state for a single fleet machine.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DrainRecord {
    pub draining: bool,
    pub reason: Option<String>,
    pub updated_at_ms: u64,
    pub updated_by: String,
}

/// Persisted global dispatch pause state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DispatchPauseState {
    pub paused: bool,
    pub reason: Option<String>,
    pub paused_at_ms: Option<u64>,
    pub paused_by: Option<String>,
}

/// Idempotency record for an operator mutation with a `request_id`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordedRequest {
    pub key: String,
    pub payload_hash: String,
    pub response: Value,
}

/// Pure operator-control state persisted beside the fleet store.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FleetControls {
    pub schema: String,
    pub dispatch_pause: DispatchPauseState,
    pub drained_machines: BTreeMap<String, DrainRecord>,
    #[serde(default)]
    pub recent_requests: Vec<RecordedRequest>,
}

impl Default for FleetControls {
    fn default() -> Self {
        Self {
            schema: CONTROLS_SCHEMA.to_owned(),
            dispatch_pause: DispatchPauseState::default(),
            drained_machines: BTreeMap::new(),
            recent_requests: Vec::new(),
        }
    }
}

/// One deferred work candidate observed during a dispatch tick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeferredItem {
    pub work: Option<String>,
    pub reason: String,
}

/// Bounded summary of the most recent dispatch tick.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TickSummary {
    pub ticked_at_ms: u64,
    pub free_slots: u32,
    pub planned_count: usize,
    pub performed_count: usize,
    pub deferred_count: usize,
    pub deferred: Vec<DeferredItem>,
    pub deferral_counts: BTreeMap<String, usize>,
}

/// Parsed `?include=` selector for `GET /v1/claims`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClaimsInclude {
    pub foreign: bool,
    pub expired: bool,
}

/// Bounded, ANSI-stripped plain-text pane transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SanitizedPane {
    pub lines: Vec<String>,
    pub text: String,
    pub line_count: usize,
    pub truncated: bool,
}

/// Conflict returned when a `request_id` is reused with a different payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestIdConflict;

impl FleetControls {
    /// Whether `machine` is currently marked draining.
    #[must_use]
    pub fn is_draining(&self, machine: &str) -> bool {
        self.drained_machines
            .get(machine)
            .is_some_and(|record| record.draining)
    }

    /// Drain record for `machine`, if currently draining.
    #[must_use]
    pub fn drain_record(&self, machine: &str) -> Option<&DrainRecord> {
        self.drained_machines
            .get(machine)
            .filter(|record| record.draining)
    }

    /// Sorted labels of currently draining machines.
    #[must_use]
    pub fn draining_machines(&self) -> Vec<String> {
        self.drained_machines
            .iter()
            .filter(|(_, record)| record.draining)
            .map(|(machine, _)| machine.clone())
            .collect()
    }

    /// Set or clear drain state on `machine`.
    pub fn set_machine_drain(
        &mut self,
        machine: &str,
        draining: bool,
        reason: Option<String>,
        actor: &str,
        now_ms: u64,
    ) {
        if draining {
            self.drained_machines.insert(
                machine.to_owned(),
                DrainRecord {
                    draining: true,
                    reason,
                    updated_at_ms: now_ms,
                    updated_by: actor.to_owned(),
                },
            );
        } else {
            self.drained_machines.remove(machine);
        }
    }

    /// Set or clear global dispatch pause state.
    pub fn set_dispatch_pause(
        &mut self,
        paused: bool,
        reason: Option<String>,
        actor: &str,
        now_ms: u64,
    ) {
        if paused {
            self.dispatch_pause = DispatchPauseState {
                paused: true,
                reason,
                paused_at_ms: Some(now_ms),
                paused_by: Some(actor.to_owned()),
            };
        } else {
            self.dispatch_pause = DispatchPauseState::default();
        }
    }

    /// Look up a prior idempotent request by `(key, payload_hash)`.
    ///
    /// # Errors
    /// Returns [`RequestIdConflict`] when `key` was already recorded with a
    /// different payload hash.
    pub fn lookup_request(
        &self,
        key: &str,
        payload_hash: &str,
    ) -> Result<Option<&Value>, RequestIdConflict> {
        let Some(existing) = self.recent_requests.iter().find(|entry| entry.key == key) else {
            return Ok(None);
        };
        if existing.payload_hash == payload_hash {
            Ok(Some(&existing.response))
        } else {
            Err(RequestIdConflict)
        }
    }

    /// Record a completed idempotent request, evicting the oldest entries past
    /// [`MAX_RECORDED_REQUEST_IDS`].
    pub fn record_request(&mut self, key: String, payload_hash: String, response: Value) {
        if self.recent_requests.iter().any(|entry| entry.key == key) {
            return;
        }
        self.recent_requests.push(RecordedRequest {
            key,
            payload_hash,
            response,
        });
        if self.recent_requests.len() > MAX_RECORDED_REQUEST_IDS {
            let excess = self
                .recent_requests
                .len()
                .saturating_sub(MAX_RECORDED_REQUEST_IDS);
            self.recent_requests.drain(..excess);
        }
    }
}

/// Validate an optional operator reason: non-empty after trim, bounded, no
/// control characters.
///
/// # Errors
/// Returns a bounded diagnostic if the reason is empty or malformed.
pub fn validate_reason(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("reason must not be empty".to_owned());
    }
    if trimmed.len() > MAX_REASON_BYTES {
        return Err(format!("reason exceeds {MAX_REASON_BYTES} bytes"));
    }
    if trimmed.chars().any(char::is_control) {
        return Err("reason must not contain control characters".to_owned());
    }
    Ok(Some(trimmed.to_owned()))
}

/// Validate an optional idempotency `request_id`: bounded ASCII graphic token.
///
/// # Errors
/// Returns a bounded diagnostic if the token is empty, oversized or contains
/// whitespace/control characters.
pub fn validate_request_id(raw: Option<&str>) -> Result<Option<String>, String> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    if raw.is_empty() || raw.len() > MAX_REQUEST_ID_BYTES {
        return Err(format!(
            "request_id must be 1..={MAX_REQUEST_ID_BYTES} bytes"
        ));
    }
    if !raw.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err("request_id must contain only ASCII graphic characters".to_owned());
    }
    Ok(Some(raw.to_owned()))
}

/// Deterministic BLAKE3 digest of a JSON value for request idempotency checks.
#[must_use]
pub fn payload_hash(value: &Value) -> String {
    blake3::hash(value.to_string().as_bytes())
        .to_hex()
        .to_string()
}

/// Parse `?include=foreign,expired` on `GET /v1/claims`.
///
/// # Errors
/// Rejects empty queries, unknown parameters, empty/duplicate tokens, and
/// unknown include values.
pub fn parse_claims_query(query: Option<&str>) -> Result<ClaimsInclude, &'static str> {
    let Some(raw) = query else {
        return Ok(ClaimsInclude::default());
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let Some((key, value)) = raw.split_once('=') else {
        return Err("malformed query parameter");
    };
    if key != "include" || value.contains('&') {
        return Err("only optional include=foreign,expired is accepted on claims route");
    }
    if value.is_empty() {
        return Err("include must name foreign and/or expired");
    }
    let mut parsed = ClaimsInclude::default();
    for token in value.split(',') {
        match token {
            "foreign" => {
                if parsed.foreign {
                    return Err("duplicate include token: foreign");
                }
                parsed.foreign = true;
            }
            "expired" => {
                if parsed.expired {
                    return Err("duplicate include token: expired");
                }
                parsed.expired = true;
            }
            _ => return Err("include accepts only foreign and expired"),
        }
    }
    Ok(parsed)
}

/// Parse `?lines=N` on `GET /v1/attempts/{id}/pane`.
///
/// # Errors
/// Rejects malformed queries, unknown parameters, and counts outside
/// `1..=MAX_PANE_LINES`.
pub fn parse_pane_lines_query(query: Option<&str>) -> Result<u32, &'static str> {
    let Some(raw) = query else {
        return Ok(DEFAULT_PANE_LINES);
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let Some((key, value)) = raw.split_once('=') else {
        return Err("malformed query parameter");
    };
    if key != "lines" || value.contains('&') {
        return Err("only optional lines=<1..=1000> is accepted on pane route");
    }
    parse_lines_value(value)
}

fn parse_lines_value(value: &str) -> Result<u32, &'static str> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err("lines must be a positive integer");
    }
    let lines = value
        .parse::<u32>()
        .map_err(|_| "lines must be within 1..=1000")?;
    if !(1..=MAX_PANE_LINES).contains(&lines) {
        return Err("lines must be within 1..=1000");
    }
    Ok(lines)
}

/// What a Herdr window capture returns.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowCaptureFormat {
    /// The ANSI-stripped recent transcript.
    Text,
    /// The visible screen with its escapes, for the read-only viewer.
    Ansi,
}

/// A validated Herdr window capture query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowCaptureQuery {
    pub lines: u32,
    pub format: WindowCaptureFormat,
}

/// Parse the window capture query: optional `lines=N`, and optionally
/// `format=text`, or `format=ansi` together with `source=visible`, in any
/// order and each at most once.
///
/// # Errors
/// Rejects malformed, repeated or unknown parameters, counts outside
/// `1..=MAX_PANE_LINES`, and any source without `format=ansi` or the reverse.
pub fn parse_window_capture_query(query: Option<&str>) -> Result<WindowCaptureQuery, &'static str> {
    let (parsed, connection) = parse_window_capture_query_with_connection(query)?;
    if connection.is_some() {
        return Err("capture accepts only lines, format and source, each once");
    }
    Ok(parsed)
}

/// Parse the window capture query including optional `connection=<id>`.
///
/// # Errors
/// Rejects malformed, repeated or unknown parameters, invalid `connection` IDs,
/// counts outside `1..=MAX_PANE_LINES`, and any source without `format=ansi` or the reverse.
pub fn parse_window_capture_query_with_connection(
    query: Option<&str>,
) -> Result<(WindowCaptureQuery, Option<String>), &'static str> {
    let Some(raw) = query else {
        return Ok((
            WindowCaptureQuery {
                lines: DEFAULT_PANE_LINES,
                format: WindowCaptureFormat::Text,
            },
            None,
        ));
    };
    if raw.is_empty() {
        return Err("query must not be empty");
    }
    let (mut lines, mut format, mut visible, mut connection) = (None, None, false, None);
    for pair in raw.split('&') {
        let Some((key, value)) = pair.split_once('=') else {
            return Err("malformed query parameter");
        };
        match key {
            "lines" if lines.is_none() => lines = Some(parse_lines_value(value)?),
            "format" if format.is_none() => {
                format = Some(match value {
                    "text" => WindowCaptureFormat::Text,
                    "ansi" => WindowCaptureFormat::Ansi,
                    _ => return Err("format must be text or ansi"),
                });
            }
            "source" if !visible => {
                if value != "visible" {
                    return Err("source must be visible");
                }
                visible = true;
            }
            "connection" if connection.is_none() => {
                let parsed = HcConnectionId::parse(value)
                    .map_err(|_| "connection must be a valid hc connection identifier")?;
                connection = Some(parsed.into_inner());
            }
            _ => {
                return Err("capture accepts only lines, format, source and connection, each once");
            }
        }
    }
    let format = format.unwrap_or(WindowCaptureFormat::Text);
    if (format == WindowCaptureFormat::Ansi) != visible {
        return Err("format=ansi requires source=visible, and source requires format=ansi");
    }
    Ok((
        WindowCaptureQuery {
            lines: lines.unwrap_or(DEFAULT_PANE_LINES),
            format,
        },
        connection,
    ))
}

/// Strip ANSI escape sequences and control characters, keeping at most the
/// trailing `max_lines` lines and at most `max_bytes` bytes (retaining the
/// trailing lines or trailing suffix on single-line overflow).
#[must_use]
pub fn sanitize_pane_output(raw: &str, max_lines: u32, max_bytes: usize) -> SanitizedPane {
    let cleaned = strip_ansi_and_controls(raw);
    bound_trailing_lines(
        cleaned.lines().map(str::to_owned).collect(),
        max_lines,
        max_bytes,
        "\n",
    )
}

/// Bound a visible-screen ANSI snapshot without interpreting it: at most the
/// trailing `max_lines` rows and `max_bytes` bytes, rows joined by CR LF.
/// Both multi-line and single-line overflow keep the trailing rows or trailing
/// suffix (advancing single-line cuts past any partial escape sequence so
/// broken CSI/OSC tails never appear as literal text). Note that dropping
/// leading rows or bytes may drop earlier SGR attributes. Escapes stay for the
/// viewer, which treats them only as terminal state.
#[must_use]
pub fn bound_ansi_output(raw: &str, max_lines: u32, max_bytes: usize) -> SanitizedPane {
    bound_trailing_lines(
        raw.lines().map(str::to_owned).collect(),
        max_lines,
        max_bytes,
        "\r\n",
    )
}

fn bound_trailing_lines(
    all_lines: Vec<String>,
    max_lines: u32,
    max_bytes: usize,
    separator: &str,
) -> SanitizedPane {
    let max_lines = usize::try_from(max_lines).unwrap_or(usize::MAX).max(1);
    let mut truncated = all_lines.len() > max_lines;
    let start = all_lines.len().saturating_sub(max_lines);
    let mut lines: Vec<String> = all_lines.into_iter().skip(start).collect();

    let joined_len = |slice: &[String]| -> usize {
        if slice.is_empty() {
            0
        } else {
            slice.iter().map(String::len).sum::<usize>()
                + slice.len().saturating_sub(1) * separator.len()
        }
    };
    while joined_len(&lines) > max_bytes && lines.len() > 1 {
        lines.remove(0);
        truncated = true;
    }
    if let [only] = lines.as_mut_slice()
        && only.len() > max_bytes
    {
        *only = trailing_safe_slice(only, max_bytes).to_owned();
        truncated = true;
    }
    let text = lines.join(separator);
    let line_count = lines.len();
    SanitizedPane {
        lines,
        text,
        line_count,
        truncated,
    }
}

/// Return the longest suffix of `line` fitting in `max_bytes` that starts on a
/// UTF-8 character boundary outside any ANSI escape sequence.
fn trailing_safe_slice(line: &str, max_bytes: usize) -> &str {
    let min_start = line.len().saturating_sub(max_bytes);
    if min_start == 0 {
        return line;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < min_start {
        let Some(&byte) = bytes.get(i) else {
            break;
        };
        if byte == 0x1b {
            i += 1;
            match bytes.get(i).copied() {
                Some(b'[') => {
                    i += 1;
                    while let Some(&b) = bytes.get(i) {
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                }
                Some(b']') => {
                    i += 1;
                    while let Some(&b) = bytes.get(i) {
                        if b == 0x07 {
                            i += 1;
                            break;
                        }
                        if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                Some(b'P' | b'_' | b'^' | b'X') => {
                    i += 1;
                    while let Some(&b) = bytes.get(i) {
                        if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                Some(_) => {
                    i += line
                        .get(i..)
                        .and_then(|rest| rest.chars().next())
                        .map_or(1, char::len_utf8);
                }
                None => {}
            }
        } else {
            i += line
                .get(i..)
                .and_then(|rest| rest.chars().next())
                .map_or(1, char::len_utf8);
        }
    }
    line.get(i..).unwrap_or("")
}

fn strip_ansi_and_controls(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0;
    while let Some(&byte) = bytes.get(i) {
        if byte == 0x1b {
            i += 1;
            match bytes.get(i).copied() {
                Some(b'[') => {
                    // CSI sequence: ESC [ ... final byte 0x40..=0x7E
                    i += 1;
                    while let Some(&b) = bytes.get(i) {
                        i += 1;
                        if (0x40..=0x7e).contains(&b) {
                            break;
                        }
                    }
                }
                Some(b']') => {
                    // OSC sequence: ESC ] ... BEL (0x07) or ST (ESC \)
                    i += 1;
                    while let Some(&b) = bytes.get(i) {
                        if b == 0x07 {
                            i += 1;
                            break;
                        }
                        if b == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                Some(_) => {
                    // Single-character ESC sequence.
                    i += 1;
                }
                None => {}
            }
            continue;
        }
        let Some(rest) = raw.get(i..) else {
            break;
        };
        let Some(ch) = rest.chars().next() else {
            break;
        };
        i += ch.len_utf8();
        match ch {
            '\r' => {
                if bytes.get(i) != Some(&b'\n') {
                    out.push('\n');
                }
            }
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Project one machine's health, per-kind slot occupancy, and explicit error.
///
/// Unreachable or unconfigured machines NEVER project `0/0` idle slots:
/// `slots` is `None` (`null`) whenever health is `"unavailable"`.
#[must_use]
pub fn project_machine_slots(
    state: &str,
    inventory_machine: Option<&HerdrMachine>,
    load: Option<&MachineLoad>,
    herdr_configured: bool,
) -> (bool, Option<Value>, Option<Value>) {
    let Some(machine) = inventory_machine else {
        return (
            false,
            None,
            Some(json!({
                "class": "unavailable",
                "code": "placement_not_configured",
                "detail": "machine is not configured in herdr inventory",
            })),
        );
    };
    if !herdr_configured && load.is_none() {
        return (
            false,
            None,
            Some(json!({
                "class": "unavailable",
                "code": "herdr_unconfigured",
                "detail": "herdr inventory is not attached or dispatch is disabled",
            })),
        );
    }
    match state {
        "reporting" => match load {
            Some(MachineLoad::Available(counts)) => {
                let mut slots = serde_json::Map::new();
                for agent in &machine.agents {
                    let used = counts.get(&agent.kind).copied().unwrap_or(0);
                    let capacity = agent.slots;
                    slots.insert(
                        agent.kind.as_str().to_owned(),
                        json!({
                            "used": used,
                            "capacity": capacity,
                            "free": capacity.saturating_sub(used),
                        }),
                    );
                }
                for (kind, used) in counts {
                    if !slots.contains_key(kind.as_str()) {
                        let capacity = machine.slots(*kind);
                        slots.insert(
                            kind.as_str().to_owned(),
                            json!({
                                "used": used,
                                "capacity": capacity,
                                "free": capacity.saturating_sub(*used),
                            }),
                        );
                    }
                }
                (true, Some(Value::Object(slots)), None)
            }
            Some(MachineLoad::Unavailable(failure)) => (
                false,
                None,
                Some(json!({
                    "class": failure.class.as_str(),
                    "code": failure.code,
                    "detail": failure.detail,
                })),
            ),
            None => (
                false,
                None,
                Some(json!({
                    "class": "unavailable",
                    "code": "occupancy_not_observed",
                    "detail": "per-kind occupancy has not been observed yet",
                })),
            ),
        },
        "unreachable" => match load {
            Some(MachineLoad::Unavailable(failure)) => (
                false,
                None,
                Some(json!({
                    "class": failure.class.as_str(),
                    "code": failure.code,
                    "detail": failure.detail,
                })),
            ),
            _ => (
                false,
                None,
                Some(json!({
                    "class": "unavailable",
                    "code": "herdr_unreachable",
                    "detail": "herdr did not answer on this machine",
                })),
            ),
        },
        "stale" => (
            false,
            None,
            Some(json!({
                "class": "unavailable",
                "code": "observation_stale",
                "detail": "machine occupancy observation exceeded its stale window",
            })),
        ),
        _ => (
            false,
            None,
            Some(json!({
                "class": "unavailable",
                "code": "not_reporting",
                "detail": "machine has not reported occupancy yet",
            })),
        ),
    }
}

/// Project static inventory metadata for one configured machine.
#[must_use]
pub fn project_inventory_machine(machine: &HerdrMachine) -> Value {
    let repositories: Vec<&str> = machine.repositories.keys().map(String::as_str).collect();
    let agents: Vec<Value> = machine
        .agents
        .iter()
        .map(|entry| {
            json!({
                "kind": entry.kind.as_str(),
                "slots": entry.slots,
            })
        })
        .collect();
    json!({
        "herdr_machine": machine.herdr_machine,
        "ssh_target": machine.ssh_target,
        "worktree_root": machine.worktree_root,
        "repositories": repositories,
        "agents": agents,
    })
}

/// Return an occupancy snapshot containing only non-draining machines.
#[must_use]
pub fn filter_draining_occupancy(occupancy: &Occupancy, controls: &FleetControls) -> Occupancy {
    Occupancy {
        machines: occupancy
            .machines
            .iter()
            .filter(|(label, _)| !controls.is_draining(label))
            .map(|(label, load)| (label.clone(), load.clone()))
            .collect(),
        pressure: occupancy
            .pressure
            .iter()
            .filter(|(label, _)| !controls.is_draining(label))
            .map(|(label, reading)| (label.clone(), reading.clone()))
            .collect(),
    }
}

/// Select recently expired (or overdue-open) claims, newest-expired first,
/// bounded by `limit`.
#[must_use]
pub fn select_expired_claims(
    claims: &BTreeMap<ContentId, FleetClaim>,
    now_ms: u64,
    limit: usize,
) -> (Vec<FleetClaim>, bool) {
    let mut expired: Vec<(u64, &FleetClaim)> = claims
        .values()
        .filter_map(|claim| match claim.state {
            ClaimState::Expired { at_ms } => Some((at_ms, claim)),
            ClaimState::Open if claim.expires_ms <= now_ms => Some((claim.expires_ms, claim)),
            _ => None,
        })
        .collect();
    expired.sort_by(|left, right| {
        right
            .0
            .cmp(&left.0)
            .then_with(|| left.1.identity.as_str().cmp(right.1.identity.as_str()))
    });
    let truncated = expired.len() > limit;
    let rows = expired
        .into_iter()
        .take(limit)
        .map(|(_, claim)| claim.clone())
        .collect();
    (rows, truncated)
}

/// Project one [`ForeignClaim`] for `/v1/claims?include=foreign`.
#[must_use]
pub fn project_foreign_claim(claim: &ForeignClaim, now_ms: u64) -> Value {
    json!({
        "scope": claim.scope,
        "scope_text": claim.scope.text(),
        "message_id": claim.message_id,
        "author": claim.author,
        "holder": claim.author,
        "date_unix_ms": claim.date_unix_ms,
        "age_ms": now_ms.saturating_sub(claim.date_unix_ms),
        "stale_after_ms": FOREIGN_CLAIM_STALE_MS,
        "mirror_status": "foreign",
    })
}

/// Summarize one dispatch tick with bounded deferral rows and reason counts.
#[must_use]
pub fn summarize_tick(
    ticked_at_ms: u64,
    free_slots: u32,
    planned_count: usize,
    performed_count: usize,
    deferred_items: Vec<DeferredItem>,
) -> TickSummary {
    let mut deferral_counts: BTreeMap<String, usize> = BTreeMap::new();
    for item in &deferred_items {
        let count = deferral_counts.entry(item.reason.clone()).or_insert(0);
        *count = count.saturating_add(1);
    }
    let deferred_count = deferred_items.len();
    let deferred = deferred_items
        .into_iter()
        .take(MAX_DEFERRED_ITEMS)
        .collect();
    TickSummary {
        ticked_at_ms,
        free_slots,
        planned_count,
        performed_count,
        deferred_count,
        deferred,
        deferral_counts,
    }
}

/// Stage-leaf generator for atomic controls publication.
struct ControlStageNames {
    pid: u32,
    attempt: usize,
}

impl ControlStageNames {
    const fn new(pid: u32) -> Self {
        Self { pid, attempt: 0 }
    }
}

impl StageNameSource for ControlStageNames {
    fn next_stage_leaf(&mut self) -> String {
        let index = self.attempt;
        self.attempt = self.attempt.saturating_add(1);
        format!(".kiln-controls.stage.{}.{index}", self.pid)
    }
}

/// Thin imperative persistence shell for [`FleetControls`].
#[derive(Debug)]
pub struct ControlStore {
    path: PathBuf,
    state: Mutex<FleetControls>,
}

impl ControlStore {
    /// Load persisted controls from `<database>.controls.json` when present.
    ///
    /// # Errors
    /// Returns a diagnostic if an existing controls file is unreadable or
    /// malformed.
    pub fn load(database: &Path) -> Result<Self, String> {
        let path = PathBuf::from(format!("{}.controls.json", database.display()));
        let controls = if path.exists() {
            let bytes = read_bounded(&path, MAX_CONTROLS_BYTES)?;
            let parsed: FleetControls = serde_json::from_slice(&bytes)
                .map_err(|error| format!("fleet controls file is malformed: {error}"))?;
            if parsed.schema != CONTROLS_SCHEMA {
                return Err(format!("fleet controls schema must be {CONTROLS_SCHEMA}"));
            }
            parsed
        } else {
            FleetControls::default()
        };
        Ok(Self {
            path,
            state: Mutex::new(controls),
        })
    }

    /// Return a cloned snapshot of current operator controls.
    #[must_use]
    pub fn snapshot(&self) -> FleetControls {
        self.state
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    /// Atomically publish `controls` to disk via `durable-file-publication`.
    ///
    /// # Errors
    /// Returns a diagnostic if encoding fails, the encoded payload exceeds
    /// [`MAX_CONTROLS_BYTES`], or durable publication fails.
    pub fn persist(&self, controls: &FleetControls) -> Result<(), String> {
        let encoded = serde_json::to_vec_pretty(controls)
            .map_err(|error| format!("cannot encode fleet controls: {error}"))?;
        publish_controls_bytes(&self.path, &encoded)
    }

    /// Apply `mutate` to a staged copy of [`FleetControls`], atomically persist
    /// it to disk, and commit in memory only after the disk write succeeds.
    ///
    /// # Errors
    /// Returns a diagnostic if the mutex is poisoned, serialization/write
    /// fails, or `mutate` returns an error.
    pub fn mutate<F, R>(&self, mutate: F) -> Result<R, String>
    where
        F: FnOnce(&mut FleetControls) -> Result<R, String>,
    {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| "fleet controls state lock is poisoned".to_owned())?;
        let mut next = guard.clone();
        let result = mutate(&mut next)?;
        self.persist(&next)?;
        *guard = next;
        Ok(result)
    }
}

/// Atomically publish encoded controls bytes to `path` beneath its opened parent
/// directory using `durable-file-publication`.
///
/// # Errors
/// Returns a diagnostic when the target leaf is invalid, `encoded` exceeds
/// [`MAX_CONTROLS_BYTES`], or durable publication does not commit cleanly.
pub fn publish_controls_bytes(path: &Path, encoded: &[u8]) -> Result<(), String> {
    let destination_leaf = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            format!(
                "fleet controls path {} has no valid UTF-8 file name",
                path.display()
            )
        })?
        .to_owned();
    let maximum_payload_bytes = usize::try_from(MAX_CONTROLS_BYTES).unwrap_or(usize::MAX);
    let request = PublicationRequest {
        destination_leaf,
        payload_bytes: encoded.len(),
        maximum_payload_bytes,
        collision_attempt_limit: CONTROLS_STAGE_ATTEMPTS,
        final_mode: CONTROLS_FILE_MODE,
        replacement: ReplacementMode::Replace,
        durability: DurabilityMode::DurabilityRequired,
    };

    if encoded.len() > maximum_payload_bytes {
        return Err(format!(
            "cannot persist fleet controls: payload {} bytes exceeds {MAX_CONTROLS_BYTES} bytes",
            encoded.len()
        ));
    }

    let parent_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let mut names = ControlStageNames::new(std::process::id());
    let classification = publish_with_parent(parent_path, &mut names, &request, encoded)?;
    match classification.disposition {
        PublicationDisposition::CommittedAndParentSynchronized
        | PublicationDisposition::CommittedVisibilityOnly => Ok(()),
        PublicationDisposition::CommittedDurabilityUnknown => {
            Err("cannot persist fleet controls: published rename but parent sync failed".to_owned())
        }
        PublicationDisposition::NotCommitted { failure, cleanup } => Err(format!(
            "cannot persist fleet controls: {failure:?} (cleanup: {cleanup:?})"
        )),
        PublicationDisposition::DestinationExists { cleanup } => Err(format!(
            "cannot persist fleet controls: destination exists (cleanup: {cleanup:?})"
        )),
    }
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut ControlStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    let parent_file = fs::File::open(parent_path).map_err(|error| {
        format!(
            "cannot open fleet controls directory {}: {error}",
            parent_path.display()
        )
    })?;
    let mut directory = LinuxDirectory::from_open_directory(parent_file).map_err(|error| {
        format!(
            "cannot prepare durable publication directory {}: {error}",
            parent_path.display()
        )
    })?;
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist fleet controls: {error:?}"))
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn publish_with_parent(
    parent_path: &Path,
    names: &mut ControlStageNames,
    request: &PublicationRequest,
    encoded: &[u8],
) -> Result<durable_file_publication::core::Classification, String> {
    use durable_file_publication::shell::{
        MechanicalIoFailure, PublicationIo, RenameDisposition, StageCreateDisposition,
    };
    use std::io::Write as _;

    struct PortableDirectory {
        parent: PathBuf,
        stage: Option<fs::File>,
    }

    impl PublicationIo for PortableDirectory {
        fn supports_no_replace(&self) -> bool {
            false
        }
        fn supports_parent_sync(&self) -> bool {
            true
        }
        fn create_stage(
            &mut self,
            leaf: &str,
            _private_mode: u32,
        ) -> Result<StageCreateDisposition, MechanicalIoFailure> {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(self.parent.join(leaf))
            {
                Ok(file) => {
                    self.stage = Some(file);
                    Ok(StageCreateDisposition::Created)
                }
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                    Ok(StageCreateDisposition::AlreadyExists)
                }
                Err(_) => Err(MechanicalIoFailure),
            }
        }
        fn write_all(&mut self, bytes: &[u8]) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_mut()
                .ok_or(MechanicalIoFailure)?
                .write_all(bytes)
                .map_err(|_| MechanicalIoFailure)
        }
        fn apply_permissions(&mut self, _mode: u32) -> Result<(), MechanicalIoFailure> {
            Ok(())
        }
        fn sync_payload(&mut self) -> Result<(), MechanicalIoFailure> {
            self.stage
                .as_ref()
                .ok_or(MechanicalIoFailure)?
                .sync_all()
                .map_err(|_| MechanicalIoFailure)
        }
        fn rename_stage(
            &mut self,
            stage_leaf: &str,
            destination_leaf: &str,
            replacement: ReplacementMode,
        ) -> Result<RenameDisposition, MechanicalIoFailure> {
            if replacement == ReplacementMode::NoReplace {
                return Err(MechanicalIoFailure);
            }
            self.stage = None;
            fs::rename(
                self.parent.join(stage_leaf),
                self.parent.join(destination_leaf),
            )
            .map(|()| RenameDisposition::Committed)
            .map_err(|_| MechanicalIoFailure)
        }
        fn sync_parent(&mut self) -> Result<(), MechanicalIoFailure> {
            Ok(())
        }
        fn cleanup_stage(&mut self, stage_leaf: &str) -> Result<(), MechanicalIoFailure> {
            self.stage = None;
            fs::remove_file(self.parent.join(stage_leaf)).map_err(|_| MechanicalIoFailure)
        }
    }

    let mut directory = PortableDirectory {
        parent: parent_path.to_path_buf(),
        stage: None,
    };
    publish_one_file(&mut directory, names, request, encoded)
        .map_err(|error| format!("cannot persist fleet controls: {error:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_adapter_herdr::{AgentKind, AgentSlots, FailureClass, HerdrFailure, KindCounts};
    use kiln_fleet_core::{FleetAgent, FleetScope, FleetTarget, MirrorStatus, ScopePath};

    #[test]
    fn claims_query_accepts_only_foreign_and_expired() {
        assert_eq!(parse_claims_query(None), Ok(ClaimsInclude::default()));
        assert_eq!(
            parse_claims_query(Some("include=foreign")),
            Ok(ClaimsInclude {
                foreign: true,
                expired: false
            })
        );
        assert_eq!(
            parse_claims_query(Some("include=expired")),
            Ok(ClaimsInclude {
                foreign: false,
                expired: true
            })
        );
        assert_eq!(
            parse_claims_query(Some("include=foreign,expired")),
            Ok(ClaimsInclude {
                foreign: true,
                expired: true
            })
        );
        assert_eq!(
            parse_claims_query(Some("include=expired,foreign")),
            Ok(ClaimsInclude {
                foreign: true,
                expired: true
            })
        );
        for bad in [
            "",
            "include",
            "include=",
            "include=all",
            "include=foreign,bogus",
            "include=foreign,foreign",
            "include=foreign,",
            "other=foreign",
            "include=foreign&other=1",
        ] {
            assert!(parse_claims_query(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn pane_lines_query_bounds_are_enforced() {
        assert_eq!(parse_pane_lines_query(None), Ok(DEFAULT_PANE_LINES));
        assert_eq!(parse_pane_lines_query(Some("lines=1")), Ok(1));
        assert_eq!(parse_pane_lines_query(Some("lines=200")), Ok(200));
        assert_eq!(parse_pane_lines_query(Some("lines=1000")), Ok(1000));
        for bad in [
            "",
            "lines",
            "lines=",
            "lines=0",
            "lines=1001",
            "lines=-5",
            "lines=abc",
            "lines=10&extra=1",
            "foo=200",
        ] {
            assert!(parse_pane_lines_query(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn pane_sanitization_strips_ansi_and_bounds_lines_and_bytes() {
        let raw =
            "\x1b[31merror:\x1b[0m line 1\r\n\x1b]0;title\x07line 2\x00bell\nline 3\nline 4\n";
        let pane = sanitize_pane_output(raw, 2, MAX_PANE_TEXT_BYTES);
        assert_eq!(pane.lines, vec!["line 3", "line 4"]);
        assert_eq!(pane.text, "line 3\nline 4");
        assert_eq!(pane.line_count, 2);
        assert!(pane.truncated);

        let all = sanitize_pane_output(raw, 10, MAX_PANE_TEXT_BYTES);
        assert_eq!(
            all.lines,
            vec!["error: line 1", "line 2 bell", "line 3", "line 4"]
        );
        assert!(!all.truncated);

        let tight = sanitize_pane_output("alpha\nbeta\ngamma\n", 10, 10);
        assert!(tight.truncated);
        assert!(tight.text.len() <= 10);
        assert_eq!(tight.lines, vec!["beta", "gamma"]);
    }

    #[test]
    fn window_capture_query_admits_only_explicit_visible_ansi() {
        let text = |lines| WindowCaptureQuery {
            lines,
            format: WindowCaptureFormat::Text,
        };
        let ansi = |lines| WindowCaptureQuery {
            lines,
            format: WindowCaptureFormat::Ansi,
        };
        assert_eq!(
            parse_window_capture_query(None),
            Ok(text(DEFAULT_PANE_LINES))
        );
        assert_eq!(parse_window_capture_query(Some("lines=2")), Ok(text(2)));
        assert_eq!(
            parse_window_capture_query(Some("format=text&lines=3")),
            Ok(text(3))
        );
        assert_eq!(
            parse_window_capture_query(Some("source=visible&format=ansi")),
            Ok(ansi(DEFAULT_PANE_LINES))
        );
        assert_eq!(
            parse_window_capture_query(Some("lines=40&format=ansi&source=visible")),
            Ok(ansi(40))
        );
        for bad in [
            "",
            "format=ansi",
            "source=visible",
            "format=text&source=visible",
            "format=ansi&source=recent",
            "format=html&source=visible",
            "format=ansi&format=ansi&source=visible",
            "format=ansi&source=visible&source=visible",
            "lines=1&lines=2",
            "lines=1001&format=ansi&source=visible",
            "format=ansi&source=visible&raw=1",
            "format=ansi&source=visible&",
            "format",
        ] {
            assert!(parse_window_capture_query(Some(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn ansi_bounds_keep_escapes_and_trailing_rows_within_bytes() {
        let raw = "\x1b[31mone\x1b[0m\r\n\x1b]52;c;aGk=\x07two\r\n<script>three</script>";
        let all = bound_ansi_output(raw, 10, MAX_PANE_TEXT_BYTES);
        assert_eq!(all.text, raw, "escapes and markup pass through unchanged");
        assert_eq!(all.line_count, 3);
        assert!(!all.truncated);

        let tail = bound_ansi_output(raw, 2, MAX_PANE_TEXT_BYTES);
        assert_eq!(tail.text, "\x1b]52;c;aGk=\x07two\r\n<script>three</script>");
        assert!(tail.truncated);

        let tight = bound_ansi_output("alpha\r\nbeta\r\ngamma", 10, 11);
        assert_eq!(tight.text, "beta\r\ngamma");
        assert!(tight.truncated);
        let wide = bound_ansi_output(&"é".repeat(10), 10, 5);
        assert_eq!(wide.text, "éé");
        assert!(wide.truncated);

        // Single-line overflow keeps trailing content consistently with multi-line
        // overflow, and advances past any escape sequence split at the cut boundary.
        let single_plain = bound_ansi_output("prefix-middle-suffix", 10, 6);
        assert_eq!(single_plain.text, "suffix");
        assert!(single_plain.truncated);

        let single_ansi = bound_ansi_output("\x1b[31mhello\x1b[0m world", 10, 9);
        assert_eq!(single_ansi.text, " world");
        assert!(single_ansi.truncated);
    }

    #[test]
    fn offline_machines_never_report_zero_zero_idle_slots() {
        let machine = HerdrMachine {
            label: "aspen3".to_owned(),
            herdr_machine: Some("aspen3".to_owned()),
            ssh_target: Some("kiln@aspen3".to_owned()),
            worktree_root: "/srv/worktrees".to_owned(),
            repositories: BTreeMap::new(),
            agents: vec![AgentSlots {
                kind: AgentKind::Omp,
                slots: 2,
                args: Vec::new(),
            }],
        };

        let failure = HerdrFailure {
            class: FailureClass::Unavailable,
            code: Some("server_not_running".to_owned()),
            detail: "herdr server not running".to_owned(),
        };
        let (ok, slots, err) = project_machine_slots(
            "unreachable",
            Some(&machine),
            Some(&MachineLoad::Unavailable(failure)),
            true,
        );
        assert!(!ok);
        assert!(slots.is_none());
        assert_eq!(
            err.as_ref()
                .and_then(|v| v.get("code"))
                .and_then(Value::as_str),
            Some("server_not_running")
        );

        let counts = KindCounts::from([(AgentKind::Omp, 1)]);
        let (ok, slots, err) = project_machine_slots(
            "reporting",
            Some(&machine),
            Some(&MachineLoad::Available(counts)),
            true,
        );
        assert!(ok);
        assert!(err.is_none());
        assert_eq!(
            slots.as_ref().and_then(|value| value.pointer("/omp")),
            Some(&json!({ "used": 1, "capacity": 2, "free": 1 }))
        );
    }

    #[test]
    fn drain_and_pause_transitions_and_request_id_dedup_work() {
        let mut controls = FleetControls::default();
        assert!(!controls.is_draining("aspen3"));
        controls.set_machine_drain(
            "aspen3",
            true,
            Some("maintenance".into()),
            "britton-desktop",
            10,
        );
        assert!(controls.is_draining("aspen3"));
        assert_eq!(controls.draining_machines(), vec!["aspen3"]);

        let occ = Occupancy {
            machines: BTreeMap::from([
                ("aspen3".into(), MachineLoad::Available(KindCounts::new())),
                ("aspen1".into(), MachineLoad::Available(KindCounts::new())),
            ]),
            pressure: BTreeMap::new(),
        };
        let filtered = filter_draining_occupancy(&occ, &controls);
        assert!(!filtered.machines.contains_key("aspen3"));
        assert!(filtered.machines.contains_key("aspen1"));

        controls.set_machine_drain("aspen3", false, None, "britton-desktop", 20);
        assert!(!controls.is_draining("aspen3"));

        controls.set_dispatch_pause(true, Some("incident".into()), "britton-desktop", 30);
        assert!(controls.dispatch_pause.paused);
        assert_eq!(controls.dispatch_pause.reason.as_deref(), Some("incident"));
        controls.set_dispatch_pause(false, None, "britton-desktop", 40);
        assert!(!controls.dispatch_pause.paused);

        let hash1 = payload_hash(&json!({ "text": "hello" }));
        let hash2 = payload_hash(&json!({ "text": "other" }));
        controls.record_request("prompt:a:req1".into(), hash1.clone(), json!({ "ok": true }));
        assert_eq!(
            controls.lookup_request("prompt:a:req1", &hash1),
            Ok(Some(&json!({ "ok": true })))
        );
        assert_eq!(
            controls.lookup_request("prompt:a:req1", &hash2),
            Err(RequestIdConflict)
        );
    }

    #[test]
    fn select_expired_claims_orders_newest_and_bounds() {
        let make = |ch: char, state: ClaimState, expires_ms: u64| FleetClaim {
            identity: ContentId::from_blake3_hex(ch.to_string().repeat(64))
                .unwrap_or_else(|error| unreachable!("{error:?}")),
            scope: FleetScope {
                target: FleetTarget::Repository("onixresearch/kiln".into()),
                path: ScopePath::Whole,
            },
            holder: FleetAgent {
                tool: "omp".into(),
                host: "aspen3".into(),
                session: "s1".into(),
            },
            purpose: "test".into(),
            fence: 1,
            initial_fence: None,
            granted_ms: 100,
            expires_ms,
            state,
            attempt: None,
            claim_mirror: MirrorStatus::Pending,
            release_mirror: MirrorStatus::Pending,
        };
        let mut map = BTreeMap::new();
        let c_open = make('a', ClaimState::Open, 5_000);
        let c_overdue = make('b', ClaimState::Open, 900);
        let c_exp1 = make('c', ClaimState::Expired { at_ms: 800 }, 800);
        let c_exp2 = make('d', ClaimState::Expired { at_ms: 950 }, 950);
        map.insert(c_open.identity.clone(), c_open);
        map.insert(c_overdue.identity.clone(), c_overdue.clone());
        map.insert(c_exp1.identity.clone(), c_exp1.clone());
        map.insert(c_exp2.identity.clone(), c_exp2.clone());

        let (rows, truncated) = select_expired_claims(&map, 1_000, 2);
        assert!(truncated);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows.first().map(|r| &r.identity), Some(&c_exp2.identity));
        assert_eq!(rows.get(1).map(|r| &r.identity), Some(&c_overdue.identity));
    }

    #[test]
    fn control_store_persists_atomically_reloads_and_rejects_invalid_or_oversized()
    -> Result<(), String> {
        let dir = tempfile::tempdir().map_err(|error| format!("tempdir failed: {error}"))?;
        let db = dir.path().join("fleet.sqlite");
        let store = ControlStore::load(&db)?;

        store.mutate(|controls| {
            controls.set_dispatch_pause(true, Some("upgrade".into()), "britton-desktop", 100);
            controls.set_machine_drain(
                "aspen3",
                true,
                Some("gpu check".into()),
                "britton-desktop",
                105,
            );
            Ok(())
        })?;

        let controls_path = PathBuf::from(format!("{}.controls.json", db.display()));
        assert!(controls_path.is_file());
        let saved_bytes =
            fs::read(&controls_path).map_err(|error| format!("read controls failed: {error}"))?;

        // No lingering staging files in parent directory.
        let entries: Vec<String> = fs::read_dir(dir.path())
            .map_err(|error| format!("read_dir failed: {error}"))?
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        assert_eq!(entries, vec!["fleet.sqlite.controls.json".to_owned()]);

        // Reload preserves exact persisted state.
        let reloaded = ControlStore::load(&db)?;
        let snap = reloaded.snapshot();
        assert!(snap.dispatch_pause.paused);
        assert_eq!(snap.dispatch_pause.reason.as_deref(), Some("upgrade"));
        assert!(snap.is_draining("aspen3"));

        // Oversized payload is rejected without disturbing the committed file or memory state.
        let oversized_len = usize::try_from(MAX_CONTROLS_BYTES)
            .unwrap_or(0)
            .saturating_add(16);
        let oversized_bytes = vec![b'x'; oversized_len];
        assert!(publish_controls_bytes(&controls_path, &oversized_bytes).is_err());

        let oversized_mutate = store.mutate(|controls| {
            for idx in 0..800 {
                controls.set_machine_drain(
                    &format!("machine-{idx:04}"),
                    true,
                    Some("x".repeat(MAX_REASON_BYTES)),
                    "britton-desktop",
                    200,
                );
            }
            Ok(())
        });
        assert!(oversized_mutate.is_err());
        assert_eq!(store.snapshot(), snap);
        assert_eq!(fs::read(&controls_path).ok(), Some(saved_bytes));

        // Corrupt JSON payload is rejected on load.
        let bad_db = dir.path().join("bad.sqlite");
        let bad_path = PathBuf::from(format!("{}.controls.json", bad_db.display()));
        fs::write(&bad_path, b"{not-json").map_err(|error| format!("write failed: {error}"))?;
        assert!(ControlStore::load(&bad_db).is_err());

        // Wrong schema is rejected on load.
        let wrong_schema = json!({
            "schema": "kiln.fleet-controls.v999",
            "dispatch_pause": DispatchPauseState::default(),
            "drained_machines": BTreeMap::<String, DrainRecord>::new(),
        });
        fs::write(&bad_path, wrong_schema.to_string())
            .map_err(|error| format!("write failed: {error}"))?;
        assert!(ControlStore::load(&bad_db).is_err());

        // Oversized on-disk payload is rejected on load.
        fs::write(&bad_path, &oversized_bytes).map_err(|error| format!("write failed: {error}"))?;
        assert!(ControlStore::load(&bad_db).is_err());
        Ok(())
    }
}
