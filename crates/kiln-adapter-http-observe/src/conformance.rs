use kiln_observe_core::{ConformanceManifest, ConformanceViolation, validate_conformance_manifest};

use crate::{ObserveError, ObserveResult};

pub const REQUIRED_POSITIVE_CASES: &[&str] = &[
    "state_summary",
    "run_list",
    "run_detail",
    "attempt_detail",
    "event_tail",
    "log_range",
    "review_friction",
    "suggestion_anchors",
    "live_delivery",
    "authorized",
];

pub const REQUIRED_NEGATIVE_CASES: &[&str] = &[
    "profile_drift",
    "unknown_view",
    "unknown_target",
    "unauthorized",
    "malformed_request",
    "tls_failure",
    "timeout",
    "stream_loss",
    "missing_negative_case",
    "invalid_review_window",
];

pub type HttpConformanceManifest = ConformanceManifest;

pub fn admit_observe_conformance(
    manifest: &ConformanceManifest,
    required_positive: &[&str],
    required_negative: &[&str],
    subject: &str,
) -> ObserveResult<()> {
    validate_conformance_manifest(manifest, required_positive, required_negative).map_err(
        |violation| {
            let suffix = match violation {
                ConformanceViolation::MissingPositiveCase => "is missing a required positive case",
                ConformanceViolation::MissingNegativeCase => "is missing a required negative case",
                ConformanceViolation::DuplicatePositiveCase
                | ConformanceViolation::DuplicateNegativeCase => "contains a duplicate case",
            };
            ObserveError::new(violation.code(), format!("{subject} {suffix}"))
        },
    )
}

// r[impl kiln.observe.http.conformance]
// r[impl kiln.observe.http.conformance.scenario.fixture_missing]
pub fn admit_http_conformance(manifest: &HttpConformanceManifest) -> ObserveResult<()> {
    admit_observe_conformance(
        manifest,
        REQUIRED_POSITIVE_CASES,
        REQUIRED_NEGATIVE_CASES,
        "HTTP conformance manifest",
    )
}
