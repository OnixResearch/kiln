use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec::Vec;
use kiln_types::{CoreResult, Diagnostic};
use serde::{Deserialize, Serialize};

pub const REQUIRED_POSITIVE_CASES: &[&str] = &[
    "state_summary",
    "run_list",
    "run_detail",
    "attempt_detail",
    "event_tail",
    "log_range",
    "rebuild_identity",
    "read_only",
];

pub const REQUIRED_NEGATIVE_CASES: &[&str] = &[
    "unknown_view",
    "unknown_state_revision",
    "unknown_target",
    "page_overflow",
    "cursor_outside_window",
    "redaction",
    "missing_negative_case",
];

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConformanceManifest {
    pub positive: Vec<String>,
    pub negative: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConformanceViolation {
    MissingPositiveCase,
    MissingNegativeCase,
    DuplicatePositiveCase,
    DuplicateNegativeCase,
}

impl ConformanceViolation {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::MissingPositiveCase => "missing_positive_case",
            Self::MissingNegativeCase => "missing_negative_case",
            Self::DuplicatePositiveCase | Self::DuplicateNegativeCase => "duplicate_case",
        }
    }
}

pub fn validate_conformance_manifest(
    manifest: &ConformanceManifest,
    required_positive: &[&str],
    required_negative: &[&str],
) -> Result<(), ConformanceViolation> {
    for required in required_positive {
        if !manifest
            .positive
            .iter()
            .any(|case| case.as_str() == *required)
        {
            return Err(ConformanceViolation::MissingPositiveCase);
        }
    }
    for required in required_negative {
        if !manifest
            .negative
            .iter()
            .any(|case| case.as_str() == *required)
        {
            return Err(ConformanceViolation::MissingNegativeCase);
        }
    }
    reject_duplicates(
        &manifest.positive,
        ConformanceViolation::DuplicatePositiveCase,
    )?;
    reject_duplicates(
        &manifest.negative,
        ConformanceViolation::DuplicateNegativeCase,
    )?;
    Ok(())
}

// r[impl kiln.observe.conformance]
// r[impl kiln.observe.conformance.scenario.negative_missing]
pub fn admit_conformance(manifest: &ConformanceManifest) -> CoreResult<()> {
    validate_conformance_manifest(manifest, REQUIRED_POSITIVE_CASES, REQUIRED_NEGATIVE_CASES)
        .map_err(|violation| {
            let (field, message) = match violation {
                ConformanceViolation::MissingPositiveCase => (
                    "observation.conformance.positive",
                    "conformance manifest is missing a required positive case",
                ),
                ConformanceViolation::MissingNegativeCase => (
                    "observation.conformance.negative",
                    "conformance manifest is missing a required negative case",
                ),
                ConformanceViolation::DuplicatePositiveCase => (
                    "observation.conformance.positive",
                    "conformance manifest contains a duplicate case",
                ),
                ConformanceViolation::DuplicateNegativeCase => (
                    "observation.conformance.negative",
                    "conformance manifest contains a duplicate case",
                ),
            };
            Diagnostic::new(violation.code(), field, message)
        })
}

fn reject_duplicates(
    cases: &[String],
    violation: ConformanceViolation,
) -> Result<(), ConformanceViolation> {
    let mut seen = BTreeSet::new();
    for case in cases {
        if !seen.insert(case.as_str()) {
            return Err(violation);
        }
    }
    Ok(())
}
