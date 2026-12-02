//! Loss-visible bounded log sink queue and backpressure-free readiness fanout.

/// Backpressure-free latest-state fleet readiness fanout wrapper backed by
/// `n0_watcher::Watchable<T>`.
///
/// Slow observers always read the most recent published state without channel-full
/// backpressure or losing updates when producers outpace readers.
#[derive(Clone, Debug, Default)]
pub struct ReadinessWatch<T> {
    inner: n0_watcher::Watchable<T>,
}

impl<T: Clone + Eq> ReadinessWatch<T> {
    /// Construct a readiness watch initialized with `initial`.
    #[must_use]
    pub fn new(initial: T) -> Self {
        Self {
            inner: n0_watcher::Watchable::new(initial),
        }
    }

    /// Publish a new readiness snapshot, waking active watchers if the value changed.
    ///
    /// Returns `true` if `next` differed from the current state, `false` otherwise.
    pub fn publish(&self, next: T) -> bool {
        self.inner.set(next).is_ok()
    }

    /// Return a clone of the latest published readiness state.
    #[must_use]
    pub fn current(&self) -> T {
        self.inner.get()
    }

    /// Subscribe a new latest-state watcher (`n0_watcher::Direct<T>`).
    #[must_use]
    pub fn watch(&self) -> n0_watcher::Direct<T> {
        self.inner.watch()
    }

    /// Return `true` when at least one active watcher is subscribed.
    #[must_use]
    pub fn has_watchers(&self) -> bool {
        self.inner.has_watchers()
    }

    /// Borrow the underlying `n0_watcher::Watchable<T>`.
    #[must_use]
    pub const fn as_watchable(&self) -> &n0_watcher::Watchable<T> {
        &self.inner
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QueuedEntry {
    line: String,
    estimated_bytes: u64,
    ts_ms: u64,
}

/// Loss-visible, fixed-capacity structured log sink queue backed by
/// `bounded_observability_core::buffer::plan_enqueue`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BoundedLogSink {
    limits: bounded_observability_core::buffer::QueueLimits,
    overflow_action: bounded_observability_core::buffer::OverflowAction,
    entries: std::collections::VecDeque<QueuedEntry>,
    queued_events: u64,
    queued_bytes: u64,
    queued_batches: u32,
    current_batch_events: u32,
    current_batch_bytes: u64,
    dropped_count: u64,
    coalesced_count: u64,
    backpressured_count: u64,
    blocked_count: u64,
}

impl BoundedLogSink {
    /// Construct a bounded log sink with explicit queue limits and overflow behavior.
    ///
    /// # Errors
    /// Returns [`super::gate::LogAdmissionError::AdmissionRejected`] when any limit in `limits` is zero.
    pub const fn try_new(
        limits: bounded_observability_core::buffer::QueueLimits,
        overflow_action: bounded_observability_core::buffer::OverflowAction,
    ) -> Result<Self, super::gate::LogAdmissionError> {
        if limits.max_events == 0
            || limits.max_bytes == 0
            || limits.max_batches == 0
            || limits.max_batch_events == 0
            || limits.max_batch_bytes == 0
            || limits.max_age_ticks == 0
        {
            return Err(super::gate::LogAdmissionError::AdmissionRejected);
        }
        Ok(Self {
            limits,
            overflow_action,
            entries: std::collections::VecDeque::new(),
            queued_events: 0,
            queued_bytes: 0,
            queued_batches: 0,
            current_batch_events: 0,
            current_batch_bytes: 0,
            dropped_count: 0,
            coalesced_count: 0,
            backpressured_count: 0,
            blocked_count: 0,
        })
    }

    /// Admit, redact, and enqueue one structured log line using `plan_enqueue`.
    ///
    /// # Errors
    /// Returns [`super::gate::LogAdmissionError`] if the log event fails admission or
    /// exceeds the configured batch byte budget.
    pub fn enqueue(
        &mut self,
        level: &str,
        event: &str,
        fields: &serde_json::Value,
        ts_ms: u64,
        class: bounded_observability_core::policy::ObservationClass,
    ) -> Result<bounded_observability_core::buffer::QueueDecision, super::gate::LogAdmissionError>
    {
        let (envelope, admitted) = super::gate::emit::admit_envelope(level, event, fields, class)?;
        if envelope.estimated_bytes() > self.limits.max_batch_bytes {
            return Err(super::gate::LogAdmissionError::EnvelopeOverBound);
        }
        let observation = self.queue_observation(ts_ms)?;
        let decision = bounded_observability_core::buffer::plan_enqueue(
            &envelope,
            class,
            self.overflow_action,
            observation,
            self.limits,
        )
        .map_err(|_| super::gate::LogAdmissionError::AdmissionRejected)?;

        self.apply_decision(decision, level, event, admitted, ts_ms);
        Ok(decision)
    }

    fn queue_observation(
        &self,
        ts_ms: u64,
    ) -> Result<bounded_observability_core::buffer::QueueObservation, super::gate::LogAdmissionError>
    {
        let queued_events = u32::try_from(self.entries.len())
            .map_err(|_| super::gate::LogAdmissionError::EnvelopeOverBound)?;
        let oldest_age_ticks = self
            .entries
            .front()
            .map_or(0, |front| ts_ms.saturating_sub(front.ts_ms));
        Ok(bounded_observability_core::buffer::QueueObservation {
            queued_events,
            queued_bytes: self.queued_bytes,
            queued_batches: self.queued_batches,
            current_batch_events: self.current_batch_events,
            current_batch_bytes: self.current_batch_bytes,
            oldest_age_ticks,
        })
    }

    fn apply_decision(
        &mut self,
        decision: bounded_observability_core::buffer::QueueDecision,
        level: &str,
        event: &str,
        admitted: super::gate::AdmittedLog,
        ts_ms: u64,
    ) {
        match decision {
            bounded_observability_core::buffer::QueueDecision::Enqueue(plan) => {
                let estimated_bytes = admitted.estimated_bytes;
                let line = render_admitted_line(level, event, admitted, ts_ms);
                self.entries.push_back(QueuedEntry {
                    line,
                    estimated_bytes,
                    ts_ms,
                });
                self.queued_events = self.queued_events.saturating_add(1);
                self.queued_bytes = plan.next_bytes;
                self.queued_batches = plan.next_batches.max(1);
                if plan.is_new_batch {
                    self.current_batch_events = 1;
                    self.current_batch_bytes = estimated_bytes;
                } else {
                    self.current_batch_events = self.current_batch_events.saturating_add(1);
                    self.current_batch_bytes =
                        self.current_batch_bytes.saturating_add(estimated_bytes);
                }
            }
            bounded_observability_core::buffer::QueueDecision::Dropped => {
                self.dropped_count = self.dropped_count.saturating_add(1);
            }
            bounded_observability_core::buffer::QueueDecision::Coalesced => {
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            bounded_observability_core::buffer::QueueDecision::Backpressured => {
                self.backpressured_count = self.backpressured_count.saturating_add(1);
            }
            bounded_observability_core::buffer::QueueDecision::BlockingFailure => {
                self.blocked_count = self.blocked_count.saturating_add(1);
            }
        }
    }

    /// Drain all queued JSONL lines in FIFO order and reset queue occupancy.
    pub fn drain_all(&mut self) -> Vec<String> {
        let drained = self.entries.drain(..).map(|entry| entry.line).collect();
        self.queued_events = 0;
        self.queued_bytes = 0;
        self.queued_batches = 0;
        self.current_batch_events = 0;
        self.current_batch_bytes = 0;
        drained
    }

    #[must_use]
    pub const fn len(&self) -> u64 {
        self.queued_events
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[must_use]
    pub const fn dropped_count(&self) -> u64 {
        self.dropped_count
    }

    #[must_use]
    pub const fn coalesced_count(&self) -> u64 {
        self.coalesced_count
    }

    #[must_use]
    pub const fn backpressured_count(&self) -> u64 {
        self.backpressured_count
    }

    #[must_use]
    pub const fn blocked_count(&self) -> u64 {
        self.blocked_count
    }
}

fn render_admitted_line(
    level: &str,
    event: &str,
    admitted: super::gate::AdmittedLog,
    ts_ms: u64,
) -> String {
    let mut line = serde_json::Map::new();
    line.insert("ts_ms".into(), serde_json::Value::from(ts_ms));
    line.insert("level".into(), serde_json::Value::from(level));
    line.insert("event".into(), serde_json::Value::from(event));
    if admitted.redacted_count > 0 && !admitted.fields.contains_key("redacted_fields") {
        line.insert(
            "redacted_fields".into(),
            serde_json::Value::from(admitted.redacted_count),
        );
    }
    line.extend(admitted.fields);
    serde_json::Value::Object(line).to_string()
}
