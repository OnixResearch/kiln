//! Bounded `spawn_blocking` execution pool for synchronous SQLite / disk work.
//!
//! Isolates synchronous persistence operations from Tokio reactor threads using
//! separate read and write semaphores (`MAX_WRITERS = 1` serializes writers
//! while `DEFAULT_READER_PERMITS` bounds concurrent readers). Permit timeouts
//! fail closed with [`PoolError::Saturated`] (`HTTP 503`) rather than stalling
//! the async runtime.

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::HttpResponse;

/// Hard upper bound on concurrent writers (serialized single writer slot).
pub const MAX_WRITERS: usize = 1;

/// Alias matching `design.md` for SQLite single-writer serialization.
pub const MAX_SQLITE_WRITERS: usize = MAX_WRITERS;

/// Default concurrent reader permits (aligned with `SQLITE_POOL_SIZE`).
pub const DEFAULT_READER_PERMITS: usize = 8;

/// Alias matching `design.md` for WAL-mode SQLite reader concurrency.
pub const SQLITE_POOL_SIZE: usize = DEFAULT_READER_PERMITS;

/// Default permit acquisition timeout in milliseconds (`5_000 ms`).
pub const SQLITE_ACQUIRE_TIMEOUT_MS: u64 = 5_000;

/// Default permit acquisition timeout duration.
pub const DEFAULT_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(SQLITE_ACQUIRE_TIMEOUT_MS);

/// Which semaphore slot class an acquisition targeted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotKind {
    Reader,
    Writer,
}

impl SlotKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reader => "reader",
            Self::Writer => "writer",
        }
    }
}

/// Configuration bounds for [`BlockingPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockingPoolConfig {
    pub reader_permits: usize,
    pub writer_permits: usize,
    pub acquire_timeout: Duration,
}

impl Default for BlockingPoolConfig {
    fn default() -> Self {
        Self {
            reader_permits: DEFAULT_READER_PERMITS,
            writer_permits: MAX_WRITERS,
            acquire_timeout: DEFAULT_ACQUIRE_TIMEOUT,
        }
    }
}

/// Failure returned by [`BlockingPool`] operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PoolError {
    /// No permit became available within `acquire_timeout` (maps to HTTP `503`).
    Saturated { kind: SlotKind, waited_ms: u64 },
    /// The pool has been closed and no longer admits work (maps to HTTP `503`).
    Closed,
    /// The `spawn_blocking` worker task panicked or was cancelled (maps to HTTP `500`).
    Join(String),
}

impl PoolError {
    /// HTTP status code corresponding to this pool failure.
    #[must_use]
    pub const fn http_status(&self) -> u16 {
        match self {
            Self::Saturated { .. } | Self::Closed => 503,
            Self::Join(_) => 500,
        }
    }

    /// Build a bounded JSON [`HttpResponse`] describing this pool failure.
    #[must_use]
    pub fn into_http_response(&self) -> HttpResponse {
        match self {
            Self::Saturated { kind, waited_ms } => HttpResponse::error(
                503,
                "blocking_pool_saturated",
                format!(
                    "blocking {} pool saturated after {waited_ms}ms",
                    kind.as_str()
                ),
            ),
            Self::Closed => HttpResponse::error(
                503,
                "blocking_pool_closed",
                "blocking pool is shutting down",
            ),
            Self::Join(message) => HttpResponse::error(
                500,
                "blocking_pool_join",
                format!("blocking worker task failed: {message}"),
            ),
        }
    }
}

impl fmt::Display for PoolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Saturated { kind, waited_ms } => {
                write!(
                    f,
                    "blocking {} pool saturated after {waited_ms}ms",
                    kind.as_str()
                )
            }
            Self::Closed => f.write_str("blocking pool closed"),
            Self::Join(message) => write!(f, "blocking task join error: {message}"),
        }
    }
}

impl std::error::Error for PoolError {}

/// RAII permit holding one reader or writer slot in a [`BlockingPool`].
#[derive(Debug)]
pub struct BlockingPermit {
    kind: SlotKind,
    _permit: OwnedSemaphorePermit,
}

impl BlockingPermit {
    /// Whether this permit guards a reader or writer slot.
    #[must_use]
    pub const fn kind(&self) -> SlotKind {
        self.kind
    }
}

#[derive(Debug)]
struct BlockingPoolInner {
    readers: Arc<Semaphore>,
    writers: Arc<Semaphore>,
    reader_capacity: usize,
    writer_capacity: usize,
    acquire_timeout: Duration,
}

/// Bounded `spawn_blocking` pool separating serialized writes from concurrent reads.
#[derive(Clone, Debug)]
pub struct BlockingPool {
    inner: Arc<BlockingPoolInner>,
}

impl Default for BlockingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BlockingPool {
    /// Create a [`BlockingPool`] with [`BlockingPoolConfig::default`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_config(BlockingPoolConfig::default())
    }

    /// Create a [`BlockingPool`] with explicit concurrency and timeout bounds.
    ///
    /// `reader_permits` is clamped to at least `1`, and `writer_permits` is
    /// clamped to `1..=MAX_WRITERS` to guarantee single-writer serialization.
    #[must_use]
    pub fn with_config(config: BlockingPoolConfig) -> Self {
        let reader_capacity = config.reader_permits.max(1);
        let writer_capacity = config.writer_permits.clamp(1, MAX_WRITERS);
        Self {
            inner: Arc::new(BlockingPoolInner {
                readers: Arc::new(Semaphore::new(reader_capacity)),
                writers: Arc::new(Semaphore::new(writer_capacity)),
                reader_capacity,
                writer_capacity,
                acquire_timeout: config.acquire_timeout,
            }),
        }
    }

    /// Close both reader and writer semaphores, rejecting queued and future work.
    pub fn close(&self) {
        self.inner.readers.close();
        self.inner.writers.close();
    }

    /// Currently available reader permits.
    #[must_use]
    pub fn available_readers(&self) -> usize {
        self.inner.readers.available_permits()
    }

    /// Currently available writer permits.
    #[must_use]
    pub fn available_writers(&self) -> usize {
        self.inner.writers.available_permits()
    }

    /// Configured reader slot capacity.
    #[must_use]
    pub fn reader_capacity(&self) -> usize {
        self.inner.reader_capacity
    }

    /// Configured writer slot capacity (always `<= MAX_WRITERS`).
    #[must_use]
    pub fn writer_capacity(&self) -> usize {
        self.inner.writer_capacity
    }

    /// Configured permit acquisition timeout.
    #[must_use]
    pub fn acquire_timeout(&self) -> Duration {
        self.inner.acquire_timeout
    }

    /// Acquire a bounded reader slot without spawning blocking work yet.
    ///
    /// # Errors
    /// Returns [`PoolError::Saturated`] on timeout or [`PoolError::Closed`] if
    /// the pool has been closed.
    pub async fn acquire_reader(&self) -> Result<BlockingPermit, PoolError> {
        self.acquire_slot(&self.inner.readers, SlotKind::Reader)
            .await
    }

    /// Acquire the serialized writer slot without spawning blocking work yet.
    ///
    /// # Errors
    /// Returns [`PoolError::Saturated`] on timeout or [`PoolError::Closed`] if
    /// the pool has been closed.
    pub async fn acquire_writer(&self) -> Result<BlockingPermit, PoolError> {
        self.acquire_slot(&self.inner.writers, SlotKind::Writer)
            .await
    }

    /// Execute synchronous read work on Tokio's blocking thread pool under a
    /// bounded reader permit.
    ///
    /// The permit is moved into the blocking task so cancelling the caller's
    /// future never releases the slot prematurely while synchronous I/O is
    /// still executing.
    ///
    /// # Errors
    /// Returns [`PoolError::Saturated`] on permit timeout, [`PoolError::Closed`]
    /// if the pool is closed, or [`PoolError::Join`] if the blocking task fails.
    pub async fn read<F, R>(&self, work: F) -> Result<R, PoolError>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let permit = self.acquire_reader().await?;
        run_with_permit(permit, work).await
    }

    /// Execute synchronous write work on Tokio's blocking thread pool under the
    /// serialized writer permit (`MAX_WRITERS = 1`).
    ///
    /// # Errors
    /// Returns [`PoolError::Saturated`] on permit timeout, [`PoolError::Closed`]
    /// if the pool is closed, or [`PoolError::Join`] if the blocking task fails.
    pub async fn write<F, R>(&self, work: F) -> Result<R, PoolError>
    where
        F: FnOnce() -> R + Send + 'static,
        R: Send + 'static,
    {
        let permit = self.acquire_writer().await?;
        run_with_permit(permit, work).await
    }

    async fn acquire_slot(
        &self,
        semaphore: &Arc<Semaphore>,
        kind: SlotKind,
    ) -> Result<BlockingPermit, PoolError> {
        let started = Instant::now();
        match tokio::time::timeout(
            self.inner.acquire_timeout,
            Arc::clone(semaphore).acquire_owned(),
        )
        .await
        {
            Ok(Ok(permit)) => Ok(BlockingPermit {
                kind,
                _permit: permit,
            }),
            Ok(Err(_)) => Err(PoolError::Closed),
            Err(_) => {
                let waited_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                Err(PoolError::Saturated { kind, waited_ms })
            }
        }
    }
}

async fn run_with_permit<F, R>(permit: BlockingPermit, work: F) -> Result<R, PoolError>
where
    F: FnOnce() -> R + Send + 'static,
    R: Send + 'static,
{
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work()
    })
    .await
    .map_err(|err| PoolError::Join(err.to_string()))
}
