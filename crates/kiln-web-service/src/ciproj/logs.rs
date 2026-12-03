//! Authenticated CI step-log projection (`GET /api/v1/ci/logs`).
//!
//! Pure query admission and JSON / Server-Sent Events rendering sit over
//! `kiln_core::ci_scheduler::step_logs::StepLogBook`; the thin shell loads the
//! requested `(attempt_id, step_id)` from the durable `KLOGSEG1` segment
//! directory under `<state_directory>/step-logs`.

// r[impl kiln.ci.logs.indexed]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use kiln_core::ci_scheduler::step_logs::{
    LOG_REDACTED_MARKER, LogChannel, LogOffset, LogRangeQuery, LogSequence, LogStreamKey,
    LogTailCursor, MAX_LOG_CHUNK_BYTES, MAX_LOG_READ_BYTES, RedactedChunk, SecretRedactor,
    StepLogBook, StepLogBounds, StepLogError, StepLogKey,
};
use kiln_core::types::{Alias, AttemptId};
use serde::{Deserialize, Serialize};

/// Route of the authenticated step-log range / cursor-tail / SSE endpoint.
pub const LOGS_ROUTE: &str = "/api/v1/ci/logs";
/// Response schema identity for byte-range reads.
pub const LOG_RANGE_SCHEMA: &str = "kiln.ci-step-log-range.v1";
/// Response schema identity for cursor-tail JSON batches.
pub const LOG_TAIL_SCHEMA: &str = "kiln.ci-step-log-tail.v1";
/// Subdirectory under `ServiceProfile::state_directory` holding persisted step segments.
pub const STEP_LOGS_SUBDIR: &str = "step-logs";
/// Largest admitted raw query string, in bytes.
pub const MAX_LOGS_QUERY_BYTES: usize = 2_048;
/// Default byte budget when `limit` is omitted.
pub const DEFAULT_LOG_READ_BYTES: u64 = 64 * 1024;
const MAX_LOGS_QUERY_PARAMS: usize = 6;

const SEGMENT_MAGIC: &[u8; 8] = b"KLOGSEG1";
const STEP_META_SCHEMA: &str = "kiln.step-log-step.v1";
const RECORD_KIND_CHUNK: u8 = 1;
const RECORD_KIND_COMPLETE: u8 = 2;
const CHUNK_HEADER_BYTES: usize = 1 + 1 + 8 + 8 + 4;
const COMPLETE_HEADER_BYTES: usize = 1 + 8;
const CHECKSUM_BYTES: usize = blake3::OUT_LEN;
const MAX_META_BYTES: usize = 4_096;

const PREFIX_SECRET_MARKERS: &[&[u8]] = &[
    b"Bearer ",
    b"X-Api-Key:",
    b"X-Api-Key: ",
    b"Authorization:",
    b"API_KEY=",
    b"SECRET_KEY=",
    b"PASSWORD=",
    b"AWS_SECRET_ACCESS_KEY=",
    b"RAW_SECRET:",
];

/// Wire format negotiated for `/api/v1/ci/logs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogsFormat {
    Json,
    Sse,
}

/// Mutually exclusive read mode for `/api/v1/ci/logs`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LogsReadMode {
    Range {
        channel: LogChannel,
        offset: LogOffset,
    },
    Tail {
        cursor: LogSequence,
        channel: Option<LogChannel>,
    },
}

/// Validated, bounded step-log query.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogsQuery {
    pub step: StepLogKey,
    pub mode: LogsReadMode,
    pub limit: u64,
    pub format: LogsFormat,
}

/// Parse `GET /api/v1/ci/logs?attempt_id=<id>&step_id=<alias>[&channel=stdout|stderr|header][&offset=<u64>][&cursor=<u64>][&limit=<u64>][&format=json|sse]`.
///
/// # Errors
/// Returns a stable machine-readable error code for any malformed, duplicate,
/// unknown, conflicting, or out-of-bound parameter.
pub fn parse_logs_query(
    target: &str,
    accept: Option<&str>,
    last_event_id: Option<&str>,
    max_read_bytes: u64,
) -> Result<LogsQuery, &'static str> {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != LOGS_ROUTE {
        return Err("logs_route_invalid");
    }
    if query.is_empty() || query.len() > MAX_LOGS_QUERY_BYTES || target.contains('#') {
        return Err("logs_query_invalid");
    }
    let effective_max = max_read_bytes.min(MAX_LOG_READ_BYTES);
    if effective_max == 0 {
        return Err("logs_limit_invalid");
    }

    let mut attempt_id = None;
    let mut step_id = None;
    let mut channel = None;
    let mut offset = None;
    let mut cursor = None;
    let mut limit = None;
    let mut format = None;

    for (index, pair) in query.split('&').enumerate() {
        if index >= MAX_LOGS_QUERY_PARAMS {
            return Err("logs_query_invalid");
        }
        let (key, raw) = pair.split_once('=').ok_or("logs_query_invalid")?;
        let value = crate::badges::decode_percent_utf8(raw).ok_or("logs_query_invalid")?;
        if value.is_empty() {
            return Err("logs_query_invalid");
        }
        let slot_was_empty = match key {
            "attempt_id" => attempt_id.replace(value).is_none(),
            "step_id" => step_id.replace(value).is_none(),
            "channel" => channel.replace(value).is_none(),
            "offset" => offset.replace(value).is_none(),
            "cursor" => cursor.replace(value).is_none(),
            "limit" => limit.replace(value).is_none(),
            "format" => format.replace(value).is_none(),
            _ => return Err("logs_query_invalid"),
        };
        if !slot_was_empty {
            return Err("logs_query_duplicate");
        }
    }

    let attempt_raw = attempt_id.ok_or("logs_attempt_id_required")?;
    let attempt = AttemptId::new(attempt_raw).map_err(|_| "logs_attempt_id_invalid")?;
    let step_raw = step_id.ok_or("logs_step_id_required")?;
    let step_alias = Alias::new(step_raw).map_err(|_| "logs_step_id_invalid")?;

    let channel = channel
        .map(|value| parse_channel(&value).ok_or("logs_channel_invalid"))
        .transpose()?;
    let offset = offset
        .map(|value| parse_decimal_u64(&value).ok_or("logs_offset_invalid"))
        .transpose()?;
    let cursor = cursor
        .map(|value| parse_decimal_u64(&value).ok_or("logs_cursor_invalid"))
        .transpose()?;
    let limit = match limit {
        Some(value) => {
            let parsed = parse_decimal_u64(&value).ok_or("logs_limit_invalid")?;
            if parsed == 0 || parsed > effective_max {
                return Err("logs_limit_invalid");
            }
            parsed
        }
        None => DEFAULT_LOG_READ_BYTES.min(effective_max),
    };

    let format = match format.as_deref() {
        Some("json") => LogsFormat::Json,
        Some("sse") => LogsFormat::Sse,
        Some(_) => return Err("logs_format_invalid"),
        None => {
            if accept_wants_sse(accept) {
                LogsFormat::Sse
            } else {
                LogsFormat::Json
            }
        }
    };

    if offset.is_some() && cursor.is_some() {
        return Err("logs_mode_conflict");
    }

    let mode = if let Some(offset_bytes) = offset {
        if format == LogsFormat::Sse {
            return Err("logs_sse_requires_cursor");
        }
        let channel = channel.ok_or("logs_channel_required")?;
        LogsReadMode::Range {
            channel,
            offset: LogOffset::new(offset_bytes),
        }
    } else if let Some(seq) = cursor {
        LogsReadMode::Tail {
            cursor: LogSequence::new(seq),
            channel,
        }
    } else if format == LogsFormat::Json
        && last_event_id.is_none()
        && let Some(channel) = channel
    {
        LogsReadMode::Range {
            channel,
            offset: LogOffset::ZERO,
        }
    } else {
        let start_seq = match last_event_id {
            Some(raw) => {
                let id = parse_decimal_u64(raw.trim()).ok_or("logs_cursor_invalid")?;
                id.checked_add(1).ok_or("logs_cursor_invalid")?
            }
            None => 0,
        };
        LogsReadMode::Tail {
            cursor: LogSequence::new(start_seq),
            channel,
        }
    };

    Ok(LogsQuery {
        step: StepLogKey {
            attempt_id: attempt,
            step_id: step_alias,
        },
        mode,
        limit,
        format,
    })
}

fn parse_channel(value: &str) -> Option<LogChannel> {
    match value {
        "stdout" => Some(LogChannel::Stdout),
        "stderr" => Some(LogChannel::Stderr),
        "header" => Some(LogChannel::Header),
        _ => None,
    }
}

fn parse_decimal_u64(value: &str) -> Option<u64> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    value.parse::<u64>().ok()
}

fn accept_wants_sse(accept: Option<&str>) -> bool {
    accept.is_some_and(|header| {
        header.split(',').any(|entry| {
            entry
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
        })
    })
}

#[derive(Debug, Serialize)]
struct LogRangeBody<'a> {
    schema: &'static str,
    attempt_id: &'a str,
    step_id: &'a str,
    channel: &'static str,
    start: u64,
    end: u64,
    retained_start: u64,
    channel_end: u64,
    complete: bool,
    text: String,
    body_base64: String,
}

#[derive(Debug, Serialize)]
struct TailChunkWire {
    channel: &'static str,
    offset: u64,
    end_offset: u64,
    sequence: u64,
    text: String,
    body_base64: String,
}

#[derive(Debug, Serialize)]
struct LogTailBody<'a> {
    schema: &'static str,
    attempt_id: &'a str,
    step_id: &'a str,
    next_cursor: u64,
    complete: bool,
    chunks: Vec<TailChunkWire>,
}

#[derive(Debug, Serialize)]
struct SseChunkPayload<'a> {
    attempt_id: &'a str,
    step_id: &'a str,
    channel: &'static str,
    offset: u64,
    end_offset: u64,
    sequence: u64,
    text: String,
    body_base64: String,
}

#[derive(Debug, Serialize)]
struct SseCompletePayload<'a> {
    attempt_id: &'a str,
    step_id: &'a str,
    next_cursor: u64,
    complete: bool,
}

fn encode_chunk_wire(chunk: &RedactedChunk) -> TailChunkWire {
    TailChunkWire {
        channel: chunk.channel().as_str(),
        offset: chunk.offset().get(),
        end_offset: chunk.end_offset().get(),
        sequence: chunk.sequence().get(),
        text: String::from_utf8_lossy(chunk.bytes()).into_owned(),
        body_base64: base64::engine::general_purpose::STANDARD.encode(chunk.bytes()),
    }
}

/// Render a response for an admitted `/api/v1/ci/logs` query against a [`StepLogBook`].
#[must_use]
pub fn logs_response(query: &LogsQuery, book: &StepLogBook) -> crate::engine::ApiResponse {
    match query.mode {
        LogsReadMode::Range { channel, offset } => {
            let range_query = LogRangeQuery {
                stream: LogStreamKey {
                    step: query.step.clone(),
                    channel,
                },
                start: offset,
                max_bytes: query.limit,
            };
            let view = match book.read_range(&range_query) {
                Ok(view) => view,
                Err(error) => return step_log_error_response(&error),
            };
            let body = LogRangeBody {
                schema: LOG_RANGE_SCHEMA,
                attempt_id: view.stream.step.attempt_id.as_str(),
                step_id: view.stream.step.step_id.as_str(),
                channel: view.stream.channel.as_str(),
                start: view.start.get(),
                end: view.end.get(),
                retained_start: view.retained_start.get(),
                channel_end: view.channel_end.get(),
                complete: view.complete,
                text: String::from_utf8_lossy(&view.bytes).into_owned(),
                body_base64: base64::engine::general_purpose::STANDARD.encode(&view.bytes),
            };
            json_no_store(200, &body)
        }
        LogsReadMode::Tail { cursor, channel } => {
            let tail_cursor = LogTailCursor {
                step: query.step.clone(),
                next_sequence: cursor,
            };
            let batch = match book.tail(&tail_cursor, query.limit) {
                Ok(batch) => batch,
                Err(error) => return step_log_error_response(&error),
            };
            let matching_chunks: Vec<&RedactedChunk> = batch
                .chunks
                .iter()
                .filter(|chunk| channel.is_none_or(|wanted| chunk.channel() == wanted))
                .collect();
            match query.format {
                LogsFormat::Json => {
                    let body = LogTailBody {
                        schema: LOG_TAIL_SCHEMA,
                        attempt_id: query.step.attempt_id.as_str(),
                        step_id: query.step.step_id.as_str(),
                        next_cursor: batch.next_cursor.next_sequence.get(),
                        complete: batch.complete,
                        chunks: matching_chunks.into_iter().map(encode_chunk_wire).collect(),
                    };
                    json_no_store(200, &body)
                }
                LogsFormat::Sse => render_sse_batch(
                    &query.step,
                    &matching_chunks,
                    batch.next_cursor.next_sequence,
                    batch.complete,
                ),
            }
        }
    }
}

fn render_sse_batch(
    step: &StepLogKey,
    chunks: &[&RedactedChunk],
    next_cursor: LogSequence,
    complete: bool,
) -> crate::engine::ApiResponse {
    let mut frames = String::new();
    for chunk in chunks {
        let payload = SseChunkPayload {
            attempt_id: step.attempt_id.as_str(),
            step_id: step.step_id.as_str(),
            channel: chunk.channel().as_str(),
            offset: chunk.offset().get(),
            end_offset: chunk.end_offset().get(),
            sequence: chunk.sequence().get(),
            text: String::from_utf8_lossy(chunk.bytes()).into_owned(),
            body_base64: base64::engine::general_purpose::STANDARD.encode(chunk.bytes()),
        };
        let Ok(encoded) = serde_json::to_string(&payload) else {
            return error_no_store(503, "logs_encoding_failed");
        };
        let _ = writeln!(frames, "id: {}", chunk.sequence().get());
        let _ = writeln!(frames, "event: chunk");
        let _ = writeln!(frames, "data: {encoded}");
        frames.push('\n');
    }
    if complete {
        let payload = SseCompletePayload {
            attempt_id: step.attempt_id.as_str(),
            step_id: step.step_id.as_str(),
            next_cursor: next_cursor.get(),
            complete: true,
        };
        let Ok(encoded) = serde_json::to_string(&payload) else {
            return error_no_store(503, "logs_encoding_failed");
        };
        let _ = writeln!(frames, "event: complete");
        let _ = writeln!(frames, "data: {encoded}");
        frames.push('\n');
    } else if frames.is_empty() {
        frames.push_str(": heartbeat\n\n");
    }
    crate::engine::ApiResponse {
        status: 200,
        content_type: "text/event-stream; charset=utf-8",
        body: frames.into_bytes(),
        download_name: None,
        headers: vec![("Cache-Control", "no-store".to_owned())],
    }
}

fn json_no_store<T: Serialize>(status: u16, value: &T) -> crate::engine::ApiResponse {
    match serde_json::to_vec(value) {
        Ok(body) => crate::engine::ApiResponse {
            status,
            content_type: "application/json",
            body,
            download_name: None,
            headers: vec![("Cache-Control", "no-store".to_owned())],
        },
        Err(_) => error_no_store(503, "logs_encoding_failed"),
    }
}

/// JSON error response carrying `Cache-Control: no-store`.
#[must_use]
pub fn error_no_store(status: u16, code: &str) -> crate::engine::ApiResponse {
    let mut response = crate::server::wire::framing::error_response(status, code);
    response
        .headers
        .push(("Cache-Control", "no-store".to_owned()));
    response
}

fn step_log_error_response(error: &StepLogError) -> crate::engine::ApiResponse {
    let status = match error {
        StepLogError::UnknownStep => 404,
        StepLogError::OffsetOutOfRange { .. }
        | StepLogError::SequenceAhead { .. }
        | StepLogError::InvalidReadBound { .. } => 400,
        StepLogError::OffsetEvicted { .. } | StepLogError::SequenceEvicted { .. } => 409,
        StepLogError::StepAlreadyOpen
        | StepLogError::StepCapacityExceeded { .. }
        | StepLogError::StepComplete
        | StepLogError::EmptyChunk
        | StepLogError::ChunkTooLarge { .. }
        | StepLogError::InvalidSecret { .. }
        | StepLogError::InvalidBounds { .. } => 503,
    };
    error_no_store(status, error.code())
}

// ---------------------------------------------------------------------------
// On-disk `KLOGSEG1` segment reader (compatible with `kiln-fleet::step_logs`)
// ---------------------------------------------------------------------------

/// Result of attempting to load one persisted step from disk.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StepLogDiskError {
    NotFound,
    Corrupt(&'static str),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepMeta {
    schema: String,
    attempt_id: String,
    step_id: String,
}

/// Deterministic, path-traversal-safe directory name matching `kiln-fleet::step_logs`.
#[must_use]
pub fn step_dir_name(key: &StepLogKey) -> String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        "kiln.step-log-dir.v1",
        key.attempt_id.as_str(),
        key.step_id.as_str(),
    ] {
        let len = u64::try_from(field.len()).unwrap_or(u64::MAX);
        hasher.update(&len.to_be_bytes());
        hasher.update(field.as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let short = hex.as_str().get(..32).unwrap_or(hex.as_str());
    format!("step-{short}")
}

/// Load and verify one persisted `(attempt_id, step_id)` from `root` into a [`StepLogBook`].
///
/// # Errors
/// Returns [`StepLogDiskError::NotFound`] when the step directory does not exist,
/// and [`StepLogDiskError::Corrupt`] fail-closed on any metadata, magic, bound,
/// framing, checksum, sequence, or offset error.
pub fn load_step_book_from_dir(
    root: &Path,
    key: &StepLogKey,
) -> Result<StepLogBook, StepLogDiskError> {
    let dir_name = step_dir_name(key);
    let step_dir = root.join(&dir_name);
    if !step_dir.exists() {
        return Err(StepLogDiskError::NotFound);
    }
    if !step_dir.is_dir() {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }
    let meta_bytes = fs::read(step_dir.join("meta.json"))
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    if meta_bytes.len() > MAX_META_BYTES {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }
    let meta: StepMeta = serde_json::from_slice(&meta_bytes)
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    if meta.schema != STEP_META_SCHEMA
        || meta.attempt_id != key.attempt_id.as_str()
        || meta.step_id != key.step_id.as_str()
    {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }

    let mut seg_files: Vec<(u32, PathBuf)> = Vec::new();
    let entries =
        fs::read_dir(&step_dir).map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    for entry in entries {
        let entry = entry.map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "meta.json" {
            continue;
        }
        let Some(index) = parse_segment_index(&name) else {
            return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
        };
        seg_files.push((index, entry.path()));
    }
    seg_files.sort_by_key(|(index, _)| *index);
    let bounds = StepLogBounds::default();
    let max_segments = bounds
        .max_segments_per_channel
        .saturating_mul(LogChannel::ALL.len())
        .max(1);
    if seg_files.is_empty() || seg_files.len() > max_segments {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }
    for (expected, (actual, _)) in seg_files.iter().enumerate() {
        if u32::try_from(expected).ok() != Some(*actual) {
            return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
        }
    }

    let mut book =
        StepLogBook::new(bounds).map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    book.open_step(key.clone(), SecretRedactor::default())
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;

    let max_segment_file_bytes = SEGMENT_MAGIC
        .len()
        .saturating_add(bounds.segment_bytes)
        .saturating_add(MAX_LOG_CHUNK_BYTES)
        .saturating_add(128);
    let mut completed = false;

    for (_, path) in seg_files {
        let bytes = fs::read(&path).map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
        if bytes.len() < SEGMENT_MAGIC.len()
            || bytes.len() > max_segment_file_bytes
            || bytes.get(..SEGMENT_MAGIC.len()) != Some(SEGMENT_MAGIC.as_slice())
        {
            return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
        }
        let mut cursor = SEGMENT_MAGIC.len();
        while cursor < bytes.len() {
            let kind = *bytes
                .get(cursor)
                .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
            match kind {
                RECORD_KIND_CHUNK => {
                    if completed {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let header_end = cursor.saturating_add(CHUNK_HEADER_BYTES);
                    let header = bytes
                        .get(cursor..header_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    let channel = header
                        .get(1)
                        .copied()
                        .and_then(channel_from_byte)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    let sequence = LogSequence::new(read_le_u64(header, 2)?);
                    let offset = LogOffset::new(read_le_u64(header, 10)?);
                    let payload_len = usize::try_from(read_le_u32(header, 18)?)
                        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    if payload_len == 0 || payload_len > MAX_LOG_CHUNK_BYTES {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let payload_end = header_end.saturating_add(payload_len);
                    let frame_end = payload_end.saturating_add(CHECKSUM_BYTES);
                    let signed = bytes
                        .get(cursor..payload_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    let stored_checksum = bytes
                        .get(payload_end..frame_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    if blake3::hash(signed).as_bytes().as_slice() != stored_checksum {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let payload = bytes
                        .get(header_end..payload_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    replay_redacted_chunk(&mut book, key, channel, sequence, offset, payload)?;
                    cursor = frame_end;
                }
                RECORD_KIND_COMPLETE => {
                    if completed {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let body_end = cursor.saturating_add(COMPLETE_HEADER_BYTES);
                    let frame_end = body_end.saturating_add(CHECKSUM_BYTES);
                    let signed = bytes
                        .get(cursor..body_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    let stored_checksum = bytes
                        .get(body_end..frame_end)
                        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    if blake3::hash(signed).as_bytes().as_slice() != stored_checksum {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let final_sequence = LogSequence::new(read_le_u64(signed, 1)?);
                    let actual = book
                        .next_sequence(key)
                        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    if actual != final_sequence {
                        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
                    }
                    let _ = book
                        .finish_step(key)
                        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
                    completed = true;
                    cursor = frame_end;
                }
                _ => return Err(StepLogDiskError::Corrupt("step_log_corrupt")),
            }
        }
    }
    Ok(book)
}

/// Persist one redacted step from a [`StepLogBook`] in `KLOGSEG1` format under `root`.
///
/// # Errors
/// Returns a diagnostic code if the step does not exist or disk writes fail.
pub fn persist_step_book_to_dir(
    root: &Path,
    key: &StepLogKey,
    book: &StepLogBook,
) -> Result<(), &'static str> {
    let step_dir = root.join(step_dir_name(key));
    fs::create_dir_all(&step_dir).map_err(|_| "step_log_persist_io")?;
    let meta = StepMeta {
        schema: STEP_META_SCHEMA.to_owned(),
        attempt_id: key.attempt_id.as_str().to_owned(),
        step_id: key.step_id.as_str().to_owned(),
    };
    let encoded_meta = serde_json::to_vec(&meta).map_err(|_| "step_log_persist_encode")?;
    fs::write(step_dir.join("meta.json"), encoded_meta).map_err(|_| "step_log_persist_io")?;

    let mut seg_bytes = Vec::from(SEGMENT_MAGIC.as_slice());
    let mut cursor = LogTailCursor::start(key.clone());
    let is_complete = loop {
        let batch = book
            .tail(&cursor, MAX_LOG_READ_BYTES)
            .map_err(|_| "step_log_persist_read")?;
        for chunk in &batch.chunks {
            let payload = chunk.bytes();
            let len_u32 = u32::try_from(payload.len()).map_err(|_| "step_log_persist_bound")?;
            let mut frame = Vec::with_capacity(CHUNK_HEADER_BYTES + payload.len() + CHECKSUM_BYTES);
            frame.push(RECORD_KIND_CHUNK);
            frame.push(channel_to_byte(chunk.channel()));
            frame.extend_from_slice(&chunk.sequence().get().to_le_bytes());
            frame.extend_from_slice(&chunk.offset().get().to_le_bytes());
            frame.extend_from_slice(&len_u32.to_le_bytes());
            frame.extend_from_slice(payload);
            let checksum = blake3::hash(&frame);
            frame.extend_from_slice(checksum.as_bytes());
            seg_bytes.extend_from_slice(&frame);
        }
        cursor = batch.next_cursor;
        if batch.chunks.is_empty() {
            break batch.complete;
        }
    };
    if is_complete {
        let mut frame = Vec::with_capacity(COMPLETE_HEADER_BYTES + CHECKSUM_BYTES);
        frame.push(RECORD_KIND_COMPLETE);
        frame.extend_from_slice(&cursor.next_sequence.get().to_le_bytes());
        let checksum = blake3::hash(&frame);
        frame.extend_from_slice(checksum.as_bytes());
        seg_bytes.extend_from_slice(&frame);
    }
    fs::write(step_dir.join("seg-00000000.klog"), seg_bytes).map_err(|_| "step_log_persist_io")
}

fn replay_redacted_chunk(
    book: &mut StepLogBook,
    key: &StepLogKey,
    channel: LogChannel,
    expected_sequence: LogSequence,
    expected_offset: LogOffset,
    payload: &[u8],
) -> Result<(), StepLogDiskError> {
    let next_seq = book
        .next_sequence(key)
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    let end = book
        .channel_end(key, channel)
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    if next_seq != expected_sequence || end != expected_offset {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }
    let prepared = prepare_for_idempotent_redaction(payload);
    let receipt = book
        .append(key, channel, &prepared)
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    if receipt.chunks == 0 || receipt.buffered_bytes > 0 {
        let _ = book
            .flush(key, channel)
            .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    }
    let batch = book
        .tail(
            &LogTailCursor {
                step: key.clone(),
                next_sequence: expected_sequence,
            },
            MAX_LOG_READ_BYTES,
        )
        .map_err(|_| StepLogDiskError::Corrupt("step_log_corrupt"))?;
    let replayed = batch
        .chunks
        .first()
        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
    if batch.chunks.len() != 1
        || replayed.channel() != channel
        || replayed.sequence() != expected_sequence
        || replayed.offset() != expected_offset
        || replayed.bytes() != payload
    {
        return Err(StepLogDiskError::Corrupt("step_log_corrupt"));
    }
    Ok(())
}

fn prepare_for_idempotent_redaction(input: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(input.len());
    let mut index = 0_usize;
    while index < input.len() {
        if let Some(marker) = PREFIX_SECRET_MARKERS
            .iter()
            .filter(|marker| starts_with_ci_at(input, index, marker))
            .max_by_key(|marker| marker.len())
        {
            let after_marker = index.saturating_add(marker.len());
            let after_redacted = after_marker.saturating_add(LOG_REDACTED_MARKER.len());
            let has_redacted = input
                .get(after_marker..after_redacted)
                .is_some_and(|slice| slice == LOG_REDACTED_MARKER);
            let followed_by_delim = input
                .get(after_redacted)
                .is_none_or(|byte| is_token_delimiter(*byte));
            if has_redacted && followed_by_delim {
                if let Some(prefix) = input.get(index..after_marker) {
                    out.extend_from_slice(prefix);
                }
                out.push(b'x');
                index = after_redacted;
                continue;
            }
        }
        if let Some(byte) = input.get(index) {
            out.push(*byte);
        }
        index = index.saturating_add(1);
    }
    out
}

fn starts_with_ci_at(input: &[u8], index: usize, pattern: &[u8]) -> bool {
    input
        .get(index..index.saturating_add(pattern.len()))
        .is_some_and(|head| head.len() == pattern.len() && head.eq_ignore_ascii_case(pattern))
}

fn is_token_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(byte, b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}' | b'&')
}

fn parse_segment_index(name: &str) -> Option<u32> {
    let middle = name.strip_prefix("seg-")?.strip_suffix(".klog")?;
    if middle.len() != 8 || !middle.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    middle.parse::<u32>().ok()
}

fn channel_to_byte(channel: LogChannel) -> u8 {
    match channel {
        LogChannel::Stdout => 0,
        LogChannel::Stderr => 1,
        LogChannel::Header => 2,
    }
}

fn channel_from_byte(byte: u8) -> Option<LogChannel> {
    match byte {
        0 => Some(LogChannel::Stdout),
        1 => Some(LogChannel::Stderr),
        2 => Some(LogChannel::Header),
        _ => None,
    }
}

fn read_le_u64(slice: &[u8], start: usize) -> Result<u64, StepLogDiskError> {
    let end = start.saturating_add(8);
    let raw = slice
        .get(start..end)
        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
    let mut array = [0_u8; 8];
    array.copy_from_slice(raw);
    Ok(u64::from_le_bytes(array))
}

fn read_le_u32(slice: &[u8], start: usize) -> Result<u32, StepLogDiskError> {
    let end = start.saturating_add(4);
    let raw = slice
        .get(start..end)
        .ok_or(StepLogDiskError::Corrupt("step_log_corrupt"))?;
    let mut array = [0_u8; 4];
    array.copy_from_slice(raw);
    Ok(u32::from_le_bytes(array))
}
