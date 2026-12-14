//! Pure `no_std + alloc` indexed, redacted, multi-channel CI step logs.
//!
//! Logs are indexed by `(attempt_id, step_id, channel, offset)`. Every byte is
//! scrubbed by a deterministic per-stream [`StreamRedactor`] *before* it is
//! sealed into a [`RedactedPayload`]; the only way to obtain a
//! [`RedactedPayload`] or a [`RedactedChunk`] is through this module, so
//! unredacted bytes cannot reach persistence or readers at compile time.
//!
//! [`StepLogBook`] is the functional core of the step-log store: builders
//! append, readers pull by byte range or by tail cursor, and no reader state
//! is ever consulted on the append path, so slow or disconnected readers can
//! never backpressure builders. Shells add locking, notification, and I/O.

// r[impl kiln.ci.logs.indexed]

use alloc::collections::{BTreeMap, VecDeque};
use alloc::vec::Vec;
use core::fmt;

use crate::types::{Alias, AttemptId};
use serde::{Deserialize, Serialize};

/// Maximum raw bytes accepted by a single builder append.
pub const MAX_LOG_CHUNK_BYTES: usize = 64 * 1024;
/// Maximum bytes returned by one range read or tail batch.
pub const MAX_LOG_READ_BYTES: u64 = 1024 * 1024;
/// Maximum pending (unterminated-line) bytes buffered per channel before a forced flush.
pub const MAX_PENDING_LINE_BYTES: usize = 8 * 1024;
/// Maximum number of declared secret literals per step.
pub const MAX_DECLARED_SECRETS: usize = 64;
/// Minimum byte length of a declared secret literal (shorter literals would over-redact).
pub const MIN_SECRET_LITERAL_BYTES: usize = 4;
/// Maximum byte length of a declared secret literal.
pub const MAX_SECRET_LITERAL_BYTES: usize = 1024;
/// Default byte capacity of one log segment.
pub const DEFAULT_SEGMENT_BYTES: usize = 256 * 1024;
/// Default maximum retained segments per channel (bounded ring).
pub const DEFAULT_MAX_SEGMENTS_PER_CHANNEL: usize = 64;
/// Default maximum concurrently retained steps in one book.
pub const DEFAULT_MAX_STEPS: usize = 1024;
/// Replacement written in place of every redacted secret span.
pub const LOG_REDACTED_MARKER: &[u8] = b"[REDACTED]";

/// Look-behind window kept for a PEM `-----END ... PRIVATE KEY-----` marker
/// that may straddle a forced flush boundary.
const PEM_END_WINDOW: usize = 64;
/// Maximum distance from `-----BEGIN ` to `PRIVATE KEY-----` on the same line.
const PEM_BEGIN_WINDOW: usize = 64;
const PEM_BEGIN: &[u8] = b"-----BEGIN ";
const PEM_END: &[u8] = b"-----END ";
const PEM_KEY_SUFFIX: &[u8] = b"PRIVATE KEY-----";

/// Case-insensitive header/assignment prefixes whose following token is a
/// secret; the prefix is kept. Prose words are deliberately excluded.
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

/// Case-sensitive standalone token prefixes; the whole token (prefix included) is redacted.
const STANDALONE_TOKEN_PREFIXES: &[&[u8]] = &[
    b"ghp_",
    b"gho_",
    b"ghs_",
    b"ghu_",
    b"ghr_",
    b"github_pat_",
    b"glpat-",
    b"xoxb-",
    b"xoxp-",
    b"npm_",
    b"AKIA",
    b"sk-live-",
    b"sk-proj-",
    b"sk-ant-",
];

const _: () = assert!(MIN_SECRET_LITERAL_BYTES > 0);
const _: () = assert!(MAX_PENDING_LINE_BYTES > MAX_SECRET_LITERAL_BYTES + PEM_END_WINDOW);
const _: () = assert!(MAX_LOG_CHUNK_BYTES as u64 <= MAX_LOG_READ_BYTES);

/// Byte offset within one `(attempt, step, channel)` redacted stream.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct LogOffset(u64);

impl LogOffset {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Monotonic per-step chunk sequence spanning all channels; it records the
/// exact interleaving order of `stdout`, `stderr`, and `header` output.
#[derive(
    Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct LogSequence(u64);

impl LogSequence {
    pub const ZERO: Self = Self(0);

    #[must_use]
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    #[must_use]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// One output channel of a CI step.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogChannel {
    Stdout,
    Stderr,
    Header,
}

impl LogChannel {
    pub const ALL: [Self; 3] = [Self::Stdout, Self::Stderr, Self::Header];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stdout => "stdout",
            Self::Stderr => "stderr",
            Self::Header => "header",
        }
    }

    /// Encode this channel into its canonical 1-byte on-disk tag.
    #[must_use]
    pub const fn to_byte(self) -> u8 {
        match self {
            Self::Stdout => 0,
            Self::Stderr => 1,
            Self::Header => 2,
        }
    }

    /// Decode a canonical 1-byte on-disk channel tag.
    #[must_use]
    pub const fn from_byte(byte: u8) -> Option<Self> {
        match byte {
            0 => Some(Self::Stdout),
            1 => Some(Self::Stderr),
            2 => Some(Self::Header),
            _ => None,
        }
    }
}

/// Deterministic, path-traversal-safe directory name for `(attempt_id, step_id)`.
#[must_use]
pub fn step_dir_name(key: &StepLogKey) -> alloc::string::String {
    let mut hasher = blake3::Hasher::new();
    for field in [
        "kiln.step-log-dir.v1",
        key.attempt_id.as_str(),
        key.step_id.as_str(),
    ] {
        crate::preview::update_len_prefixed_be(&mut hasher, field.as_bytes());
    }
    let hex = hasher.finalize().to_hex();
    let short = hex.as_str().get(..32).unwrap_or(hex.as_str());
    alloc::format!("step-{short}")
}

/// Parse an 8-digit decimal segment index from a canonical `seg-NNNNNNNN.klog` filename.
#[must_use]
pub fn parse_segment_index(name: &str) -> Option<u32> {
    let middle = name.strip_prefix("seg-")?.strip_suffix(".klog")?;
    if middle.len() != 8 || !middle.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    middle.parse::<u32>().ok()
}

/// `(attempt_id, step_id)` identity of one step's logs.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepLogKey {
    pub attempt_id: AttemptId,
    pub step_id: Alias,
}

/// `(attempt_id, step_id, channel)` identity of one redacted byte stream.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogStreamKey {
    pub step: StepLogKey,
    pub channel: LogChannel,
}

/// Typed step-log failures. Every read failure is loss-visible: evicted or
/// out-of-range data is reported, never silently skipped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "error", rename_all = "snake_case")]
pub enum StepLogError {
    UnknownStep,
    StepAlreadyOpen,
    StepCapacityExceeded {
        max_steps: usize,
    },
    StepComplete,
    EmptyChunk,
    ChunkTooLarge {
        len: usize,
        max: usize,
    },
    InvalidReadBound {
        requested: u64,
        max: u64,
    },
    InvalidSecret {
        reason: &'static str,
    },
    InvalidBounds {
        reason: &'static str,
    },
    OffsetOutOfRange {
        requested: LogOffset,
        end: LogOffset,
    },
    OffsetEvicted {
        requested: LogOffset,
        retained_start: LogOffset,
    },
    SequenceAhead {
        requested: LogSequence,
        next: LogSequence,
    },
    SequenceEvicted {
        requested: LogSequence,
        resume_at: LogSequence,
    },
}

impl StepLogError {
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::UnknownStep => "step_log_unknown_step",
            Self::StepAlreadyOpen => "step_log_already_open",
            Self::StepCapacityExceeded { .. } => "step_log_capacity_exceeded",
            Self::StepComplete => "step_log_complete",
            Self::EmptyChunk => "step_log_empty_chunk",
            Self::ChunkTooLarge { .. } => "step_log_chunk_too_large",
            Self::InvalidReadBound { .. } => "step_log_invalid_read_bound",
            Self::InvalidSecret { .. } => "step_log_invalid_secret",
            Self::InvalidBounds { .. } => "step_log_invalid_bounds",
            Self::OffsetOutOfRange { .. } => "step_log_offset_out_of_range",
            Self::OffsetEvicted { .. } => "step_log_offset_evicted",
            Self::SequenceAhead { .. } => "step_log_sequence_ahead",
            Self::SequenceEvicted { .. } => "step_log_sequence_evicted",
        }
    }
}

impl fmt::Display for StepLogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

/// Validated set of declared secret literals scrubbed from a step's logs in
/// addition to the built-in standard token patterns.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct SecretRedactor {
    /// Sorted longest-first so overlapping literals redact maximally.
    literals: Vec<Vec<u8>>,
}

impl fmt::Debug for SecretRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never print secret material.
        f.debug_struct("SecretRedactor")
            .field("declared_literals", &self.literals.len())
            .finish()
    }
}

impl SecretRedactor {
    /// Build a redactor from declared secret literals.
    pub fn new<I, S>(declared: I) -> Result<Self, StepLogError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<[u8]>,
    {
        let mut literals: Vec<Vec<u8>> = Vec::new();
        for secret in declared {
            let bytes = secret.as_ref();
            if literals.len() >= MAX_DECLARED_SECRETS {
                return Err(StepLogError::InvalidSecret {
                    reason: "declared secret count exceeds its named bound",
                });
            }
            if bytes.len() < MIN_SECRET_LITERAL_BYTES || bytes.len() > MAX_SECRET_LITERAL_BYTES {
                return Err(StepLogError::InvalidSecret {
                    reason: "declared secret length outside its named bounds",
                });
            }
            if bytes.iter().any(|byte| matches!(byte, b'\n' | b'\r')) {
                return Err(StepLogError::InvalidSecret {
                    reason: "declared secret must not contain line terminators",
                });
            }
            if !literals.iter().any(|existing| existing.as_slice() == bytes) {
                literals.push(bytes.to_vec());
            }
        }
        literals.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
        Ok(Self { literals })
    }

    /// Bytes retained across a forced flush so no pattern straddles it.
    fn carry_window(&self) -> usize {
        let longest_literal = self.literals.first().map_or(0, Vec::len);
        let longest_marker = PREFIX_SECRET_MARKERS
            .iter()
            .chain(STANDALONE_TOKEN_PREFIXES.iter())
            .map(|marker| marker.len())
            .chain([PEM_BEGIN_WINDOW, PEM_END_WINDOW])
            .max()
            .unwrap_or(0);
        longest_literal.max(longest_marker).saturating_sub(1)
    }
}

/// Bytes that have passed through a [`StreamRedactor`]. Constructible only in
/// this module, so persistence APIs taking it cannot receive raw output.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RedactedPayload {
    bytes: Vec<u8>,
    redactions: u32,
}

impl RedactedPayload {
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    #[must_use]
    pub const fn redactions(&self) -> u32 {
        self.redactions
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
}

/// Deterministic, line-buffered, per-stream redaction state.
///
/// Output is released at line terminators (`\n` or `\r`) or when the pending
/// buffer reaches [`MAX_PENDING_LINE_BYTES`]; forced flushes retain a carry
/// window so declared literals and token prefixes are never split, and token
/// / PEM state carries across flushes.
#[derive(Clone, Default, Eq, PartialEq)]
pub struct StreamRedactor {
    pending: Vec<u8>,
    in_token: bool,
    in_pem: bool,
}

impl fmt::Debug for StreamRedactor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamRedactor")
            .field("pending_bytes", &self.pending.len())
            .field("in_token", &self.in_token)
            .field("in_pem", &self.in_pem)
            .finish()
    }
}

struct ScanResult {
    consumed: usize,
}

impl StreamRedactor {
    /// Number of raw bytes buffered awaiting a line terminator.
    #[must_use]
    pub fn pending_len(&self) -> usize {
        self.pending.len()
    }

    /// Feed raw bytes; returns redacted bytes ready to persist.
    pub fn push(
        &mut self,
        secrets: &SecretRedactor,
        raw: &[u8],
    ) -> Result<RedactedPayload, StepLogError> {
        if raw.is_empty() {
            return Err(StepLogError::EmptyChunk);
        }
        if raw.len() > MAX_LOG_CHUNK_BYTES {
            return Err(StepLogError::ChunkTooLarge {
                len: raw.len(),
                max: MAX_LOG_CHUNK_BYTES,
            });
        }
        let mut out = RedactedPayload {
            bytes: Vec::with_capacity(raw.len()),
            redactions: 0,
        };
        for piece in raw.chunks(MAX_PENDING_LINE_BYTES) {
            self.pending.extend_from_slice(piece);
            self.release(secrets, &mut out);
        }
        Ok(out)
    }

    /// Release every buffered byte (end of output or explicit flush).
    pub fn finish(&mut self, secrets: &SecretRedactor) -> RedactedPayload {
        let mut out = RedactedPayload {
            bytes: Vec::new(),
            redactions: 0,
        };
        self.release(secrets, &mut out);
        let input = core::mem::take(&mut self.pending);
        if !input.is_empty() {
            // `at_end` consumes the whole buffer: PEM bodies and token tails are dropped.
            let _scan: ScanResult = self.scan(secrets, &input, input.len(), true, &mut out);
        }
        out
    }

    fn release(&mut self, secrets: &SecretRedactor, out: &mut RedactedPayload) {
        // Every complete line (through the last terminator) is released at once.
        if let Some(terminator) = self
            .pending
            .iter()
            .rposition(|byte| matches!(byte, b'\n' | b'\r'))
        {
            let lines: Vec<u8> = self.pending.drain(..=terminator).collect();
            // `at_end` scans consume the whole input, so nothing is left behind.
            let _scan: ScanResult = self.scan(secrets, &lines, lines.len(), true, out);
        }
        // Forced flush of an over-long unterminated line, keeping a carry window.
        if self.pending.len() >= MAX_PENDING_LINE_BYTES {
            let input = core::mem::take(&mut self.pending);
            let limit = input.len().saturating_sub(secrets.carry_window());
            let scan = self.scan(secrets, &input, limit, false, out);
            if let Some(rest) = input.get(scan.consumed..) {
                self.pending.extend_from_slice(rest);
            }
        }
    }

    fn scan(
        &mut self,
        secrets: &SecretRedactor,
        input: &[u8],
        limit: usize,
        at_end: bool,
        out: &mut RedactedPayload,
    ) -> ScanResult {
        let len = input.len();
        let mut index = 0_usize;
        loop {
            if self.in_token {
                let token = token_len(input, index);
                index = index.saturating_add(token);
                if index >= len {
                    return ScanResult { consumed: len };
                }
                self.in_token = false;
            }
            if self.in_pem {
                match find_pem_end(input, index) {
                    Some(after_end) => {
                        index = after_end;
                        self.in_pem = false;
                    }
                    None => {
                        let keep_from = if at_end {
                            len
                        } else {
                            len.saturating_sub(PEM_END_WINDOW).max(index)
                        };
                        return ScanResult {
                            consumed: keep_from,
                        };
                    }
                }
            }
            if index >= limit {
                return ScanResult { consumed: index };
            }
            if let Some(literal) = secrets
                .literals
                .iter()
                .find(|literal| starts_with_at(input, index, literal))
            {
                out.bytes.extend_from_slice(LOG_REDACTED_MARKER);
                out.redactions = out.redactions.saturating_add(1);
                index = index.saturating_add(literal.len());
                continue;
            }
            if starts_with_at(input, index, PEM_BEGIN)
                && let Some(after_begin) = find_pem_begin_end(input, index)
            {
                out.bytes.extend_from_slice(LOG_REDACTED_MARKER);
                out.redactions = out.redactions.saturating_add(1);
                index = after_begin;
                self.in_pem = true;
                continue;
            }
            if let Some(marker) = PREFIX_SECRET_MARKERS
                .iter()
                .filter(|marker| starts_with_ci_at(input, index, marker))
                .max_by_key(|marker| marker.len())
            {
                if let Some(prefix) = input.get(index..index.saturating_add(marker.len())) {
                    out.bytes.extend_from_slice(prefix);
                }
                index = index.saturating_add(marker.len());
                let token = token_len(input, index);
                index = index.saturating_add(token);
                if token > 0 || index >= len {
                    out.bytes.extend_from_slice(LOG_REDACTED_MARKER);
                    out.redactions = out.redactions.saturating_add(1);
                }
                if index >= len {
                    self.in_token = true;
                }
                continue;
            }
            if at_word_boundary(input, index)
                && let Some(prefix) = STANDALONE_TOKEN_PREFIXES
                    .iter()
                    .find(|prefix| starts_with_at(input, index, prefix))
            {
                out.bytes.extend_from_slice(LOG_REDACTED_MARKER);
                out.redactions = out.redactions.saturating_add(1);
                index = index.saturating_add(prefix.len());
                index = index.saturating_add(token_len(input, index));
                if index >= len {
                    self.in_token = true;
                }
                continue;
            }
            if let Some(byte) = input.get(index) {
                out.bytes.push(*byte);
            }
            index = index.saturating_add(1);
        }
    }
}

/// Convert already-redacted `<prefix_marker>[REDACTED]` spans to `<prefix_marker>x`
/// so passing them back through [`StreamRedactor`] (with empty declared secrets)
/// yields the exact original redacted bytes without double-redacting the trailing `]`.
#[must_use]
pub fn prepare_for_idempotent_redaction(input: &[u8]) -> Vec<u8> {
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

fn is_token_delimiter(byte: u8) -> bool {
    byte.is_ascii_whitespace()
        || matches!(byte, b',' | b';' | b'"' | b'\'' | b')' | b']' | b'}' | b'&')
}

fn token_len(input: &[u8], from: usize) -> usize {
    input.get(from..).map_or(0, |rest| {
        rest.iter()
            .take_while(|byte| !is_token_delimiter(**byte))
            .count()
    })
}

fn starts_with_at(input: &[u8], index: usize, pattern: &[u8]) -> bool {
    input
        .get(index..)
        .is_some_and(|rest| rest.starts_with(pattern))
}

fn starts_with_ci_at(input: &[u8], index: usize, pattern: &[u8]) -> bool {
    input
        .get(index..index.saturating_add(pattern.len()))
        .is_some_and(|head| head.len() == pattern.len() && head.eq_ignore_ascii_case(pattern))
}

fn at_word_boundary(input: &[u8], index: usize) -> bool {
    index == 0
        || index
            .checked_sub(1)
            .and_then(|previous| input.get(previous))
            .is_none_or(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Position just after `PRIVATE KEY-----` for a `-----BEGIN ` at `index`, on the same line.
fn find_pem_begin_end(input: &[u8], index: usize) -> Option<usize> {
    let window_end = index
        .saturating_add(PEM_BEGIN.len())
        .saturating_add(PEM_BEGIN_WINDOW)
        .min(input.len());
    let window = input.get(index..window_end)?;
    let line = window
        .iter()
        .position(|byte| matches!(byte, b'\n' | b'\r'))
        .map_or(window, |stop| window.get(..stop).unwrap_or(window));
    let found = find_subslice(line, PEM_KEY_SUFFIX)?;
    Some(
        index
            .saturating_add(found)
            .saturating_add(PEM_KEY_SUFFIX.len()),
    )
}

/// Position just after a `-----END ... PRIVATE KEY-----` marker at or after `index`.
fn find_pem_end(input: &[u8], index: usize) -> Option<usize> {
    let rest = input.get(index..)?;
    let end_at = find_subslice(rest, PEM_END)?;
    let after_end = rest.get(end_at..)?;
    let suffix_at = find_subslice(after_end, PEM_KEY_SUFFIX)?;
    Some(
        index
            .saturating_add(end_at)
            .saturating_add(suffix_at)
            .saturating_add(PEM_KEY_SUFFIX.len()),
    )
}

/// One sealed, redacted, indexed chunk. Only produced by [`StepLogBook`]; it
/// intentionally does not implement `Deserialize`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct RedactedChunk {
    stream: LogStreamKey,
    offset: LogOffset,
    sequence: LogSequence,
    bytes: Vec<u8>,
}

impl RedactedChunk {
    #[must_use]
    pub fn stream(&self) -> &LogStreamKey {
        &self.stream
    }

    #[must_use]
    pub const fn channel(&self) -> LogChannel {
        self.stream.channel
    }

    #[must_use]
    pub const fn offset(&self) -> LogOffset {
        self.offset
    }

    #[must_use]
    pub const fn sequence(&self) -> LogSequence {
        self.sequence
    }

    #[must_use]
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Exclusive end offset of this chunk within its channel stream.
    #[must_use]
    pub fn end_offset(&self) -> LogOffset {
        LogOffset(self.offset.0.saturating_add(len_u64(self.bytes.len())))
    }
}

/// Bounded byte-range read of one channel stream.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogRangeQuery {
    pub stream: LogStreamKey,
    pub start: LogOffset,
    pub max_bytes: u64,
}

impl LogRangeQuery {
    pub fn admit(&self) -> Result<(), StepLogError> {
        admit_read_bound(self.max_bytes)
    }
}

/// Result of a [`LogRangeQuery`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct LogRangeView {
    pub stream: LogStreamKey,
    pub start: LogOffset,
    /// Exclusive end of the returned bytes.
    pub end: LogOffset,
    pub retained_start: LogOffset,
    pub channel_end: LogOffset,
    pub complete: bool,
    pub bytes: Vec<u8>,
}

/// Resumable live-tail cursor across all channels of one step.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogTailCursor {
    pub step: StepLogKey,
    pub next_sequence: LogSequence,
}

impl LogTailCursor {
    #[must_use]
    pub fn start(step: StepLogKey) -> Self {
        Self {
            step,
            next_sequence: LogSequence::ZERO,
        }
    }
}

/// One batch of interleaved chunks pulled from a tail cursor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
pub struct TailBatch {
    pub chunks: Vec<RedactedChunk>,
    pub next_cursor: LogTailCursor,
    /// The step is finished and the cursor has consumed every retained chunk.
    pub complete: bool,
}

/// Admission receipt for one builder append.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct AppendReceipt {
    pub persisted_bytes: u64,
    pub chunks: u32,
    pub redactions: u32,
    pub buffered_bytes: u64,
    pub channel_end: LogOffset,
    pub next_sequence: LogSequence,
}

/// Bounded storage shape for a [`StepLogBook`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StepLogBounds {
    pub max_steps: usize,
    pub segment_bytes: usize,
    pub max_segments_per_channel: usize,
}

impl Default for StepLogBounds {
    fn default() -> Self {
        Self {
            max_steps: DEFAULT_MAX_STEPS,
            segment_bytes: DEFAULT_SEGMENT_BYTES,
            max_segments_per_channel: DEFAULT_MAX_SEGMENTS_PER_CHANNEL,
        }
    }
}

impl StepLogBounds {
    pub fn admit(&self) -> Result<(), StepLogError> {
        if self.max_steps == 0 {
            return Err(StepLogError::InvalidBounds {
                reason: "max_steps must be positive",
            });
        }
        if self.segment_bytes == 0 {
            return Err(StepLogError::InvalidBounds {
                reason: "segment_bytes must be positive",
            });
        }
        if self.max_segments_per_channel == 0 {
            return Err(StepLogError::InvalidBounds {
                reason: "max_segments_per_channel must be positive",
            });
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Segment {
    base: u64,
    bytes: Vec<u8>,
}

impl Segment {
    fn end(&self) -> u64 {
        self.base.saturating_add(len_u64(self.bytes.len()))
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ChannelLog {
    redactor: StreamRedactor,
    segments: VecDeque<Segment>,
    retained_start: u64,
    end: u64,
}

impl ChannelLog {
    fn write(&mut self, bounds: &StepLogBounds, mut bytes: &[u8]) -> u64 {
        while !bytes.is_empty() {
            let needs_segment = self
                .segments
                .back()
                .is_none_or(|segment| segment.bytes.len() >= bounds.segment_bytes);
            if needs_segment {
                self.segments.push_back(Segment {
                    base: self.end,
                    bytes: Vec::new(),
                });
            }
            let Some(segment) = self.segments.back_mut() else {
                break;
            };
            let room = bounds.segment_bytes.saturating_sub(segment.bytes.len());
            let take = room.min(bytes.len());
            let Some((head, tail)) = bytes.split_at_checked(take) else {
                break;
            };
            segment.bytes.extend_from_slice(head);
            self.end = self.end.saturating_add(len_u64(take));
            bytes = tail;
        }
        let mut evicted_through = self.retained_start;
        while self.segments.len() > bounds.max_segments_per_channel {
            if let Some(dropped) = self.segments.pop_front() {
                evicted_through = dropped.end();
            }
        }
        self.retained_start = evicted_through;
        evicted_through
    }

    fn read(&self, start: u64, max_bytes: u64) -> Vec<u8> {
        let stop = start.saturating_add(max_bytes).min(self.end);
        let mut out = Vec::new();
        for segment in &self.segments {
            if segment.end() <= start || segment.base >= stop {
                continue;
            }
            let from = usize_of(start.saturating_sub(segment.base));
            let to = usize_of(stop.saturating_sub(segment.base)).min(segment.bytes.len());
            if let Some(slice) = segment.bytes.get(from..to) {
                out.extend_from_slice(slice);
            }
        }
        out
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SequenceEntry {
    sequence: u64,
    channel: LogChannel,
    offset: u64,
    len: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct StepLog {
    secrets: SecretRedactor,
    channels: BTreeMap<LogChannel, ChannelLog>,
    index: VecDeque<SequenceEntry>,
    next_sequence: u64,
    complete: bool,
}

impl StepLog {
    fn channel(&self, channel: LogChannel) -> Option<&ChannelLog> {
        self.channels.get(&channel)
    }

    fn persist(
        &mut self,
        bounds: &StepLogBounds,
        channel: LogChannel,
        payload: &RedactedPayload,
    ) -> u32 {
        let mut chunks = 0_u32;
        for piece in payload.bytes.chunks(MAX_LOG_CHUNK_BYTES) {
            let log = self.channels.entry(channel).or_default();
            let offset = log.end;
            let evicted_through = log.write(bounds, piece);
            self.index.push_back(SequenceEntry {
                sequence: self.next_sequence,
                channel,
                offset,
                len: len_u64(piece.len()),
            });
            self.next_sequence = self.next_sequence.saturating_add(1);
            chunks = chunks.saturating_add(1);
            // Entries whose bytes were (even partially) evicted are no longer servable.
            self.index
                .retain(|entry| entry.channel != channel || entry.offset >= evicted_through);
        }
        chunks
    }
}

/// Pure append-only, segmented, bounded step-log book.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StepLogBook {
    bounds: StepLogBounds,
    steps: BTreeMap<StepLogKey, StepLog>,
}

impl StepLogBook {
    pub fn new(bounds: StepLogBounds) -> Result<Self, StepLogError> {
        bounds.admit()?;
        Ok(Self {
            bounds,
            steps: BTreeMap::new(),
        })
    }

    #[must_use]
    pub const fn bounds(&self) -> StepLogBounds {
        self.bounds
    }

    /// Open a step with its declared secret literals.
    pub fn open_step(
        &mut self,
        key: StepLogKey,
        secrets: SecretRedactor,
    ) -> Result<(), StepLogError> {
        if self.steps.contains_key(&key) {
            return Err(StepLogError::StepAlreadyOpen);
        }
        if self.steps.len() >= self.bounds.max_steps {
            return Err(StepLogError::StepCapacityExceeded {
                max_steps: self.bounds.max_steps,
            });
        }
        let channels = LogChannel::ALL
            .into_iter()
            .map(|channel| (channel, ChannelLog::default()))
            .collect();
        self.steps.insert(
            key,
            StepLog {
                secrets,
                channels,
                index: VecDeque::new(),
                next_sequence: 0,
                complete: false,
            },
        );
        Ok(())
    }

    /// Drop a step's retained logs (retention-shell decision).
    pub fn close_step(&mut self, key: &StepLogKey) -> Result<(), StepLogError> {
        self.steps
            .remove(key)
            .map(|_| ())
            .ok_or(StepLogError::UnknownStep)
    }

    fn commit_redacted(
        &mut self,
        key: &StepLogKey,
        channel: LogChannel,
        produce: impl FnOnce(&mut ChannelLog, &SecretRedactor) -> Result<RedactedPayload, StepLogError>,
    ) -> Result<AppendReceipt, StepLogError> {
        let bounds = self.bounds;
        let step = self.steps.get_mut(key).ok_or(StepLogError::UnknownStep)?;
        if step.complete {
            return Err(StepLogError::StepComplete);
        }
        let secrets = step.secrets.clone();
        let log = step.channels.entry(channel).or_default();
        let payload = produce(log, &secrets)?;
        let chunks = step.persist(&bounds, channel, &payload);
        Ok(Self::receipt(step, channel, &payload, chunks))
    }

    /// Redact and append raw builder output. Never consults reader state.
    pub fn append(
        &mut self,
        key: &StepLogKey,
        channel: LogChannel,
        raw: &[u8],
    ) -> Result<AppendReceipt, StepLogError> {
        self.commit_redacted(key, channel, |log, secrets| log.redactor.push(secrets, raw))
    }

    /// Release a channel's buffered partial line (e.g. on an idle timer).
    pub fn flush(
        &mut self,
        key: &StepLogKey,
        channel: LogChannel,
    ) -> Result<AppendReceipt, StepLogError> {
        self.commit_redacted(key, channel, |log, secrets| {
            Ok(log.redactor.finish(secrets))
        })
    }

    /// Flush every channel and seal the step against further appends.
    pub fn finish_step(&mut self, key: &StepLogKey) -> Result<LogSequence, StepLogError> {
        for channel in LogChannel::ALL {
            let _receipt: AppendReceipt = self.flush(key, channel)?;
        }
        let step = self.steps.get_mut(key).ok_or(StepLogError::UnknownStep)?;
        step.complete = true;
        Ok(LogSequence(step.next_sequence))
    }

    fn receipt(
        step: &StepLog,
        channel: LogChannel,
        payload: &RedactedPayload,
        chunks: u32,
    ) -> AppendReceipt {
        let log = step.channel(channel);
        AppendReceipt {
            persisted_bytes: len_u64(payload.bytes.len()),
            chunks,
            redactions: payload.redactions,
            buffered_bytes: log.map_or(0, |log| len_u64(log.redactor.pending_len())),
            channel_end: LogOffset(log.map_or(0, |log| log.end)),
            next_sequence: LogSequence(step.next_sequence),
        }
    }

    /// Deterministic bounded byte-range read of one channel.
    pub fn read_range(&self, query: &LogRangeQuery) -> Result<LogRangeView, StepLogError> {
        query.admit()?;
        let step = self
            .steps
            .get(&query.stream.step)
            .ok_or(StepLogError::UnknownStep)?;
        let log = step
            .channel(query.stream.channel)
            .ok_or(StepLogError::UnknownStep)?;
        let start = query.start.0;
        if start > log.end {
            return Err(StepLogError::OffsetOutOfRange {
                requested: query.start,
                end: LogOffset(log.end),
            });
        }
        if start < log.retained_start {
            return Err(StepLogError::OffsetEvicted {
                requested: query.start,
                retained_start: LogOffset(log.retained_start),
            });
        }
        let bytes = log.read(start, query.max_bytes);
        Ok(LogRangeView {
            stream: query.stream.clone(),
            start: query.start,
            end: LogOffset(start.saturating_add(len_u64(bytes.len()))),
            retained_start: LogOffset(log.retained_start),
            channel_end: LogOffset(log.end),
            complete: step.complete,
            bytes,
        })
    }

    /// Pull interleaved chunks at or after `cursor`, up to `max_bytes`
    /// (always at least one chunk when available so readers make progress).
    pub fn tail(&self, cursor: &LogTailCursor, max_bytes: u64) -> Result<TailBatch, StepLogError> {
        admit_read_bound(max_bytes)?;
        let step = self
            .steps
            .get(&cursor.step)
            .ok_or(StepLogError::UnknownStep)?;
        let requested = cursor.next_sequence.0;
        if requested > step.next_sequence {
            return Err(StepLogError::SequenceAhead {
                requested: cursor.next_sequence,
                next: LogSequence(step.next_sequence),
            });
        }
        let position = step
            .index
            .partition_point(|entry| entry.sequence < requested);
        if let Some(first) = step.index.get(position)
            && first.sequence != requested
        {
            return Err(StepLogError::SequenceEvicted {
                requested: cursor.next_sequence,
                resume_at: LogSequence(first.sequence),
            });
        }
        if position == step.index.len() && requested < step.next_sequence {
            return Err(StepLogError::SequenceEvicted {
                requested: cursor.next_sequence,
                resume_at: LogSequence(step.next_sequence),
            });
        }
        let mut chunks = Vec::new();
        let mut total = 0_u64;
        let mut next = requested;
        for entry in step.index.iter().skip(position) {
            if !chunks.is_empty() && total.saturating_add(entry.len) > max_bytes {
                break;
            }
            let Some(log) = step.channel(entry.channel) else {
                break;
            };
            chunks.push(RedactedChunk {
                stream: LogStreamKey {
                    step: cursor.step.clone(),
                    channel: entry.channel,
                },
                offset: LogOffset(entry.offset),
                sequence: LogSequence(entry.sequence),
                bytes: log.read(entry.offset, entry.len),
            });
            total = total.saturating_add(entry.len);
            next = entry.sequence.saturating_add(1);
        }
        Ok(TailBatch {
            chunks,
            next_cursor: LogTailCursor {
                step: cursor.step.clone(),
                next_sequence: LogSequence(next),
            },
            complete: step.complete && next == step.next_sequence,
        })
    }

    /// Exclusive end offset of a channel stream.
    pub fn channel_end(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
    ) -> Result<LogOffset, StepLogError> {
        let step = self.steps.get(key).ok_or(StepLogError::UnknownStep)?;
        Ok(LogOffset(step.channel(channel).map_or(0, |log| log.end)))
    }

    /// Next sequence the step will assign.
    pub fn next_sequence(&self, key: &StepLogKey) -> Result<LogSequence, StepLogError> {
        let step = self.steps.get(key).ok_or(StepLogError::UnknownStep)?;
        Ok(LogSequence(step.next_sequence))
    }

    #[must_use]
    pub fn step_count(&self) -> usize {
        self.steps.len()
    }
}

fn admit_read_bound(max_bytes: u64) -> Result<(), StepLogError> {
    if max_bytes == 0 || max_bytes > MAX_LOG_READ_BYTES {
        return Err(StepLogError::InvalidReadBound {
            requested: max_bytes,
            max: MAX_LOG_READ_BYTES,
        });
    }
    Ok(())
}

fn len_u64(len: usize) -> u64 {
    u64::try_from(len).unwrap_or(u64::MAX)
}

fn usize_of(value: u64) -> usize {
    usize::try_from(value).unwrap_or(usize::MAX)
}

#[cfg(test)]
mod tests;
