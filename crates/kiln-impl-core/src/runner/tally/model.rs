pub const ATTEMPT_REPORT_SCHEMA: &str = "kiln.implementation-attempt-report.v1";

/// An exact, unreduced ratio; a zero denominator is represented by `None`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptRatio {
    pub numerator: u64,
    pub denominator: u64,
}

impl AttemptRatio {
    pub(super) fn new(numerator: u64, denominator: u64) -> Option<Self> {
        (denominator != 0).then_some(Self {
            numerator,
            denominator,
        })
    }
}

/// Coverage and raw effort for one finished-attempt cohort. Incomplete values
/// are lower bounds, never part of `complete_total` or complete-cohort ratios.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptEffortCoverage {
    pub complete_samples: u64,
    pub absent_samples: u64,
    pub incomplete_samples: u64,
    pub complete_total: u64,
    pub incomplete_lower_bound: u64,
}

/// The units are model requests in `turns`, milliseconds in `elapsed_ms`.
///
/// Full-window per-pass = all finished effort / all verified passes; failed
/// share = nonpass effort / all effort. These ratios require complete coverage
/// of all finished attempts. Verified-pass mean requires complete coverage of
/// the pass cohort only. Complete-cohort variants use only complete samples in
/// both their numerator and denominator, and do not estimate missing effort.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptEffortSummary {
    pub all: AttemptEffortCoverage,
    pub verified_pass: AttemptEffortCoverage,
    pub nonpass: AttemptEffortCoverage,
    pub full_window_complete: bool,
    pub per_verified_pass: Option<AttemptRatio>,
    pub failed_share: Option<AttemptRatio>,
    pub verified_pass_mean: Option<AttemptRatio>,
    pub complete_cohort_per_verified_pass: Option<AttemptRatio>,
    pub complete_cohort_failed_share: Option<AttemptRatio>,
    pub complete_cohort_verified_pass_mean: Option<AttemptRatio>,
}

/// Disjoint finished nonpass categories, in this precedence order. Deadline
/// includes only a typed worker deadline or the exact ledger `lease_expired`
/// cause. Other prose is never parsed as a timeout.
#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptFailureSplit {
    pub deadline: u64,
    pub completed_rejected: u64,
    pub worker_failed: u64,
    pub aborted_cancelled: u64,
    pub other_unknown: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptWorkerTerminalCounts {
    pub completed: u64,
    pub failed: u64,
    pub aborted: u64,
    pub deadline: u64,
    pub unknown: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptVerificationCounts {
    pub verified: u64,
    pub rejected: u64,
    pub unknown: u64,
    pub incomplete: u64,
    pub absent: u64,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptReportSummary {
    /// All claims in the window, including open and unmeasured legacy rows.
    pub attempts: u64,
    /// Rows with an explicit end timestamp; the only outcome/effort samples.
    pub finished: u64,
    /// Active rows with no end timestamp; no elapsed time is extrapolated.
    pub open: u64,
    /// Legacy terminal rows lacking an end timestamp, excluded from metrics.
    pub terminal_without_end: u64,
    pub verified_passes: u64,
    pub nonpasses: u64,
    pub worker_terminals: AttemptWorkerTerminalCounts,
    /// Retained controller metadata, not an alternative source of authority.
    pub verification_outcomes: AttemptVerificationCounts,
    pub failures: AttemptFailureSplit,
    /// Raw Completed+Rejected count, independent of failure-category precedence.
    pub completed_rejected: u64,
    pub rejected_completed_of_nonpasses: Option<AttemptRatio>,
    pub rejected_completed_of_completed: Option<AttemptRatio>,
    pub turns: AttemptEffortSummary,
    pub elapsed_ms: AttemptEffortSummary,
}

/// Exact attribution tuple. `None` serializes as null, an explicit unknown
/// dimension; no default worker, provider, harness or model is invented.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, serde::Serialize, serde::Deserialize)]
pub struct AttemptReportGroupKey {
    pub worker_profile: Option<crate::types::ContentId>,
    pub provider_profile: Option<crate::types::ProviderProfileId>,
    pub harness: Option<alloc::string::String>,
    pub model: Option<alloc::string::String>,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptReportGroup {
    #[serde(flatten)]
    pub key: AttemptReportGroupKey,
    pub summary: AttemptReportSummary,
}

#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AttemptReport {
    pub schema: alloc::string::String,
    pub from_ms: u64,
    pub to_ms: u64,
    pub totals: AttemptReportSummary,
    /// Lexicographic exact-attribution order, never a performance ranking.
    pub groups: alloc::vec::Vec<AttemptReportGroup>,
}
