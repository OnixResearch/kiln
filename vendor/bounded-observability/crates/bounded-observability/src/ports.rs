//! Application-owned capability ports.

/// Bounded clock observation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ClockError {
    /// Clock is unavailable.
    Unavailable,
    /// Clock returned an invalid product-owned observation.
    InvalidObservation,
}

/// Shell-owned clock capability.
pub trait ClockPort {
    /// Returns one explicit monotonic product tick.
    ///
    /// # Errors
    ///
    /// Returns [`ClockError`] when no valid tick is available.
    fn observe_tick(&mut self) -> Result<u64, ClockError>;
}

/// Bounded queue adapter failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueError {
    /// Queue limit is zero or cannot fit host indexing.
    InvalidLimit,
    /// Queue is full.
    Full,
    /// Queue is closed.
    Closed,
    /// Queue accounting overflowed.
    ArithmeticOverflow,
}

/// Queue write observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueWriteObservation {
    /// Queued envelope count after the write.
    pub queued_envelopes: u32,
    /// Queued safe bytes after the write.
    pub queued_bytes: u64,
}

/// Queue capability that accepts only admitted safe envelopes.
pub trait QueuePort {
    /// Enqueues one safe envelope.
    ///
    /// # Errors
    ///
    /// Returns [`QueueError`] for full, closed, or invalid queue state.
    fn enqueue(
        &mut self,
        envelope: bounded_observability_core::model::SafeEnvelope,
    ) -> Result<QueueWriteObservation, QueueError>;
}

/// Bounded sink adapter failure without vendor request data.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SinkError {
    /// Sink limit is zero or cannot fit host indexing.
    InvalidLimit,
    /// Sink is unavailable.
    Unavailable,
    /// Sink is closed.
    Closed,
    /// Sink reached its explicit bound.
    Full,
    /// Sink accounting overflowed.
    ArithmeticOverflow,
}

/// Safe sink observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SinkObservation {
    /// Accepted envelope count.
    pub accepted_envelopes: u32,
    /// Accepted safe bytes.
    pub accepted_bytes: u64,
}

/// Sink capability that accepts only admitted safe envelopes.
pub trait SinkPort {
    /// Emits one admitted safe envelope.
    ///
    /// # Errors
    ///
    /// Returns [`SinkError`] without raw vendor or envelope payload data.
    fn emit(
        &mut self,
        envelope: &bounded_observability_core::model::SafeEnvelope,
    ) -> Result<SinkObservation, SinkError>;
}

/// Exporter capability over bounded admitted batches.
pub trait ExporterPort {
    /// Exports one admitted batch and returns a bounded observation.
    fn export(
        &mut self,
        batch: &bounded_observability_core::export::AdmittedBatch,
    ) -> bounded_observability_core::export::AdapterObservation;
}
