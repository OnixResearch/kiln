//! Pure bounded queue and backpressure planning.

/// Best-effort behavior when queue limits would be exceeded.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OverflowAction {
    /// Report a visible drop.
    Drop,
    /// Report backpressure to the caller.
    Backpressure,
    /// Request coalescing by the consumer shell.
    Coalesce,
}

/// Explicit queue limits.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueLimits {
    /// Maximum queued events.
    pub max_events: u32,
    /// Maximum queued safe bytes.
    pub max_bytes: u64,
    /// Maximum queued batches.
    pub max_batches: u32,
    /// Maximum events in one batch.
    pub max_batch_events: u32,
    /// Maximum bytes in one batch.
    pub max_batch_bytes: u64,
    /// Maximum age of the oldest queued event.
    pub max_age_ticks: u64,
}

/// Complete queue observation supplied by the shell.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct QueueObservation {
    /// Current queued event count.
    pub queued_events: u32,
    /// Current queued safe bytes.
    pub queued_bytes: u64,
    /// Current queued batch count.
    pub queued_batches: u32,
    /// Events in the current open batch.
    pub current_batch_events: u32,
    /// Bytes in the current open batch.
    pub current_batch_bytes: u64,
    /// Age of the oldest queued event.
    pub oldest_age_ticks: u64,
}

/// Explicit enqueue plan.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EnqueuePlan {
    /// Event count after enqueue.
    pub next_events: u32,
    /// Byte count after enqueue.
    pub next_bytes: u64,
    /// Batch count after enqueue.
    pub next_batches: u32,
    /// True when enqueue starts a new batch.
    pub is_new_batch: bool,
}

/// Loss-visible queue decision.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueDecision {
    /// Queue can accept the envelope.
    Enqueue(EnqueuePlan),
    /// Best-effort envelope is dropped.
    Dropped,
    /// Caller receives backpressure.
    Backpressured,
    /// Consumer shell can coalesce the envelope.
    Coalesced,
    /// Mandatory record cannot proceed.
    BlockingFailure,
}

/// Queue planning failure.
#[doc = "`bounded_observability_sealed`"]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QueueError {
    /// One queue limit is zero.
    InvalidLimit,
    /// Current observation already exceeds a declared limit.
    InvalidObservation,
    /// Count or byte arithmetic overflowed.
    ArithmeticOverflow,
}

/// Plans one enqueue over explicit queue observations.
///
/// # Errors
///
/// Returns [`QueueError`] for invalid limits, invalid current state, or checked
/// arithmetic overflow.
pub fn plan_enqueue(
    envelope: &crate::model::SafeEnvelope,
    class: crate::policy::ObservationClass,
    overflow_action: OverflowAction,
    observation: QueueObservation,
    limits: QueueLimits,
) -> Result<QueueDecision, QueueError> {
    validate_limits(limits)?;
    validate_observation(observation, limits)?;
    let plan = next_plan(envelope, observation, limits)?;
    if queue_has_capacity(plan, observation, limits) {
        return Ok(QueueDecision::Enqueue(plan));
    }
    Ok(overflow_decision(class, overflow_action))
}

const fn validate_limits(limits: QueueLimits) -> Result<(), QueueError> {
    if limits.max_events == 0 {
        return Err(QueueError::InvalidLimit);
    }
    if limits.max_bytes == 0 {
        return Err(QueueError::InvalidLimit);
    }
    if limits.max_batches == 0 {
        return Err(QueueError::InvalidLimit);
    }
    if limits.max_batch_events == 0 {
        return Err(QueueError::InvalidLimit);
    }
    if limits.max_batch_bytes == 0 {
        return Err(QueueError::InvalidLimit);
    }
    if limits.max_age_ticks == 0 {
        return Err(QueueError::InvalidLimit);
    }
    debug_assert!(limits.max_events > 0);
    debug_assert!(limits.max_bytes > 0);
    Ok(())
}

const fn validate_observation(
    observation: QueueObservation,
    limits: QueueLimits,
) -> Result<(), QueueError> {
    if observation.queued_events > limits.max_events {
        return Err(QueueError::InvalidObservation);
    }
    if observation.queued_bytes > limits.max_bytes {
        return Err(QueueError::InvalidObservation);
    }
    if observation.queued_batches > limits.max_batches {
        return Err(QueueError::InvalidObservation);
    }
    if observation.current_batch_events > limits.max_batch_events {
        return Err(QueueError::InvalidObservation);
    }
    if observation.current_batch_bytes > limits.max_batch_bytes {
        return Err(QueueError::InvalidObservation);
    }
    debug_assert!(observation.queued_events <= limits.max_events);
    debug_assert!(observation.queued_bytes <= limits.max_bytes);
    Ok(())
}

fn next_plan(
    envelope: &crate::model::SafeEnvelope,
    observation: QueueObservation,
    limits: QueueLimits,
) -> Result<EnqueuePlan, QueueError> {
    let next_events = observation
        .queued_events
        .checked_add(1)
        .ok_or(QueueError::ArithmeticOverflow)?;
    let next_bytes = observation
        .queued_bytes
        .checked_add(envelope.estimated_bytes())
        .ok_or(QueueError::ArithmeticOverflow)?;
    let batch_events = observation
        .current_batch_events
        .checked_add(1)
        .ok_or(QueueError::ArithmeticOverflow)?;
    let batch_bytes = observation
        .current_batch_bytes
        .checked_add(envelope.estimated_bytes())
        .ok_or(QueueError::ArithmeticOverflow)?;
    debug_assert!(limits.max_batch_events > 0);
    debug_assert!(limits.max_batch_bytes > 0);
    let is_new_batch =
        batch_events > limits.max_batch_events || batch_bytes > limits.max_batch_bytes;
    let next_batches = if is_new_batch {
        observation
            .queued_batches
            .checked_add(1)
            .ok_or(QueueError::ArithmeticOverflow)?
    } else {
        observation.queued_batches
    };
    Ok(EnqueuePlan {
        next_events,
        next_bytes,
        next_batches,
        is_new_batch,
    })
}

const fn queue_has_capacity(
    plan: EnqueuePlan,
    observation: QueueObservation,
    limits: QueueLimits,
) -> bool {
    if observation.oldest_age_ticks > limits.max_age_ticks {
        return false;
    }
    if plan.next_events > limits.max_events {
        return false;
    }
    if plan.next_bytes > limits.max_bytes {
        return false;
    }
    if plan.next_batches > limits.max_batches {
        return false;
    }
    true
}

const fn overflow_decision(
    class: crate::policy::ObservationClass,
    action: OverflowAction,
) -> QueueDecision {
    match class {
        crate::policy::ObservationClass::MandatoryEvidence => QueueDecision::BlockingFailure,
        crate::policy::ObservationClass::BestEffortTelemetry => match action {
            OverflowAction::Drop => QueueDecision::Dropped,
            OverflowAction::Backpressure => QueueDecision::Backpressured,
            OverflowAction::Coalesce => QueueDecision::Coalesced,
        },
    }
}
