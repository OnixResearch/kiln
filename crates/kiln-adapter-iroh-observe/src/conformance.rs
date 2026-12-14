use kiln_adapter_http_observe::admit_observe_conformance;
use kiln_observe_core::ConformanceManifest;

use crate::ObserveResult;

pub const REQUIRED_POSITIVE_CASES: &[&str] = &[
    "state_summary",
    "run_list",
    "run_detail",
    "attempt_detail",
    "event_tail",
    "log_range",
    "review_friction",
    "suggestion_anchors",
    "verified_log_payload",
    "trusted_peer",
    "http_iroh_equality",
];

pub const REQUIRED_NEGATIVE_CASES: &[&str] = &[
    "profile_drift",
    "unknown_peer",
    "revoked_peer",
    "corrupted_payload",
    "transport_failure",
    "relay_dependence",
    "divergence",
    "review_cursor_ahead",
    "missing_negative_case",
    "authority_promotion",
];

pub type IrohConformanceManifest = ConformanceManifest;

// r[impl kiln.observe.iroh.conformance]
// r[impl kiln.observe.iroh.conformance.scenario.fixture_missing]
pub fn admit_iroh_conformance(manifest: &IrohConformanceManifest) -> ObserveResult<()> {
    admit_observe_conformance(
        manifest,
        REQUIRED_POSITIVE_CASES,
        REQUIRED_NEGATIVE_CASES,
        "Iroh conformance manifest",
    )
}
