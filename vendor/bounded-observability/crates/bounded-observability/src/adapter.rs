//! Bounded no-op and in-memory adapters.

/// No-op sink that accepts safe envelopes without retaining them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct NoopSink;

impl crate::ports::SinkPort for NoopSink {
    fn emit(
        &mut self,
        envelope: &bounded_observability_core::model::SafeEnvelope,
    ) -> Result<crate::ports::SinkObservation, crate::ports::SinkError> {
        Ok(crate::ports::SinkObservation {
            accepted_envelopes: 1,
            accepted_bytes: envelope.estimated_bytes(),
        })
    }
}

/// Bounded in-memory sink for deterministic tests and local consumers.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InMemorySink {
    max_envelopes: u32,
    max_bytes: u64,
    accepted_bytes: u64,
    envelopes: Vec<bounded_observability_core::model::SafeEnvelope>,
    is_closed: bool,
}

impl InMemorySink {
    /// Creates an open bounded sink.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ports::SinkError::InvalidLimit`] for zero or unrepresentable limits.
    pub fn new(max_envelopes: u32, max_bytes: u64) -> Result<Self, crate::ports::SinkError> {
        if max_envelopes == 0 || max_bytes == 0 {
            return Err(crate::ports::SinkError::InvalidLimit);
        }
        let envelope_slots =
            usize::try_from(max_envelopes).map_err(|_| crate::ports::SinkError::InvalidLimit)?;
        Ok(Self {
            max_envelopes,
            max_bytes,
            accepted_bytes: 0,
            envelopes: Vec::with_capacity(envelope_slots),
            is_closed: false,
        })
    }

    /// Closes the sink.
    pub const fn close(&mut self) {
        self.is_closed = true;
    }

    /// Returns retained safe envelopes.
    #[must_use]
    pub fn envelopes(&self) -> &[bounded_observability_core::model::SafeEnvelope] {
        self.envelopes.as_slice()
    }

    /// Returns retained safe bytes.
    #[must_use]
    pub const fn accepted_bytes(&self) -> u64 {
        self.accepted_bytes
    }
}

impl crate::ports::SinkPort for InMemorySink {
    fn emit(
        &mut self,
        envelope: &bounded_observability_core::model::SafeEnvelope,
    ) -> Result<crate::ports::SinkObservation, crate::ports::SinkError> {
        if self.is_closed {
            return Err(crate::ports::SinkError::Closed);
        }
        let count = u32::try_from(self.envelopes.len())
            .map_err(|_| crate::ports::SinkError::ArithmeticOverflow)?;
        if count >= self.max_envelopes {
            return Err(crate::ports::SinkError::Full);
        }
        let next_bytes = self
            .accepted_bytes
            .checked_add(envelope.estimated_bytes())
            .ok_or(crate::ports::SinkError::ArithmeticOverflow)?;
        if next_bytes > self.max_bytes {
            return Err(crate::ports::SinkError::Full);
        }
        self.envelopes.push(envelope.clone());
        self.accepted_bytes = next_bytes;
        Ok(crate::ports::SinkObservation {
            accepted_envelopes: count
                .checked_add(1)
                .ok_or(crate::ports::SinkError::ArithmeticOverflow)?,
            accepted_bytes: next_bytes,
        })
    }
}

/// Bounded first-in, first-out in-memory queue.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct InMemoryQueue {
    max_envelopes: u32,
    max_bytes: u64,
    queued_bytes: u64,
    envelopes: std::collections::VecDeque<bounded_observability_core::model::SafeEnvelope>,
    is_closed: bool,
}

impl InMemoryQueue {
    /// Creates an open bounded queue.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ports::QueueError::InvalidLimit`] for zero or unrepresentable limits.
    pub fn new(max_envelopes: u32, max_bytes: u64) -> Result<Self, crate::ports::QueueError> {
        if max_envelopes == 0 || max_bytes == 0 {
            return Err(crate::ports::QueueError::InvalidLimit);
        }
        let envelope_slots =
            usize::try_from(max_envelopes).map_err(|_| crate::ports::QueueError::InvalidLimit)?;
        Ok(Self {
            max_envelopes,
            max_bytes,
            queued_bytes: 0,
            envelopes: std::collections::VecDeque::with_capacity(envelope_slots),
            is_closed: false,
        })
    }

    /// Closes the queue to future writes.
    pub const fn close(&mut self) {
        self.is_closed = true;
    }

    /// Returns current queue length.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ports::QueueError::ArithmeticOverflow`] if host indexing does not fit
    /// the public count type.
    pub fn len(&self) -> Result<u32, crate::ports::QueueError> {
        u32::try_from(self.envelopes.len())
            .map_err(|_| crate::ports::QueueError::ArithmeticOverflow)
    }

    /// Returns true when no envelope is queued.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.envelopes.is_empty()
    }

    /// Removes one envelope from the front.
    ///
    /// # Errors
    ///
    /// Returns [`crate::ports::QueueError::ArithmeticOverflow`] if queue accounting is
    /// inconsistent.
    pub fn pop_front(
        &mut self,
    ) -> Result<Option<bounded_observability_core::model::SafeEnvelope>, crate::ports::QueueError>
    {
        let Some(front) = self.envelopes.front() else {
            return Ok(None);
        };
        let next_bytes = self
            .queued_bytes
            .checked_sub(front.estimated_bytes())
            .ok_or(crate::ports::QueueError::ArithmeticOverflow)?;
        let Some(envelope) = self.envelopes.pop_front() else {
            return Err(crate::ports::QueueError::ArithmeticOverflow);
        };
        self.queued_bytes = next_bytes;
        Ok(Some(envelope))
    }

    /// Returns current queued safe bytes.
    #[must_use]
    pub const fn queued_bytes(&self) -> u64 {
        self.queued_bytes
    }
}

impl crate::ports::QueuePort for InMemoryQueue {
    fn enqueue(
        &mut self,
        envelope: bounded_observability_core::model::SafeEnvelope,
    ) -> Result<crate::ports::QueueWriteObservation, crate::ports::QueueError> {
        if self.is_closed {
            return Err(crate::ports::QueueError::Closed);
        }
        let count = u32::try_from(self.envelopes.len())
            .map_err(|_| crate::ports::QueueError::ArithmeticOverflow)?;
        if count >= self.max_envelopes {
            return Err(crate::ports::QueueError::Full);
        }
        let next_bytes = self
            .queued_bytes
            .checked_add(envelope.estimated_bytes())
            .ok_or(crate::ports::QueueError::ArithmeticOverflow)?;
        if next_bytes > self.max_bytes {
            return Err(crate::ports::QueueError::Full);
        }
        self.envelopes.push_back(envelope);
        self.queued_bytes = next_bytes;
        Ok(crate::ports::QueueWriteObservation {
            queued_envelopes: count
                .checked_add(1)
                .ok_or(crate::ports::QueueError::ArithmeticOverflow)?,
            queued_bytes: next_bytes,
        })
    }
}
