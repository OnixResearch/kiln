/// One named request stage.
///
/// `bounded_http_sealed`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeadlineStage {
    /// DNS resolution.
    Resolve,
    /// TCP connection.
    Connect,
    /// TLS handshake.
    Tls,
    /// Wait for the first response byte.
    FirstByte,
    /// Wait between body reads.
    Idle,
    /// Read and decode the response body.
    Body,
    /// Complete request across redirects and retries.
    Total,
}

/// Explicit timing facts for one stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StageTiming {
    /// Stage identity.
    pub stage: DeadlineStage,
    /// Supplied monotonic start time in milliseconds.
    pub started_ms: u64,
    /// Supplied monotonic finish time in milliseconds.
    pub finished_ms: u64,
}

/// Timeout classification from supplied timing facts.
///
/// `bounded_http_sealed`
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutClass {
    /// The stage finished within its selected limit.
    WithinLimit,
    /// The selected stage exceeded its deadline.
    Expired(DeadlineStage),
    /// Supplied monotonic time moved backward.
    ContradictoryTime,
}

/// Classifies one stage under the selected deadline profile.
#[must_use]
pub fn classify_stage_timing(timing: StageTiming, profile: crate::DeadlineProfile) -> TimeoutClass {
    let Some(elapsed_ms) = timing.finished_ms.checked_sub(timing.started_ms) else {
        return TimeoutClass::ContradictoryTime;
    };
    let limit_ms = stage_limit(timing.stage, profile);
    if elapsed_ms <= limit_ms {
        TimeoutClass::WithinLimit
    } else {
        TimeoutClass::Expired(timing.stage)
    }
}

/// Returns one stage limit from a complete deadline profile.
#[must_use]
pub const fn stage_limit(stage: DeadlineStage, profile: crate::DeadlineProfile) -> u64 {
    match stage {
        DeadlineStage::Resolve => profile.resolve_ms,
        DeadlineStage::Connect => profile.connect_ms,
        DeadlineStage::Tls => profile.tls_ms,
        DeadlineStage::FirstByte => profile.first_byte_ms,
        DeadlineStage::Idle => profile.idle_ms,
        DeadlineStage::Body => profile.body_ms,
        DeadlineStage::Total => profile.total_ms,
    }
}
