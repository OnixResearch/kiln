//! Decoupled append-only segmented CI step-log store.
//!
//! Thin imperative shell over the pure `kiln_ci_core::ci_scheduler::step_logs`
//! book: it owns locking and live-tail notification only. Builders append
//! under a short critical section and then publish a non-blocking
//! `tokio::sync::watch` generation bump; readers pull by byte range or tail
//! cursor and are never consulted on the append path, so slow or disconnected
//! readers cannot backpressure builders. Every byte is redacted by the pure
//! core before it is persisted into a segment.

// r[impl kiln.ci.logs.indexed]

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use kiln_ci_core::ci_scheduler::step_logs::{
    AppendReceipt, LogChannel, LogOffset, LogRangeQuery, LogRangeView, LogSequence, LogTailCursor,
    SecretRedactor, StepLogBook, StepLogBounds, StepLogError, StepLogKey, TailBatch,
};
use tokio::sync::watch;

/// Monotonic store-wide append generation published to live-tail waiters.
pub type AppendGeneration = u64;

/// Thread-safe, cloneable handle to one bounded step-log store.
#[derive(Clone, Debug)]
pub struct StepLogStore {
    book: Arc<Mutex<StepLogBook>>,
    appended: Arc<watch::Sender<AppendGeneration>>,
}

impl StepLogStore {
    /// Create an empty store with admitted bounds.
    pub fn new(bounds: StepLogBounds) -> Result<Self, StepLogError> {
        let book = StepLogBook::new(bounds)?;
        let (appended, _initial) = watch::channel(0);
        Ok(Self {
            book: Arc::new(Mutex::new(book)),
            appended: Arc::new(appended),
        })
    }

    fn lock(&self) -> MutexGuard<'_, StepLogBook> {
        // The pure book never panics mid-transition, so a poisoned guard still
        // holds a consistent state.
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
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
        self.lock().open_step(key, secrets)
    }

    /// Redact and append raw builder output; never waits on readers.
    pub fn append(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
        raw: &[u8],
    ) -> Result<AppendReceipt, StepLogError> {
        let receipt = self.lock().append(key, channel, raw)?;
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
        let receipt = self.lock().flush(key, channel)?;
        if receipt.chunks > 0 {
            self.publish();
        }
        Ok(receipt)
    }

    /// Flush every channel and seal the step.
    pub fn finish_step(&self, key: &StepLogKey) -> Result<LogSequence, StepLogError> {
        let end = self.lock().finish_step(key)?;
        self.publish();
        Ok(end)
    }

    /// Drop a step's retained logs.
    pub fn close_step(&self, key: &StepLogKey) -> Result<(), StepLogError> {
        self.lock().close_step(key)
    }

    /// Deterministic bounded byte-range read.
    pub fn read_range(&self, query: &LogRangeQuery) -> Result<LogRangeView, StepLogError> {
        self.lock().read_range(query)
    }

    /// Pull interleaved chunks after a resumable cursor.
    pub fn tail(&self, cursor: &LogTailCursor, max_bytes: u64) -> Result<TailBatch, StepLogError> {
        self.lock().tail(cursor, max_bytes)
    }

    /// Exclusive end offset of one channel stream.
    pub fn channel_end(
        &self,
        key: &StepLogKey,
        channel: LogChannel,
    ) -> Result<LogOffset, StepLogError> {
        self.lock().channel_end(key, channel)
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
}
