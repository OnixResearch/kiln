#[allow(
    non_trait_imports,
    reason = "closed retry domain types; owner: bounded-http"
)]
use crate::{DeadlineProfile, HttpMethod, IdempotencyIdentity, RetryProfile};

// r[impl onix.bounded_http.retry_plan]
const STATUS_REQUEST_TIMEOUT: u16 = 408;
const STATUS_TOO_MANY_REQUESTS: u16 = 429;
const SERVER_ERROR_MINIMUM: u16 = 500;
const SERVER_ERROR_MAXIMUM: u16 = 599;

/// Request transmission progress at the failure boundary.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransmissionProgress {
    /// No request bytes reached the transport.
    None,
    /// Request headers can have reached the peer.
    Headers,
    /// Part of the request body can have reached the peer.
    BodyPartial,
    /// The complete request body can have reached the peer.
    BodyComplete,
}

/// One stable attempt-failure class.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttemptFailure {
    /// Resolution failed.
    Resolve,
    /// Connection failed.
    Connect,
    /// TLS setup failed.
    Tls,
    /// A stage timed out.
    Timeout,
    /// The peer returned one retry-relevant status.
    Status(u16),
    /// The response was malformed.
    MalformedResponse,
    /// A selected resource bound stopped the attempt.
    ResourceLimit,
    /// The attempt was denied by destination or redirect policy.
    PolicyDenied,
}

/// Explicit retry-planning facts.
#[derive(Debug, Clone, Copy)]
pub struct RetryInput<'a> {
    /// Request method.
    pub method: HttpMethod,
    /// Optional caller-owned idempotency identity.
    pub idempotency: Option<&'a IdempotencyIdentity>,
    /// Transmission progress.
    pub progress: TransmissionProgress,
    /// Failure class.
    pub failure: AttemptFailure,
    /// Current one-based attempt number.
    pub attempt: u32,
    /// Total elapsed milliseconds before delay.
    pub elapsed_ms: u64,
    /// Retry profile.
    pub retry: RetryProfile,
    /// Complete deadline profile.
    pub deadlines: DeadlineProfile,
}

/// One bounded retry decision.
#[doc = "`bounded_http_sealed`"]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// Stop because policy or budgets do not admit another attempt.
    Stop,
    /// Stop because the remote effect can be uncertain.
    Uncertain,
    /// Wait for a bounded delay, then make the named attempt.
    Retry {
        /// Delay before the next attempt.
        delay_ms: u64,
        /// Next one-based attempt number.
        next_attempt: u32,
    },
}

/// Plans one retry from explicit method, effect, failure, attempt, and budget facts.
#[must_use]
pub fn plan_retry(input: RetryInput<'_>) -> RetryDecision {
    if input.attempt == 0 || input.attempt >= input.retry.max_attempts {
        return RetryDecision::Stop;
    }
    if !retryable_failure(input.failure) {
        return RetryDecision::Stop;
    }
    let can_repeat_effect = input.method.is_idempotent() || input.idempotency.is_some();
    if input.progress != TransmissionProgress::None && !can_repeat_effect {
        return RetryDecision::Uncertain;
    }
    let Some(elapsed_after_delay) = input.elapsed_ms.checked_add(input.retry.delay_ms) else {
        return RetryDecision::Stop;
    };
    if elapsed_after_delay >= input.deadlines.total_ms {
        return RetryDecision::Stop;
    }
    debug_assert!(input.attempt < input.retry.max_attempts);
    RetryDecision::Retry {
        delay_ms: input.retry.delay_ms,
        next_attempt: input.attempt.saturating_add(1),
    }
}

const fn retryable_failure(failure: AttemptFailure) -> bool {
    match failure {
        AttemptFailure::Resolve
        | AttemptFailure::Connect
        | AttemptFailure::Tls
        | AttemptFailure::Timeout => true,
        AttemptFailure::Status(status) => {
            status == STATUS_REQUEST_TIMEOUT
                || status == STATUS_TOO_MANY_REQUESTS
                || (status >= SERVER_ERROR_MINIMUM && status <= SERVER_ERROR_MAXIMUM)
        }
        AttemptFailure::MalformedResponse
        | AttemptFailure::ResourceLimit
        | AttemptFailure::PolicyDenied => false,
    }
}
