//! Decoupled append-only segmented CI step-log store.
//!
//! Thin imperative shell over the pure `kiln_ci_core::ci_scheduler::step_logs`
//! book: it owns locking, optional durable on-disk segment persistence, and
//! live-tail notification. Builders append under a short critical section and
//! then publish a non-blocking `tokio::sync::watch` generation bump; readers
//! pull by byte range or tail cursor and are never consulted on the append
//! path, so slow or disconnected readers cannot backpressure builders. Every
//! byte is redacted by the pure core before it is persisted into a segment.

// r[impl kiln.ci.logs.indexed]

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_ci_core::ci_scheduler::step_logs::{
    AppendReceipt, LOG_REDACTED_MARKER, LogChannel, LogOffset, LogRangeQuery, LogRangeView,
    LogSequence, LogTailCursor, MAX_LOG_CHUNK_BYTES, MAX_LOG_READ_BYTES, MAX_PENDING_LINE_BYTES,
    RedactedChunk, SecretRedactor, StepLogBook, StepLogBounds, StepLogError, StepLogKey, TailBatch,
};
use kiln_types::{Alias, AttemptId};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// Monotonic store-wide append generation published to live-tail waiters.
pub type AppendGeneration = u64;

/// Magic header written at the start of every bounded step-log segment file.
pub const SEGMENT_MAGIC: &[u8; 8] = b"KLOGSEG1";
const STEP_META_SCHEMA: &str = "kiln.step-log-step.v1";
const RECORD_KIND_CHUNK: u8 = 1;
const RECORD_KIND_COMPLETE: u8 = 2;
const CHUNK_HEADER_BYTES: usize = 1 + 1 + 8 + 8 + 4;
const COMPLETE_HEADER_BYTES: usize = 1 + 8;
const CHECKSUM_BYTES: usize = blake3::OUT_LEN;
const MAX_META_BYTES: usize = 4_096;

/// Prefix markers matched by `kiln_ci_core::ci_scheduler::step_logs::StreamRedactor`.
/// Used during on-disk reload so already-redacted `<marker>[REDACTED]` spans
/// round-trip through `StreamRedactor` byte-for-byte without appending an extra `]`.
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

/// Typed fail-closed error when opening or recovering a durable on-disk log store.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StepLogPersistenceError {
    Core(StepLogError),
    InvalidDirectory {
        reason: &'static str,
    },
    Io {
        operation: &'static str,
        kind: String,
    },
    CorruptSegment {
        file: String,
        reason: &'static str,
    },
}

impl From<StepLogError> for StepLogPersistenceError {
    fn from(error: StepLogError) -> Self {
        Self::Core(error)
    }
}

impl fmt::Display for StepLogPersistenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Core(error) => write!(f, "{error}"),
            Self::InvalidDirectory { reason } => write!(f, "invalid step log directory: {reason}"),
            Self::Io { operation, kind } => write!(f, "step log {operation} failed: {kind}"),
            Self::CorruptSegment { file, reason } => {
                write!(f, "corrupt step log segment {file}: {reason}")
            }
        }
    }
}

impl std::error::Error for StepLogPersistenceError {}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StepMeta {
    schema: String,
    attempt_id: String,
    step_id: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ActiveSegment {
    index: u32,
    size: usize,
}

#[derive(Debug)]
struct DiskBackend {
    root: PathBuf,
    bounds: StepLogBounds,
    segments: BTreeMap<StepLogKey, ActiveSegment>,
}

impl DiskBackend {
    fn open(
        root: PathBuf,
        bounds: StepLogBounds,
    ) -> Result<(Self, StepLogBook), StepLogPersistenceError> {
        bounds.admit()?;
        if root.as_os_str().is_empty() {
            return Err(StepLogPersistenceError::InvalidDirectory {
                reason: "storage path must not be empty",
            });
        }
        if root.exists() && !root.is_dir() {
            return Err(StepLogPersistenceError::InvalidDirectory {
                reason: "storage path exists and is not a directory",
            });
        }
        fs::create_dir_all(&root).map_err(|error| io_error("create_dir_all", &error))?;

        let mut step_dirs: Vec<(String, PathBuf)> = Vec::new();
        for entry in fs::read_dir(&root).map_err(|error| io_error("read_dir", &error))? {
            let entry = entry.map_err(|error| io_error("read_dir_entry", &error))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with("step-") {
                continue;
            }
            let path = entry.path();
            if !path.is_dir() {
                return Err(StepLogPersistenceError::CorruptSegment {
                    file: name,
                    reason: "step entry is not a directory",
                });
            }
            step_dirs.push((name, path));
        }
        step_dirs.sort_by(|left, right| left.0.cmp(&right.0));

        let mut book = StepLogBook::new(bounds)?;
        let mut segments = BTreeMap::new();
        for (dir_name, step_dir) in step_dirs {
            let (key, active) = reload_step_dir(&mut book, bounds, &dir_name, &step_dir)?;
            segments.insert(key, active);
        }

        Ok((
            Self {
                root,
                bounds,
                segments,
            },
            book,
        ))
    }

    fn max_disk_segments(&self) -> usize {
        self.bounds
            .max_segments_per_channel
            .saturating_mul(LogChannel::ALL.len())
            .max(1)
    }

    fn step_dir(&self, key: &StepLogKey) -> PathBuf {
        self.root.join(step_dir_name(key))
    }

    fn init_step(&mut self, key: &StepLogKey) -> Result<(), StepLogPersistenceError> {
        let dir = self.step_dir(key);
        fs::create_dir_all(&dir).map_err(|error| io_error("create_step_dir", &error))?;
        let meta = StepMeta {
            schema: STEP_META_SCHEMA.to_owned(),
            attempt_id: key.attempt_id.as_str().to_owned(),
            step_id: key.step_id.as_str().to_owned(),
        };
        let encoded = serde_json::to_vec(&meta).map_err(|_| StepLogPersistenceError::Io {
            operation: "encode_meta",
            kind: "serialization_failed".to_owned(),
        })?;
        let tmp_path = dir.join("meta.json.tmp");
        let meta_path = dir.join("meta.json");
        {
            let mut file =
                File::create(&tmp_path).map_err(|error| io_error("create_meta", &error))?;
            file.write_all(&encoded)
                .map_err(|error| io_error("write_meta", &error))?;
            file.sync_all()
                .map_err(|error| io_error("sync_meta", &error))?;
        }
        fs::rename(&tmp_path, &meta_path).map_err(|error| io_error("rename_meta", &error))?;
        let seg_path = dir.join(segment_file_name(0));
        {
            let mut file =
                File::create(&seg_path).map_err(|error| io_error("create_segment", &error))?;
            file.write_all(SEGMENT_MAGIC)
                .map_err(|error| io_error("write_segment_magic", &error))?;
            file.sync_all()
                .map_err(|error| io_error("sync_segment", &error))?;
        }
        self.segments.insert(
            key.clone(),
            ActiveSegment {
                index: 0,
                size: SEGMENT_MAGIC.len(),
            },
        );
        Ok(())
    }

    fn append_frame(
        &mut self,
        key: &StepLogKey,
        frame: &[u8],
    ) -> Result<(), StepLogPersistenceError> {
        let dir = self.step_dir(key);
        let max_segments = self.max_disk_segments();
        let active = self.segments.entry(key.clone()).or_insert(ActiveSegment {
            index: 0,
            size: SEGMENT_MAGIC.len(),
        });
        let must_rotate = active.size > SEGMENT_MAGIC.len()
            && active.size.saturating_add(frame.len()) > self.bounds.segment_bytes;
        if must_rotate {
            let next_index =
                active
                    .index
                    .checked_add(1)
                    .ok_or(StepLogPersistenceError::CorruptSegment {
                        file: step_dir_name(key),
                        reason: "segment index overflow",
                    })?;
            if usize::try_from(next_index).unwrap_or(usize::MAX) >= max_segments {
                return Err(StepLogPersistenceError::Core(StepLogError::InvalidBounds {
                    reason: "on-disk segment count exceeded bound",
                }));
            }
            let next_path = dir.join(segment_file_name(next_index));
            let mut file =
                File::create(&next_path).map_err(|error| io_error("rotate_segment", &error))?;
            file.write_all(SEGMENT_MAGIC)
                .map_err(|error| io_error("write_rotated_magic", &error))?;
            file.write_all(frame)
                .map_err(|error| io_error("write_rotated_frame", &error))?;
            file.sync_all()
                .map_err(|error| io_error("sync_rotated_segment", &error))?;
            active.index = next_index;
            active.size = SEGMENT_MAGIC.len().saturating_add(frame.len());
            return Ok(());
        }
        let seg_path = dir.join(segment_file_name(active.index));
        let mut file = OpenOptions::new()
            .append(true)
            .open(&seg_path)
            .map_err(|error| io_error("open_segment", &error))?;
        file.write_all(frame)
            .map_err(|error| io_error("write_frame", &error))?;
        file.sync_all()
            .map_err(|error| io_error("sync_frame", &error))?;
        active.size = active.size.saturating_add(frame.len());
        Ok(())
    }

    fn append_chunks(
        &mut self,
        key: &StepLogKey,
        chunks: &[RedactedChunk],
    ) -> Result<(), StepLogPersistenceError> {
        for chunk in chunks {
            let frame = encode_chunk_frame(chunk)?;
            self.append_frame(key, &frame)?;
        }
        Ok(())
    }

    fn append_complete(
        &mut self,
        key: &StepLogKey,
        final_sequence: LogSequence,
    ) -> Result<(), StepLogPersistenceError> {
        let frame = encode_complete_frame(final_sequence);
        self.append_frame(key, &frame)
    }

    fn remove_step(&mut self, key: &StepLogKey) -> Result<(), StepLogPersistenceError> {
        self.segments.remove(key);
        let dir = self.step_dir(key);
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|error| io_error("remove_step_dir", &error))?;
        }
        Ok(())
    }
}

#[derive(Debug)]
struct StoreState {
    book: StepLogBook,
    disk: Option<DiskBackend>,
}

/// Thread-safe, cloneable handle to one bounded step-log store.
#[derive(Clone, Debug)]
pub struct StepLogStore {
    state: Arc<Mutex<StoreState>>,
    appended: Arc<watch::Sender<AppendGeneration>>,
    storage_dir: Option<Arc<PathBuf>>,
}

impl StepLogStore {
    /// Create an empty in-memory store with admitted bounds.
    pub fn new(bounds: StepLogBounds) -> Result<Self, StepLogError> {
        let book = StepLogBook::new(bounds)?;
        let (appended, _initial) = watch::channel(0);
        Ok(Self {
            state: Arc::new(Mutex::new(StoreState { book, disk: None })),
            appended: Arc::new(appended),
            storage_dir: None,
        })
    }

    /// Open (or create) a durable on-disk segmented store using default bounds.
    ///
    /// Existing redacted segments under `path` are verified (magic, bounds,
    /// contiguous sequence/offset, BLAKE3 checksum per frame) and reloaded
    /// fail-closed before returning.
    pub fn open_dir(path: impl AsRef<Path>) -> Result<Self, StepLogPersistenceError> {
        Self::open_dir_with_bounds(path, StepLogBounds::default())
    }

    /// Open (or create) a durable on-disk segmented store with explicit bounds.
    pub fn open_dir_with_bounds(
        path: impl AsRef<Path>,
        bounds: StepLogBounds,
    ) -> Result<Self, StepLogPersistenceError> {
        let root = path.as_ref().to_path_buf();
        let (disk, book) = DiskBackend::open(root.clone(), bounds)?;
        let (appended, _initial) = watch::channel(0);
        Ok(Self {
            state: Arc::new(Mutex::new(StoreState {
                book,
                disk: Some(disk),
            })),
            appended: Arc::new(appended),
            storage_dir: Some(Arc::new(root)),
        })
    }

    /// On-disk storage directory, when opened via [`StepLogStore::open_dir`].
    #[must_use]
    pub fn storage_dir(&self) -> Option<&Path> {
        self.storage_dir.as_deref().map(PathBuf::as_path)
    }

    fn lock(&self) -> MutexGuard<'_, StoreState> {
        // The pure book never panics mid-transition, so a poisoned guard still
        // holds a consistent state.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self) {
        // `send_modify` never waits on receivers and succeeds with zero receivers.
        self.appended
            .send_modify(|generation| *generation = generation.saturating_add(1));
    }

    /// Subscribe to append notifications for live tailing.
    #[must_use]
    pub fn subscribe(&self) -> watch::Receiver<AppendGeneration> {
        self.appended.subscribe()
    }

    /// Open a step with its declared secret literals.
    pub fn open_step(&self, key: StepLogKey, secrets: SecretRedactor) -> Result<(), StepLogError> {
        let mut guard = self.lock();
        guard.book.open_step(key.clone(), secrets)?;
        if let Some(disk) = guard.disk.as_mut()
            && disk.init_step(&key).is_err()
        {
            let _ = guard.book.close_step(&key);
            return Err(StepLogError::InvalidBounds {
                reason: "step log persistence initialization failed",
            });
        }
        Ok(())
    }

    /// Redact and append raw builder output; never waits on readers.
    pub fn append(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
        raw: &[u8],
    ) -> Result<AppendReceipt, StepLogError> {
        let receipt = {
            let mut guard = self.lock();
            let prev_seq = guard.book.next_sequence(key)?;
            let receipt = append_newline_aligned(&mut guard.book, key, channel, raw)?;
            if receipt.chunks > 0 {
                persist_new_chunks(&mut guard, key, prev_seq)?;
            }
            receipt
        };
        if receipt.chunks > 0 {
            self.publish();
        }
        Ok(receipt)
    }

    /// Release a channel's buffered partial line.
    pub fn flush(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
    ) -> Result<AppendReceipt, StepLogError> {
        let receipt = {
            let mut guard = self.lock();
            let prev_seq = guard.book.next_sequence(key)?;
            let receipt = guard.book.flush(key, channel)?;
            if receipt.chunks > 0 {
                persist_new_chunks(&mut guard, key, prev_seq)?;
            }
            receipt
        };
        if receipt.chunks > 0 {
            self.publish();
        }
        Ok(receipt)
    }

    /// Flush every channel and seal the step.
    pub fn finish_step(&self, key: &StepLogKey) -> Result<LogSequence, StepLogError> {
        let end = {
            let mut guard = self.lock();
            let prev_seq = guard.book.next_sequence(key)?;
            let end = guard.book.finish_step(key)?;
            if end > prev_seq {
                persist_new_chunks(&mut guard, key, prev_seq)?;
            }
            if let Some(disk) = guard.disk.as_mut()
                && disk.append_complete(key, end).is_err()
            {
                return Err(StepLogError::InvalidBounds {
                    reason: "step log completion persistence failed",
                });
            }
            end
        };
        self.publish();
        Ok(end)
    }

    /// Drop a step's retained logs.
    pub fn close_step(&self, key: &StepLogKey) -> Result<(), StepLogError> {
        let mut guard = self.lock();
        guard.book.close_step(key)?;
        if let Some(disk) = guard.disk.as_mut()
            && disk.remove_step(key).is_err()
        {
            return Err(StepLogError::InvalidBounds {
                reason: "step log removal failed",
            });
        }
        Ok(())
    }

    /// Deterministic bounded byte-range read.
    pub fn read_range(&self, query: &LogRangeQuery) -> Result<LogRangeView, StepLogError> {
        self.lock().book.read_range(query)
    }

    /// Pull interleaved chunks after a resumable cursor.
    pub fn tail(&self, cursor: &LogTailCursor, max_bytes: u64) -> Result<TailBatch, StepLogError> {
        self.lock().book.tail(cursor, max_bytes)
    }

    /// Exclusive end offset of one channel stream.
    pub fn channel_end(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
    ) -> Result<LogOffset, StepLogError> {
        self.lock().book.channel_end(key, channel)
    }

    /// Next sequence the step will assign.
    pub fn next_sequence(&self, key: &StepLogKey) -> Result<LogSequence, StepLogError> {
        self.lock().book.next_sequence(key)
    }
}

fn append_newline_aligned(
    book: &mut StepLogBook,
    key: &StepLogKey,
    channel: LogChannel,
    raw: &[u8],
) -> Result<AppendReceipt, StepLogError> {
    // When a single append carries complete lines followed by an over-long
    // unterminated tail that would force-flush in the same call, split at the
    // last line terminator so persisted chunks never mix line-terminated output
    // with a forced-flush tail.
    if let Some(pos) = raw.iter().rposition(|byte| matches!(byte, b'\n' | b'\r')) {
        let split = pos.saturating_add(1);
        if raw.len().saturating_sub(split) >= MAX_PENDING_LINE_BYTES
            && let (Some(head), Some(tail)) = (raw.get(..split), raw.get(split..))
        {
            let first = book.append(key, channel, head)?;
            let second = book.append(key, channel, tail)?;
            return Ok(AppendReceipt {
                persisted_bytes: first.persisted_bytes.saturating_add(second.persisted_bytes),
                chunks: first.chunks.saturating_add(second.chunks),
                redactions: first.redactions.saturating_add(second.redactions),
                buffered_bytes: second.buffered_bytes,
                channel_end: second.channel_end,
                next_sequence: second.next_sequence,
            });
        }
    }
    book.append(key, channel, raw)
}

fn persist_new_chunks(
    guard: &mut StoreState,
    key: &StepLogKey,
    from_seq: LogSequence,
) -> Result<(), StepLogError> {
    if guard.disk.is_none() {
        return Ok(());
    }
    let mut cursor = LogTailCursor {
        step: key.clone(),
        next_sequence: from_seq,
    };
    let mut collected: Vec<RedactedChunk> = Vec::new();
    loop {
        let batch = guard.book.tail(&cursor, MAX_LOG_READ_BYTES)?;
        if batch.chunks.is_empty() {
            break;
        }
        cursor = batch.next_cursor;
        collected.extend(batch.chunks);
    }
    if let Some(disk) = guard.disk.as_mut()
        && disk.append_chunks(key, &collected).is_err()
    {
        return Err(StepLogError::InvalidBounds {
            reason: "step log segment persistence failed",
        });
    }
    Ok(())
}

/// Deterministic, path-traversal-safe directory name for `(attempt_id, step_id)`.
fn step_dir_name(key: &StepLogKey) -> String {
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

fn segment_file_name(index: u32) -> String {
    format!("seg-{index:08}.klog")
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

fn encode_chunk_frame(chunk: &RedactedChunk) -> Result<Vec<u8>, StepLogPersistenceError> {
    let payload = chunk.bytes();
    if payload.is_empty() || payload.len() > MAX_LOG_CHUNK_BYTES {
        return Err(StepLogPersistenceError::Core(StepLogError::ChunkTooLarge {
            len: payload.len(),
            max: MAX_LOG_CHUNK_BYTES,
        }));
    }
    let len_u32 = u32::try_from(payload.len()).map_err(|_| {
        StepLogPersistenceError::Core(StepLogError::ChunkTooLarge {
            len: payload.len(),
            max: MAX_LOG_CHUNK_BYTES,
        })
    })?;
    let mut frame = Vec::with_capacity(CHUNK_HEADER_BYTES + payload.len() + CHECKSUM_BYTES);
    frame.push(RECORD_KIND_CHUNK);
    frame.push(channel_to_byte(chunk.channel()));
    frame.extend_from_slice(&chunk.sequence().get().to_le_bytes());
    frame.extend_from_slice(&chunk.offset().get().to_le_bytes());
    frame.extend_from_slice(&len_u32.to_le_bytes());
    frame.extend_from_slice(payload);
    let checksum = blake3::hash(&frame);
    frame.extend_from_slice(checksum.as_bytes());
    Ok(frame)
}

fn encode_complete_frame(final_sequence: LogSequence) -> Vec<u8> {
    let mut frame = Vec::with_capacity(COMPLETE_HEADER_BYTES + CHECKSUM_BYTES);
    frame.push(RECORD_KIND_COMPLETE);
    frame.extend_from_slice(&final_sequence.get().to_le_bytes());
    let checksum = blake3::hash(&frame);
    frame.extend_from_slice(checksum.as_bytes());
    frame
}

fn reload_step_dir(
    book: &mut StepLogBook,
    bounds: StepLogBounds,
    dir_name: &str,
    step_dir: &Path,
) -> Result<(StepLogKey, ActiveSegment), StepLogPersistenceError> {
    let meta_path = step_dir.join("meta.json");
    let meta_bytes = fs::read(&meta_path).map_err(|_| StepLogPersistenceError::CorruptSegment {
        file: format!("{dir_name}/meta.json"),
        reason: "step metadata missing or unreadable",
    })?;
    if meta_bytes.len() > MAX_META_BYTES {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: format!("{dir_name}/meta.json"),
            reason: "step metadata exceeds bound",
        });
    }
    let meta: StepMeta = serde_json::from_slice(&meta_bytes).map_err(|_| {
        StepLogPersistenceError::CorruptSegment {
            file: format!("{dir_name}/meta.json"),
            reason: "step metadata JSON is malformed",
        }
    })?;
    if meta.schema != STEP_META_SCHEMA {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: format!("{dir_name}/meta.json"),
            reason: "step metadata schema mismatch",
        });
    }
    let attempt_id =
        AttemptId::new(meta.attempt_id).map_err(|_| StepLogPersistenceError::CorruptSegment {
            file: format!("{dir_name}/meta.json"),
            reason: "invalid attempt_id in step metadata",
        })?;
    let step_id =
        Alias::new(meta.step_id).map_err(|_| StepLogPersistenceError::CorruptSegment {
            file: format!("{dir_name}/meta.json"),
            reason: "invalid step_id in step metadata",
        })?;
    let key = StepLogKey {
        attempt_id,
        step_id,
    };
    if step_dir_name(&key) != dir_name {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: dir_name.to_owned(),
            reason: "step directory digest disagrees with metadata identity",
        });
    }

    let mut seg_files: Vec<(u32, String, PathBuf)> = Vec::new();
    for entry in fs::read_dir(step_dir).map_err(|error| io_error("read_step_dir", &error))? {
        let entry = entry.map_err(|error| io_error("read_step_dir_entry", &error))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == "meta.json" {
            continue;
        }
        let Some(index) = parse_segment_index(&name) else {
            return Err(StepLogPersistenceError::CorruptSegment {
                file: format!("{dir_name}/{name}"),
                reason: "unexpected file inside step log directory",
            });
        };
        seg_files.push((index, name, entry.path()));
    }
    seg_files.sort_by_key(|(index, _, _)| *index);
    let max_segments = bounds
        .max_segments_per_channel
        .saturating_mul(LogChannel::ALL.len())
        .max(1);
    if seg_files.is_empty() || seg_files.len() > max_segments {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: dir_name.to_owned(),
            reason: "segment file count outside bounds",
        });
    }
    for (expected, (actual, name, _)) in seg_files.iter().enumerate() {
        if u32::try_from(expected).ok() != Some(*actual) {
            return Err(StepLogPersistenceError::CorruptSegment {
                file: format!("{dir_name}/{name}"),
                reason: "segment sequence has a gap or duplicate index",
            });
        }
    }

    book.open_step(key.clone(), SecretRedactor::default())?;
    let max_segment_file_bytes = SEGMENT_MAGIC
        .len()
        .saturating_add(bounds.segment_bytes)
        .saturating_add(MAX_LOG_CHUNK_BYTES)
        .saturating_add(128);
    let mut completed = false;
    let mut last_active = ActiveSegment {
        index: 0,
        size: SEGMENT_MAGIC.len(),
    };

    for (index, name, path) in seg_files {
        let label = format!("{dir_name}/{name}");
        let bytes = fs::read(&path).map_err(|error| io_error("read_segment", &error))?;
        if bytes.len() < SEGMENT_MAGIC.len() || bytes.len() > max_segment_file_bytes {
            return Err(StepLogPersistenceError::CorruptSegment {
                file: label,
                reason: "segment file size outside bounds",
            });
        }
        if bytes.get(..SEGMENT_MAGIC.len()) != Some(SEGMENT_MAGIC.as_slice()) {
            return Err(StepLogPersistenceError::CorruptSegment {
                file: label,
                reason: "segment magic header mismatch",
            });
        }
        let mut cursor = SEGMENT_MAGIC.len();
        while cursor < bytes.len() {
            let kind =
                *bytes
                    .get(cursor)
                    .ok_or_else(|| StepLogPersistenceError::CorruptSegment {
                        file: label.clone(),
                        reason: "truncated record kind",
                    })?;
            match kind {
                RECORD_KIND_CHUNK => {
                    if completed {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "chunk record appeared after step completion",
                        });
                    }
                    let header_end = cursor.saturating_add(CHUNK_HEADER_BYTES);
                    let header = bytes.get(cursor..header_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated chunk header",
                        }
                    })?;
                    let channel = header
                        .get(1)
                        .copied()
                        .and_then(channel_from_byte)
                        .ok_or_else(|| StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "invalid channel byte",
                        })?;
                    let sequence = LogSequence::new(read_le_u64(header, 2, &label)?);
                    let offset = LogOffset::new(read_le_u64(header, 10, &label)?);
                    let payload_len =
                        usize::try_from(read_le_u32(header, 18, &label)?).map_err(|_| {
                            StepLogPersistenceError::CorruptSegment {
                                file: label.clone(),
                                reason: "chunk length exceeds addressable range",
                            }
                        })?;
                    if payload_len == 0 || payload_len > MAX_LOG_CHUNK_BYTES {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "chunk payload length outside bounds",
                        });
                    }
                    let payload_end = header_end.saturating_add(payload_len);
                    let frame_end = payload_end.saturating_add(CHECKSUM_BYTES);
                    let signed = bytes.get(cursor..payload_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated chunk payload",
                        }
                    })?;
                    let stored_checksum = bytes.get(payload_end..frame_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated chunk checksum",
                        }
                    })?;
                    if blake3::hash(signed).as_bytes().as_slice() != stored_checksum {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "chunk BLAKE3 checksum mismatch",
                        });
                    }
                    let payload = bytes.get(header_end..payload_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated chunk payload",
                        }
                    })?;
                    replay_redacted_chunk(book, &key, channel, sequence, offset, payload, &label)?;
                    cursor = frame_end;
                }
                RECORD_KIND_COMPLETE => {
                    if completed {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "duplicate step completion record",
                        });
                    }
                    let body_end = cursor.saturating_add(COMPLETE_HEADER_BYTES);
                    let frame_end = body_end.saturating_add(CHECKSUM_BYTES);
                    let signed = bytes.get(cursor..body_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated completion record",
                        }
                    })?;
                    let stored_checksum = bytes.get(body_end..frame_end).ok_or_else(|| {
                        StepLogPersistenceError::CorruptSegment {
                            file: label.clone(),
                            reason: "truncated completion checksum",
                        }
                    })?;
                    if blake3::hash(signed).as_bytes().as_slice() != stored_checksum {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "completion BLAKE3 checksum mismatch",
                        });
                    }
                    let final_sequence = LogSequence::new(read_le_u64(signed, 1, &label)?);
                    if book.next_sequence(&key)? != final_sequence {
                        return Err(StepLogPersistenceError::CorruptSegment {
                            file: label,
                            reason: "completion sequence disagrees with replayed chunks",
                        });
                    }
                    let _ = book.finish_step(&key)?;
                    completed = true;
                    cursor = frame_end;
                }
                _ => {
                    return Err(StepLogPersistenceError::CorruptSegment {
                        file: label,
                        reason: "unknown segment record kind",
                    });
                }
            }
        }
        last_active = ActiveSegment {
            index,
            size: bytes.len(),
        };
    }

    Ok((key, last_active))
}

fn replay_redacted_chunk(
    book: &mut StepLogBook,
    key: &StepLogKey,
    channel: LogChannel,
    expected_sequence: LogSequence,
    expected_offset: LogOffset,
    payload: &[u8],
    label: &str,
) -> Result<(), StepLogPersistenceError> {
    if book.next_sequence(key)? != expected_sequence
        || book.channel_end(key, channel)? != expected_offset
    {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: label.to_owned(),
            reason: "chunk sequence or channel offset is non-contiguous",
        });
    }
    let prepared = prepare_for_idempotent_redaction(payload);
    let receipt = book.append(key, channel, &prepared)?;
    if receipt.chunks == 0 || receipt.buffered_bytes > 0 {
        let _flushed = book.flush(key, channel)?;
    }
    let batch = book.tail(
        &LogTailCursor {
            step: key.clone(),
            next_sequence: expected_sequence,
        },
        MAX_LOG_READ_BYTES,
    )?;
    let replayed = batch
        .chunks
        .first()
        .ok_or_else(|| StepLogPersistenceError::CorruptSegment {
            file: label.to_owned(),
            reason: "replayed chunk missing from log book",
        })?;
    if batch.chunks.len() != 1
        || replayed.channel() != channel
        || replayed.sequence() != expected_sequence
        || replayed.offset() != expected_offset
        || replayed.bytes() != payload
    {
        return Err(StepLogPersistenceError::CorruptSegment {
            file: label.to_owned(),
            reason: "replayed chunk diverged from persisted redacted bytes",
        });
    }
    Ok(())
}

/// Convert already-redacted `<prefix_marker>[REDACTED]` spans to `<prefix_marker>x`
/// so passing them back through `StreamRedactor` (with empty declared secrets)
/// yields the exact original redacted bytes without double-redacting the trailing `]`.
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

fn read_le_u64(slice: &[u8], start: usize, label: &str) -> Result<u64, StepLogPersistenceError> {
    let end = start.saturating_add(8);
    let raw = slice
        .get(start..end)
        .ok_or_else(|| StepLogPersistenceError::CorruptSegment {
            file: label.to_owned(),
            reason: "truncated u64 field",
        })?;
    let mut array = [0_u8; 8];
    array.copy_from_slice(raw);
    Ok(u64::from_le_bytes(array))
}

fn read_le_u32(slice: &[u8], start: usize, label: &str) -> Result<u32, StepLogPersistenceError> {
    let end = start.saturating_add(4);
    let raw = slice
        .get(start..end)
        .ok_or_else(|| StepLogPersistenceError::CorruptSegment {
            file: label.to_owned(),
            reason: "truncated u32 field",
        })?;
    let mut array = [0_u8; 4];
    array.copy_from_slice(raw);
    Ok(u32::from_le_bytes(array))
}

fn io_error(operation: &'static str, error: &std::io::Error) -> StepLogPersistenceError {
    StepLogPersistenceError::Io {
        operation,
        kind: format!("{:?}", error.kind()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kiln_ci_core::ci_scheduler::step_logs::{
        LogStreamKey, MAX_LOG_CHUNK_BYTES, MAX_LOG_READ_BYTES,
    };
    use kiln_types::{Alias, AttemptId};
    use std::thread;

    const BUILDER_LINES: u32 = 2_000;

    fn key(step: &str) -> StepLogKey {
        StepLogKey {
            attempt_id: AttemptId::new("attempt-store").unwrap_or_else(|_| unreachable!()),
            step_id: Alias::new(step).unwrap_or_else(|_| unreachable!()),
        }
    }

    fn store() -> StepLogStore {
        StepLogStore::new(StepLogBounds::default()).unwrap_or_else(|_| unreachable!())
    }

    fn line(index: u32) -> String {
        format!("build output line {index} token=ok\n")
    }

    // r[verify kiln.ci.logs.indexed.scenario]
    #[test]
    fn builder_never_blocks_on_disconnected_reader_and_resume_is_lossless()
    -> Result<(), StepLogError> {
        let store = store();
        store.open_step(key("build"), SecretRedactor::new(["sekrit-value-1"])?)?;

        // A subscriber that never reads (disconnected client) must not stall the builder.
        let stalled_receiver = store.subscribe();

        // Reader consumes a prefix, then "disconnects" holding its cursor.
        let builder_store = store.clone();
        let builder = thread::spawn(move || -> Result<(), StepLogError> {
            for index in 0..BUILDER_LINES {
                let channel = if index % 5 == 0 {
                    LogChannel::Stderr
                } else {
                    LogChannel::Stdout
                };
                builder_store.append(&key("build"), channel, line(index).as_bytes())?;
            }
            builder_store.append(
                &key("build"),
                LogChannel::Header,
                b"secret sekrit-value-1\n",
            )?;
            builder_store.finish_step(&key("build")).map(|_| ())
        });

        let mut cursor = LogTailCursor::start(key("build"));
        let mut received: Vec<u8> = Vec::new();
        let first = store.tail(&cursor, 256)?;
        for chunk in &first.chunks {
            received.extend_from_slice(chunk.bytes());
        }
        cursor = first.next_cursor;

        builder.join().unwrap_or(Err(StepLogError::UnknownStep))?;
        // The stalled receiver observed only a generation value; nothing waited on it.
        assert!(stalled_receiver.has_changed().unwrap_or(false));

        // Reconnect with the saved cursor and drain everything.
        loop {
            let batch = store.tail(&cursor, 4096)?;
            for chunk in &batch.chunks {
                received.extend_from_slice(chunk.bytes());
            }
            cursor = batch.next_cursor;
            if batch.complete {
                break;
            }
        }

        let mut expected_len = 0_usize;
        for index in 0..BUILDER_LINES {
            expected_len += line(index).len();
        }
        expected_len += b"secret [REDACTED]\n".len();
        assert_eq!(received.len(), expected_len);
        let text = String::from_utf8_lossy(&received);
        assert!(!text.contains("sekrit-value-1"));
        // Every builder line appears exactly once.
        for index in [0_u32, 1, 999, BUILDER_LINES - 1] {
            assert_eq!(text.matches(line(index).as_str()).count(), 1);
        }
        Ok(())
    }

    #[test]
    fn range_reads_are_deterministic_and_reject_bad_requests() -> Result<(), StepLogError> {
        let store = store();
        store.open_step(key("test"), SecretRedactor::default())?;
        store.append(&key("test"), LogChannel::Stdout, b"alpha\nbeta\n")?;
        store.append(&key("test"), LogChannel::Stderr, b"oops\n")?;
        let stdout = LogStreamKey {
            step: key("test"),
            channel: LogChannel::Stdout,
        };
        let first = store.read_range(&LogRangeQuery {
            stream: stdout.clone(),
            start: LogOffset::new(6),
            max_bytes: MAX_LOG_READ_BYTES,
        })?;
        let second = store.read_range(&LogRangeQuery {
            stream: stdout.clone(),
            start: LogOffset::new(6),
            max_bytes: MAX_LOG_READ_BYTES,
        })?;
        assert_eq!(first, second);
        assert_eq!(first.bytes, b"beta\n".to_vec());
        assert_eq!(
            store.channel_end(&key("test"), LogChannel::Stderr)?,
            LogOffset::new(5)
        );

        let beyond = store.read_range(&LogRangeQuery {
            stream: stdout,
            start: LogOffset::new(1_000),
            max_bytes: 16,
        });
        assert!(matches!(beyond, Err(StepLogError::OffsetOutOfRange { .. })));

        let oversized = vec![b'z'; MAX_LOG_CHUNK_BYTES + 1];
        assert!(matches!(
            store.append(&key("test"), LogChannel::Stdout, &oversized),
            Err(StepLogError::ChunkTooLarge { .. })
        ));
        assert!(matches!(
            store.append(&key("unknown"), LogChannel::Stdout, b"x\n"),
            Err(StepLogError::UnknownStep)
        ));
        store.close_step(&key("test"))?;
        assert!(matches!(
            store.tail(&LogTailCursor::start(key("test")), 16),
            Err(StepLogError::UnknownStep)
        ));
        Ok(())
    }

    fn collect_all_disk_bytes(root: &Path) -> Vec<u8> {
        let mut out = Vec::new();
        let Ok(entries) = fs::read_dir(root) else {
            return out;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                out.extend_from_slice(&collect_all_disk_bytes(&path));
            } else if let Ok(bytes) = fs::read(&path) {
                out.extend_from_slice(&bytes);
            }
        }
        out
    }

    // r[verify kiln.ci.logs.indexed]
    #[test]
    fn disk_store_survives_restart_with_redaction_and_segment_rotation()
    -> Result<(), StepLogPersistenceError> {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let log_dir = root.path().join("step-logs");
        let bounds = StepLogBounds {
            max_steps: 16,
            segment_bytes: 256,
            max_segments_per_channel: 32,
        };
        let step_key = key("build-disk");

        // Phase 1: append across all 3 channels with secrets + flushed partial line,
        // read only the first chunk via cursor, then simulate coordinator restart.
        let (mid_cursor, prefix_chunks, expected_stdout_end) = {
            let store = StepLogStore::open_dir_with_bounds(&log_dir, bounds)?;
            assert_eq!(store.storage_dir(), Some(log_dir.as_path()));
            store.open_step(
                step_key.clone(),
                SecretRedactor::new(["sekrit-literal-99"])?,
            )?;
            store.append(&step_key, LogChannel::Header, b"step=build-disk\n")?;
            store.append(
                &step_key,
                LogChannel::Stdout,
                b"Authorization: Bearer super-secret-bearer\nAPI_KEY=topsecretvalue&ok=1\n",
            )?;
            store.append(
                &step_key,
                LogChannel::Stderr,
                b"token ghp_0123456789abcdef sekrit-literal-99\n",
            )?;
            store.append(
                &step_key,
                LogChannel::Stdout,
                b"-----BEGIN RSA PRIVATE KEY-----\nPRIVATE_KEY_BODY_LINE\n-----END RSA PRIVATE KEY-----\n",
            )?;
            store.append(&step_key, LogChannel::Stdout, b"partial-no-newline")?;
            store.flush(&step_key, LogChannel::Stdout)?;
            // Enough lines to trigger multiple rotated segment files (segment_bytes = 256).
            for idx in 0..8_u32 {
                store.append(
                    &step_key,
                    LogChannel::Stdout,
                    format!("rotated line number {idx} padding-for-rotation\n").as_bytes(),
                )?;
            }
            let first = store.tail(&LogTailCursor::start(step_key.clone()), 1)?;
            assert_eq!(first.chunks.len(), 1);
            assert!(!first.complete);
            let stdout_end = store.channel_end(&step_key, LogChannel::Stdout)?;
            (first.next_cursor, first.chunks, stdout_end)
        };

        // Confirm segment rotation actually produced >1 segment file and ZERO secrets exist on disk.
        let step_subdir = log_dir.join(step_dir_name(&step_key));
        let seg_count = fs::read_dir(&step_subdir)
            .unwrap_or_else(|_| unreachable!())
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".klog"))
            .count();
        assert!(seg_count >= 2, "expected rotated segments, got {seg_count}");
        let disk_text = String::from_utf8_lossy(&collect_all_disk_bytes(&log_dir)).into_owned();
        for forbidden in [
            "sekrit-literal-99",
            "super-secret-bearer",
            "topsecretvalue",
            "ghp_0123456789abcdef",
            "PRIVATE_KEY_BODY_LINE",
        ] {
            assert!(
                !disk_text.contains(forbidden),
                "secret leaked to disk: {forbidden}"
            );
        }

        // Phase 2: reopen after restart, resume cursor, verify range reads, append more, and finish.
        let full_stdout_after_finish = {
            let reopened = StepLogStore::open_dir_with_bounds(&log_dir, bounds)?;
            assert_eq!(
                reopened.channel_end(&step_key, LogChannel::Stdout)?,
                expected_stdout_end
            );
            let stdout_range = reopened.read_range(&LogRangeQuery {
                stream: LogStreamKey {
                    step: step_key.clone(),
                    channel: LogChannel::Stdout,
                },
                start: LogOffset::ZERO,
                max_bytes: MAX_LOG_READ_BYTES,
            })?;
            let stdout_text = String::from_utf8_lossy(&stdout_range.bytes);
            assert!(stdout_text.contains("Authorization: Bearer [REDACTED]\n"));
            assert!(stdout_text.contains("API_KEY=[REDACTED]&ok=1\n"));
            assert!(stdout_text.contains("[REDACTED]\n"));
            assert!(stdout_text.contains("partial-no-newline"));
            assert!(!stdout_text.contains("[REDACTED]]"));

            // Append after restart and seal step.
            reopened.append(&step_key, LogChannel::Stdout, b"post-restart-line\n")?;
            let final_seq = reopened.finish_step(&step_key)?;
            assert!(final_seq.get() > mid_cursor.next_sequence.get());

            // Drain from saved pre-restart cursor: zero lost or duplicated chunks.
            let mut all_chunks = prefix_chunks;
            let mut cursor = mid_cursor;
            loop {
                let batch = reopened.tail(&cursor, 128)?;
                all_chunks.extend(batch.chunks);
                cursor = batch.next_cursor;
                if batch.complete {
                    break;
                }
            }
            for (idx, chunk) in all_chunks.iter().enumerate() {
                assert_eq!(
                    chunk.sequence().get(),
                    u64::try_from(idx).unwrap_or(u64::MAX)
                );
            }
            reopened.read_range(&LogRangeQuery {
                stream: LogStreamKey {
                    step: step_key.clone(),
                    channel: LogChannel::Stdout,
                },
                start: LogOffset::ZERO,
                max_bytes: MAX_LOG_READ_BYTES,
            })?
        };
        assert!(full_stdout_after_finish.complete);
        assert!(
            String::from_utf8_lossy(&full_stdout_after_finish.bytes)
                .ends_with("post-restart-line\n")
        );

        // Phase 3: reopen a sealed step and confirm completion and close_step cleanup.
        let sealed = StepLogStore::open_dir_with_bounds(&log_dir, bounds)?;
        assert!(matches!(
            sealed.append(&step_key, LogChannel::Stdout, b"late\n"),
            Err(StepLogError::StepComplete)
        ));
        let final_range = sealed.read_range(&LogRangeQuery {
            stream: LogStreamKey {
                step: step_key.clone(),
                channel: LogChannel::Stdout,
            },
            start: LogOffset::ZERO,
            max_bytes: MAX_LOG_READ_BYTES,
        })?;
        assert_eq!(final_range, full_stdout_after_finish);
        sealed.close_step(&step_key)?;
        assert!(!step_subdir.exists());
        Ok(())
    }

    // r[verify kiln.ci.logs.indexed]
    #[test]
    fn disk_store_fails_closed_on_corrupt_or_truncated_segments() {
        let root = tempfile::tempdir().unwrap_or_else(|_| unreachable!());
        let file_as_dir = root.path().join("not-a-dir");
        fs::write(&file_as_dir, b"x").unwrap_or_else(|_| unreachable!());
        assert!(matches!(
            StepLogStore::open_dir(&file_as_dir),
            Err(StepLogPersistenceError::InvalidDirectory { .. })
        ));

        // Seed a valid persisted step and test corruption modes on copies.
        for mode in ["truncate", "flip_byte", "bad_magic", "bad_meta"] {
            let dir = root.path().join(format!("case-{mode}"));
            let step_key = key("corrupt-test");
            {
                let store = StepLogStore::open_dir(&dir).unwrap_or_else(|_| unreachable!());
                store
                    .open_step(step_key.clone(), SecretRedactor::default())
                    .unwrap_or_else(|_| unreachable!());
                store
                    .append(&step_key, LogChannel::Stdout, b"hello integrity\n")
                    .unwrap_or_else(|_| unreachable!());
            }
            let step_dir = dir.join(step_dir_name(&step_key));
            let seg0 = step_dir.join(segment_file_name(0));
            match mode {
                "truncate" => {
                    let mut bytes = fs::read(&seg0).unwrap_or_else(|_| unreachable!());
                    bytes.truncate(bytes.len().saturating_sub(5));
                    fs::write(&seg0, bytes).unwrap_or_else(|_| unreachable!());
                }
                "flip_byte" => {
                    let mut bytes = fs::read(&seg0).unwrap_or_else(|_| unreachable!());
                    if let Some(last_payload) =
                        bytes.get_mut(SEGMENT_MAGIC.len() + CHUNK_HEADER_BYTES)
                    {
                        *last_payload ^= 0xff;
                    }
                    fs::write(&seg0, bytes).unwrap_or_else(|_| unreachable!());
                }
                "bad_magic" => {
                    let mut bytes = fs::read(&seg0).unwrap_or_else(|_| unreachable!());
                    if let Some(first) = bytes.first_mut() {
                        *first = b'X';
                    }
                    fs::write(&seg0, bytes).unwrap_or_else(|_| unreachable!());
                }
                "bad_meta" => {
                    fs::write(step_dir.join("meta.json"), b"{not valid json")
                        .unwrap_or_else(|_| unreachable!());
                }
                _ => unreachable!(),
            }
            assert!(
                matches!(
                    StepLogStore::open_dir(&dir),
                    Err(StepLogPersistenceError::CorruptSegment { .. })
                ),
                "expected fail-closed CorruptSegment for mode {mode}"
            );
        }
    }
}
