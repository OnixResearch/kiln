//! Quality & Proof Ratchet Gate (`onix.quality-ratchet.v1`).
//!
//! Tracks per-crate/module ceilings for:
//! - Octet Tier 1–2 lint counts (total and per-lint),
//! - Vein `algo_equiv` and `>40`-line seam cluster counts, and
//! - Bug-class `#[allow(...)]` / `#[expect(...)]` / `#[cfg_attr(..., allow(...))]` suppression counts.
//!
//! # Architecture (Pure FCIS Core)
//!
//! - [`parse_quality_ratchet_baseline`] validates `onix.quality-ratchet.v1` JSON fail-closed.
//! - [`parse_octet_jsonl`] parses `cargo-octet --output-format json` JSONL records fail-closed.
//! - [`parse_vein_scan_summary_json`] parses `vein --json` and `vein_scan_summary` JSON fail-closed.
//! - [`evaluate_quality_ratchet`] fails closed with exact per-metric regressions whenever
//!   `observed > ceiling`, or when any baseline scope or required per-lint metric is missing.
//! - [`ratchet_down_baseline`] strictly lowers ceilings to `min(ceiling, observed)` when
//!   all checks pass and refuses to ratchet if any metric regressed (never raises ceilings).

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical schema identifier for quality ratchet baselines, observations, and reports.
pub const QUALITY_RATCHET_SCHEMA: &str = "onix.quality-ratchet.v1";

/// Default minimum line threshold for large Vein seam clusters (`> 40` lines).
pub const DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES: u64 = 40;

/// Maximum serialized byte size for a quality ratchet baseline JSON file (1 MiB).
pub const MAX_RATCHET_JSON_BYTES: u64 = 1024 * 1024;
/// Maximum number of tracked crate/module scopes in one quality ratchet file.
pub const MAX_RATCHET_SCOPES: u64 = 256;
/// Maximum number of explicit per-lint ceilings per scope.
pub const MAX_RATCHET_LINTS_PER_SCOPE: u64 = 128;
/// Maximum number of regressions or improvements recorded in a single report.
pub const MAX_RATCHET_FINDINGS: u64 = 4_096;
/// Maximum byte length of a scope name, path prefix, or lint identifier.
pub const MAX_IDENTIFIER_BYTES: u64 = 256;
/// Maximum serialized byte size of a `cargo-octet --output-format json` JSONL payload (16 MiB).
pub const MAX_OCTET_JSONL_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum number of JSONL lines parsed from a `cargo-octet` scan.
pub const MAX_OCTET_JSONL_LINES: u64 = 200_000;
/// Maximum number of distinct files tracked in an aggregated [`OctetScanReport`].
pub const MAX_OCTET_TRACKED_FILES: u64 = 8_192;
/// Maximum serialized byte size of a Vein JSON payload (16 MiB).
pub const MAX_VEIN_JSON_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum number of Vein clusters parsed from a single Vein JSON report.
pub const MAX_VEIN_CLUSTERS: u64 = 8_192;
/// Maximum number of members inspected per Vein cluster.
pub const MAX_VEIN_CLUSTER_MEMBERS: u64 = 256;

const MAX_RATCHET_SCOPES_USIZE: usize = 256;
const MAX_RATCHET_LINTS_PER_SCOPE_USIZE: usize = 128;
const MAX_RATCHET_FINDINGS_USIZE: usize = 4_096;
const MAX_OCTET_TRACKED_FILES_USIZE: usize = 8_192;
const MAX_VEIN_CLUSTERS_USIZE: usize = 8_192;

const OCTET_TIER1_LINTS: &[&str] = &[
    "no_unwrap",
    "no_recursion",
    "ignored_result",
    "unchecked_division",
    "unchecked_narrowing",
    "platform_dependent_cast",
];

const OCTET_TIER2_LINTS: &[&str] = &[
    "unbounded_collection_growth",
    "fallible_int_fallback",
    "sentinel_fallback",
    "raw_bool_parameter",
    "usize_in_public_api",
];

const BUG_CLASS_ALLOW_TOKENS: &[&str] = &[
    "no_unwrap",
    "no_recursion",
    "ignored_result",
    "unchecked_division",
    "unchecked_narrowing",
    "platform_dependent_cast",
    "unbounded_collection_growth",
    "fallible_int_fallback",
    "sentinel_fallback",
    "raw_bool_parameter",
    "usize_in_public_api",
    "clippy::unwrap_used",
    "clippy::expect_used",
    "clippy::indexing_slicing",
    "clippy::panic",
    "clippy::todo",
    "clippy::unimplemented",
    "clippy::all",
    "unused_must_use",
    "warnings",
];

/// Fail-closed error type for quality ratchet parsing, evaluation, and downward ratcheting.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QualityRatchetError {
    InvalidSchema { expected: String, actual: String },
    InputTooLarge { context: String, len: u64, max: u64 },
    LimitExceeded { field: String, count: u64, max: u64 },
    InvalidJson { context: String, detail: String },
    InvalidInput { context: String, reason: String },
    MissingObservedScope { scope: String },
    MissingObservedMetric { scope: String, metric: String },
    RegressionBlockedRatchet { regression_count: u64 },
}

impl fmt::Display for QualityRatchetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidSchema { expected, actual } => {
                write!(f, "invalid schema '{actual}'; expected '{expected}'")
            }
            Self::InputTooLarge { context, len, max } => {
                write!(f, "{context} size {len} bytes exceeds maximum {max} bytes")
            }
            Self::LimitExceeded { field, count, max } => {
                write!(f, "field '{field}' count {count} exceeds maximum {max}")
            }
            Self::InvalidJson { context, detail } => {
                write!(f, "invalid JSON in {context}: {detail}")
            }
            Self::InvalidInput { context, reason } => {
                write!(f, "invalid quality ratchet input in {context}: {reason}")
            }
            Self::MissingObservedScope { scope } => {
                write!(
                    f,
                    "baseline scope '{scope}' is missing from observed scan results"
                )
            }
            Self::MissingObservedMetric { scope, metric } => {
                write!(
                    f,
                    "observed scope '{scope}' is missing required metric '{metric}'"
                )
            }
            Self::RegressionBlockedRatchet { regression_count } => {
                write!(
                    f,
                    "cannot ratchet baseline down while {regression_count} quality regression(s) exist"
                )
            }
        }
    }
}

impl std::error::Error for QualityRatchetError {}

/// Octet lint severity tier tracked by the quality ratchet.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OctetLintTier {
    Tier1,
    Tier2,
    Other,
}

/// Classify an Octet lint identifier into Tier 1, Tier 2, or Other.
#[must_use]
pub fn classify_octet_lint_tier(lint: &str) -> OctetLintTier {
    if OCTET_TIER1_LINTS.contains(&lint) {
        OctetLintTier::Tier1
    } else if OCTET_TIER2_LINTS.contains(&lint) {
        OctetLintTier::Tier2
    } else {
        OctetLintTier::Other
    }
}

/// Per-crate or per-module quality ceilings recorded in `.cairn/quality-ratchet.json`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeQualityCeiling {
    /// Repository-relative file or directory path prefix covered by this scope.
    pub path_prefix: String,
    /// Ceiling for total Octet Tier 1 findings in this scope.
    pub octet_tier1_max: u64,
    /// Ceiling for total Octet Tier 2 findings in this scope.
    pub octet_tier2_max: u64,
    /// Per-lint Octet Tier 1–2 ceilings (`lint_name -> max_count`).
    #[serde(default)]
    pub octet_lint_ceilings: BTreeMap<String, u64>,
    /// Ceiling for Vein `algo_equiv` seam clusters in this scope.
    pub vein_algo_equiv_max: u64,
    /// Ceiling for Vein seam clusters exceeding `vein_large_cluster_min_lines` (`>40` lines).
    pub vein_large_seam_max: u64,
    /// Ceiling for bug-class suppression attributes in this scope.
    pub bug_class_allow_max: u64,
}

/// Baseline document stored at `.cairn/quality-ratchet.json` (`onix.quality-ratchet.v1`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityRatchetBaseline {
    pub schema: String,
    pub repo: String,
    #[serde(default = "default_vein_large_cluster_min_lines")]
    pub vein_large_cluster_min_lines: u64,
    pub scopes: BTreeMap<String, ScopeQualityCeiling>,
}

fn default_vein_large_cluster_min_lines() -> u64 {
    DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES
}

impl QualityRatchetBaseline {
    /// Validate schema, repository name, bounds, and scope identifiers fail-closed.
    ///
    /// # Errors
    /// Returns [`QualityRatchetError`] on any invalid field or limit violation.
    pub fn validate(&self) -> Result<(), QualityRatchetError> {
        if self.schema != QUALITY_RATCHET_SCHEMA {
            return Err(QualityRatchetError::InvalidSchema {
                expected: QUALITY_RATCHET_SCHEMA.to_owned(),
                actual: self.schema.clone(),
            });
        }
        validate_identifier(&self.repo, "baseline.repo")?;
        if self.vein_large_cluster_min_lines == 0 {
            return Err(QualityRatchetError::InvalidInput {
                context: "baseline.vein_large_cluster_min_lines".to_owned(),
                reason: "must be >= 1".to_owned(),
            });
        }
        if self.scopes.is_empty() {
            return Err(QualityRatchetError::InvalidInput {
                context: "baseline.scopes".to_owned(),
                reason: "must contain at least one scope".to_owned(),
            });
        }
        let scope_count = usize_to_u64(self.scopes.len(), "baseline.scopes")?;
        if scope_count > MAX_RATCHET_SCOPES {
            return Err(QualityRatchetError::LimitExceeded {
                field: "baseline.scopes".to_owned(),
                count: scope_count,
                max: MAX_RATCHET_SCOPES,
            });
        }
        for (scope_name, ceiling) in &self.scopes {
            validate_identifier(scope_name, "baseline.scopes.key")?;
            validate_path_prefix(&ceiling.path_prefix, scope_name)?;
            let lint_count =
                usize_to_u64(ceiling.octet_lint_ceilings.len(), "octet_lint_ceilings")?;
            if lint_count > MAX_RATCHET_LINTS_PER_SCOPE {
                return Err(QualityRatchetError::LimitExceeded {
                    field: format!("baseline.scopes.{scope_name}.octet_lint_ceilings"),
                    count: lint_count,
                    max: MAX_RATCHET_LINTS_PER_SCOPE,
                });
            }
            for lint_name in ceiling.octet_lint_ceilings.keys() {
                validate_identifier(lint_name, "octet_lint_ceilings.key")?;
            }
        }
        Ok(())
    }
}

/// Observed quality metrics for one crate/module scope.
///
/// Requires explicit `octet_lint_counts` without defaulting so missing metrics fail closed.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScopeQualityMetrics {
    pub octet_tier1_total: u64,
    pub octet_tier2_total: u64,
    pub octet_lint_counts: BTreeMap<String, u64>,
    pub vein_algo_equiv_clusters: u64,
    pub vein_large_seam_clusters: u64,
    pub bug_class_allow_suppressions: u64,
}

/// Observed scan metrics keyed by scope name (`onix.quality-ratchet.v1`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QualityRatchetObservation {
    pub schema: String,
    pub repo: String,
    pub scopes: BTreeMap<String, ScopeQualityMetrics>,
}

impl QualityRatchetObservation {
    /// Validate observation schema and bounds fail-closed.
    ///
    /// # Errors
    /// Returns [`QualityRatchetError`] on any invalid field or limit violation.
    pub fn validate(&self) -> Result<(), QualityRatchetError> {
        if self.schema != QUALITY_RATCHET_SCHEMA {
            return Err(QualityRatchetError::InvalidSchema {
                expected: QUALITY_RATCHET_SCHEMA.to_owned(),
                actual: self.schema.clone(),
            });
        }
        validate_identifier(&self.repo, "observed.repo")?;
        let scope_count = usize_to_u64(self.scopes.len(), "observed.scopes")?;
        if scope_count > MAX_RATCHET_SCOPES {
            return Err(QualityRatchetError::LimitExceeded {
                field: "observed.scopes".to_owned(),
                count: scope_count,
                max: MAX_RATCHET_SCOPES,
            });
        }
        for (scope_name, metrics) in &self.scopes {
            validate_identifier(scope_name, "observed.scopes.key")?;
            let lint_count = usize_to_u64(metrics.octet_lint_counts.len(), "octet_lint_counts")?;
            if lint_count > MAX_RATCHET_LINTS_PER_SCOPE {
                return Err(QualityRatchetError::LimitExceeded {
                    field: format!("observed.scopes.{scope_name}.octet_lint_counts"),
                    count: lint_count,
                    max: MAX_RATCHET_LINTS_PER_SCOPE,
                });
            }
            for lint_name in metrics.octet_lint_counts.keys() {
                validate_identifier(lint_name, "octet_lint_counts.key")?;
            }
        }
        Ok(())
    }
}

/// Exact per-metric regression emitted when `observed > ceiling`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QualityRatchetRegression {
    pub scope: String,
    pub metric: String,
    pub ceiling: u64,
    pub observed: u64,
}

/// Exact per-metric improvement emitted when `observed < ceiling`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QualityRatchetImprovement {
    pub scope: String,
    pub metric: String,
    pub ceiling: u64,
    pub observed: u64,
}

/// Structured evaluation report produced by [`evaluate_quality_ratchet`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QualityRatchetReport {
    pub schema: String,
    pub repo: String,
    pub passed: bool,
    pub scopes_checked: u64,
    pub regressions: Vec<QualityRatchetRegression>,
    pub improvements: Vec<QualityRatchetImprovement>,
}

/// Aggregated findings for a single source file from `cargo-octet --output-format json`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OctetFileFindings {
    pub tier1_total: u64,
    pub tier2_total: u64,
    pub other_total: u64,
    pub lint_counts: BTreeMap<String, u64>,
}

/// Parsed summary of a `cargo-octet --output-format json` JSONL stream.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct OctetScanReport {
    pub lines_parsed: u64,
    pub tier1_total: u64,
    pub tier2_total: u64,
    pub other_total: u64,
    pub by_file: BTreeMap<String, OctetFileFindings>,
}

/// One parsed Vein cluster entry from `vein --json` or `vein_scan_summary` JSON.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VeinClusterEntry {
    pub exact_kind: String,
    pub max_lines: u64,
    pub is_algo_equiv: bool,
    pub is_large_seam: bool,
    pub member_paths: Vec<String>,
}

/// Parsed summary of a `vein --json` or `vein_scan_summary` JSON payload.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct VeinScanSummary {
    /// Whether the parsed report carried full per-cluster member details (`clusters` array).
    pub has_cluster_details: bool,
    pub total_clusters: u64,
    pub algo_equiv_clusters: u64,
    pub large_seam_clusters: u64,
    pub large_cluster_min_lines: u64,
    pub clusters: Vec<VeinClusterEntry>,
}

/// Parse and validate a `.cairn/quality-ratchet.json` (`onix.quality-ratchet.v1`) baseline fail-closed.
///
/// # Errors
/// Returns [`QualityRatchetError`] if oversized, malformed JSON, wrong schema, or invalid bounds.
pub fn parse_quality_ratchet_baseline(
    raw: &str,
) -> Result<QualityRatchetBaseline, QualityRatchetError> {
    let raw_len = usize_to_u64(raw.len(), "quality-ratchet.json")?;
    if raw_len > MAX_RATCHET_JSON_BYTES {
        return Err(QualityRatchetError::InputTooLarge {
            context: "quality-ratchet.json".to_owned(),
            len: raw_len,
            max: MAX_RATCHET_JSON_BYTES,
        });
    }
    let baseline: QualityRatchetBaseline =
        serde_json::from_str(raw).map_err(|err| QualityRatchetError::InvalidJson {
            context: "quality-ratchet.json".to_owned(),
            detail: err.to_string(),
        })?;
    baseline.validate()?;
    Ok(baseline)
}

/// Parse `cargo-octet --output-format json` JSONL output fail-closed.
///
/// Rejects oversized input, excessive line counts, malformed JSON lines, non-object
/// records, or records missing string `lint` / `file` fields.
///
/// # Errors
/// Returns [`QualityRatchetError`] on any malformed record or exceeded bound.
pub fn parse_octet_jsonl(raw: &str) -> Result<OctetScanReport, QualityRatchetError> {
    let raw_len = usize_to_u64(raw.len(), "cargo-octet JSONL")?;
    if raw_len > MAX_OCTET_JSONL_BYTES {
        return Err(QualityRatchetError::InputTooLarge {
            context: "cargo-octet JSONL".to_owned(),
            len: raw_len,
            max: MAX_OCTET_JSONL_BYTES,
        });
    }

    let mut report = OctetScanReport::default();
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        report.lines_parsed = report.lines_parsed.saturating_add(1);
        if report.lines_parsed > MAX_OCTET_JSONL_LINES {
            return Err(QualityRatchetError::LimitExceeded {
                field: "cargo-octet.lines".to_owned(),
                count: report.lines_parsed,
                max: MAX_OCTET_JSONL_LINES,
            });
        }

        let line_no = usize_to_u64(idx, "line_index")?.saturating_add(1);
        let value: Value =
            serde_json::from_str(trimmed).map_err(|err| QualityRatchetError::InvalidJson {
                context: format!("cargo-octet JSONL line {line_no}"),
                detail: err.to_string(),
            })?;
        let Some(obj) = value.as_object() else {
            return Err(QualityRatchetError::InvalidInput {
                context: format!("cargo-octet JSONL line {line_no}"),
                reason: "expected a JSON object per finding".to_owned(),
            });
        };
        let Some(lint) = obj.get("lint").and_then(Value::as_str) else {
            return Err(QualityRatchetError::InvalidInput {
                context: format!("cargo-octet JSONL line {line_no}"),
                reason: "missing required string field 'lint'".to_owned(),
            });
        };
        let Some(file) = obj.get("file").and_then(Value::as_str) else {
            return Err(QualityRatchetError::InvalidInput {
                context: format!("cargo-octet JSONL line {line_no}"),
                reason: "missing required string field 'file'".to_owned(),
            });
        };
        validate_identifier(lint, "cargo-octet.lint")?;
        validate_path_prefix(file, "cargo-octet.file")?;

        let tier = classify_octet_lint_tier(lint);
        match tier {
            OctetLintTier::Tier1 => {
                report.tier1_total = report.tier1_total.saturating_add(1);
            }
            OctetLintTier::Tier2 => {
                report.tier2_total = report.tier2_total.saturating_add(1);
            }
            OctetLintTier::Other => {
                report.other_total = report.other_total.saturating_add(1);
            }
        }

        if !report.by_file.contains_key(file)
            && report.by_file.len() >= MAX_OCTET_TRACKED_FILES_USIZE
        {
            return Err(QualityRatchetError::LimitExceeded {
                field: "cargo-octet.by_file".to_owned(),
                count: usize_to_u64(report.by_file.len(), "by_file")?.saturating_add(1),
                max: MAX_OCTET_TRACKED_FILES,
            });
        }
        let file_entry = report.by_file.entry(file.to_owned()).or_default();
        match tier {
            OctetLintTier::Tier1 => {
                file_entry.tier1_total = file_entry.tier1_total.saturating_add(1);
            }
            OctetLintTier::Tier2 => {
                file_entry.tier2_total = file_entry.tier2_total.saturating_add(1);
            }
            OctetLintTier::Other => {
                file_entry.other_total = file_entry.other_total.saturating_add(1);
            }
        }
        if !file_entry.lint_counts.contains_key(lint)
            && file_entry.lint_counts.len() >= MAX_RATCHET_LINTS_PER_SCOPE_USIZE
        {
            return Err(QualityRatchetError::LimitExceeded {
                field: format!("cargo-octet.by_file.{file}.lint_counts"),
                count: usize_to_u64(file_entry.lint_counts.len(), "lint_counts")?.saturating_add(1),
                max: MAX_RATCHET_LINTS_PER_SCOPE,
            });
        }
        let count_slot = file_entry.lint_counts.entry(lint.to_owned()).or_insert(0);
        *count_slot = count_slot.saturating_add(1);
    }

    Ok(report)
}

/// Parse `vein --json` or `vein_scan_summary` JSON output fail-closed.
///
/// Accepts either:
/// - Full `vein --json` reports containing a `"clusters"` array (with `"exact_kind"`,
///   `"duplicated_lines"` / `"avg_lines"`, and `"members"`), OR
/// - Compact `vein_scan_summary` JSON objects providing integer summary fields
///   (`"algo_equiv_clusters"` and `"large_seam_clusters"` or `"clusters_over_40_lines"`).
///   Note: compact summaries set `has_cluster_details = false` so per-scope projection in
///   [`build_observation_from_scans`] refuses to silently attribute 0 clusters to scopes.
///
/// Fails closed on oversized input, malformed JSON, non-object top-level JSON,
/// invalid field types, or missing cluster/summary fields.
///
/// # Errors
/// Returns [`QualityRatchetError`] on any malformed input or bound violation.
pub fn parse_vein_scan_summary_json(
    raw: &str,
    large_cluster_min_lines: u64,
) -> Result<VeinScanSummary, QualityRatchetError> {
    if large_cluster_min_lines == 0 {
        return Err(QualityRatchetError::InvalidInput {
            context: "vein_scan_summary".to_owned(),
            reason: "large_cluster_min_lines must be >= 1".to_owned(),
        });
    }
    let raw_len = usize_to_u64(raw.len(), "vein_scan_summary JSON")?;
    if raw_len > MAX_VEIN_JSON_BYTES {
        return Err(QualityRatchetError::InputTooLarge {
            context: "vein_scan_summary JSON".to_owned(),
            len: raw_len,
            max: MAX_VEIN_JSON_BYTES,
        });
    }

    let parsed: Value =
        serde_json::from_str(raw).map_err(|err| QualityRatchetError::InvalidJson {
            context: "vein_scan_summary JSON".to_owned(),
            detail: err.to_string(),
        })?;
    let Some(obj) = parsed.as_object() else {
        return Err(QualityRatchetError::InvalidInput {
            context: "vein_scan_summary JSON".to_owned(),
            reason: "expected a top-level JSON object".to_owned(),
        });
    };

    if let Some(clusters_val) = obj.get("clusters") {
        let Some(clusters_arr) = clusters_val.as_array() else {
            return Err(QualityRatchetError::InvalidInput {
                context: "vein_scan_summary.clusters".to_owned(),
                reason: "field 'clusters' must be a JSON array".to_owned(),
            });
        };
        let cluster_count = usize_to_u64(clusters_arr.len(), "vein_scan_summary.clusters")?;
        if cluster_count > MAX_VEIN_CLUSTERS {
            return Err(QualityRatchetError::LimitExceeded {
                field: "vein_scan_summary.clusters".to_owned(),
                count: cluster_count,
                max: MAX_VEIN_CLUSTERS,
            });
        }
        let mut parsed_clusters = Vec::with_capacity(clusters_arr.len());
        let mut algo_equiv_clusters = 0u64;
        let mut large_seam_clusters = 0u64;

        for (idx, cluster_val) in clusters_arr.iter().enumerate() {
            let entry = parse_vein_cluster_entry(cluster_val, idx, large_cluster_min_lines)?;
            if entry.is_algo_equiv {
                algo_equiv_clusters = algo_equiv_clusters.saturating_add(1);
            }
            if entry.is_large_seam {
                large_seam_clusters = large_seam_clusters.saturating_add(1);
            }
            if parsed_clusters.len() >= MAX_VEIN_CLUSTERS_USIZE {
                return Err(QualityRatchetError::LimitExceeded {
                    field: "vein_scan_summary.clusters".to_owned(),
                    count: usize_to_u64(parsed_clusters.len(), "clusters")?.saturating_add(1),
                    max: MAX_VEIN_CLUSTERS,
                });
            }
            parsed_clusters.push(entry);
        }

        return Ok(VeinScanSummary {
            has_cluster_details: true,
            total_clusters: cluster_count,
            algo_equiv_clusters,
            large_seam_clusters,
            large_cluster_min_lines,
            clusters: parsed_clusters,
        });
    }

    let algo_equiv_clusters =
        extract_required_u64(obj, "algo_equiv_clusters", "vein_scan_summary")?;
    let large_seam_clusters = match obj.get("large_seam_clusters") {
        Some(_) => extract_required_u64(obj, "large_seam_clusters", "vein_scan_summary")?,
        None => extract_required_u64(obj, "clusters_over_40_lines", "vein_scan_summary")?,
    };
    let total_clusters = match obj.get("total_clusters") {
        Some(_) => extract_required_u64(obj, "total_clusters", "vein_scan_summary")?,
        None => algo_equiv_clusters.max(large_seam_clusters),
    };

    Ok(VeinScanSummary {
        has_cluster_details: false,
        total_clusters,
        algo_equiv_clusters,
        large_seam_clusters,
        large_cluster_min_lines,
        clusters: Vec::new(),
    })
}

fn parse_vein_cluster_entry(
    value: &Value,
    idx: usize,
    large_cluster_min_lines: u64,
) -> Result<VeinClusterEntry, QualityRatchetError> {
    let ctx = format!("vein_scan_summary.clusters[{idx}]");
    let Some(obj) = value.as_object() else {
        return Err(QualityRatchetError::InvalidInput {
            context: ctx,
            reason: "cluster element must be a JSON object".to_owned(),
        });
    };

    let exact_kind = match obj.get("exact_kind").or_else(|| obj.get("kind")) {
        Some(v) => match v.as_str() {
            Some(s) => s.to_owned(),
            None => {
                return Err(QualityRatchetError::InvalidInput {
                    context: ctx,
                    reason: "cluster 'exact_kind' must be a string".to_owned(),
                });
            }
        },
        None => {
            return Err(QualityRatchetError::InvalidInput {
                context: ctx,
                reason: "cluster missing required string field 'exact_kind'".to_owned(),
            });
        }
    };

    let mut max_lines = 0u64;
    for field in ["duplicated_lines", "avg_lines", "line_count"] {
        if let Some(raw_num) = obj.get(field) {
            let Some(num) = raw_num.as_u64() else {
                return Err(QualityRatchetError::InvalidInput {
                    context: ctx,
                    reason: format!("cluster field '{field}' must be an unsigned integer"),
                });
            };
            max_lines = max_lines.max(num);
        }
    }

    let mut member_paths = Vec::new();
    if let Some(members_val) = obj.get("members") {
        let Some(members_arr) = members_val.as_array() else {
            return Err(QualityRatchetError::InvalidInput {
                context: ctx,
                reason: "cluster 'members' must be an array".to_owned(),
            });
        };
        let member_count = usize_to_u64(members_arr.len(), "cluster.members")?;
        if member_count > MAX_VEIN_CLUSTER_MEMBERS {
            return Err(QualityRatchetError::LimitExceeded {
                field: format!("{ctx}.members"),
                count: member_count,
                max: MAX_VEIN_CLUSTER_MEMBERS,
            });
        }
        member_paths.reserve(members_arr.len());
        let max_members_usize = usize::try_from(MAX_VEIN_CLUSTER_MEMBERS).map_err(|_| {
            QualityRatchetError::InvalidInput {
                context: ctx.clone(),
                reason: "MAX_VEIN_CLUSTER_MEMBERS exceeds platform usize".to_owned(),
            }
        })?;
        for member in members_arr {
            let Some(m_obj) = member.as_object() else {
                return Err(QualityRatchetError::InvalidInput {
                    context: ctx,
                    reason: "cluster member must be a JSON object".to_owned(),
                });
            };
            if let Some(line_count_val) = m_obj.get("line_count") {
                let Some(line_count) = line_count_val.as_u64() else {
                    return Err(QualityRatchetError::InvalidInput {
                        context: ctx,
                        reason: "member 'line_count' must be an unsigned integer".to_owned(),
                    });
                };
                max_lines = max_lines.max(line_count);
            }
            if let Some(path_val) = m_obj.get("path") {
                let Some(path_str) = path_val.as_str() else {
                    return Err(QualityRatchetError::InvalidInput {
                        context: ctx,
                        reason: "member 'path' must be a string".to_owned(),
                    });
                };
                if member_paths.len() >= max_members_usize {
                    return Err(QualityRatchetError::LimitExceeded {
                        field: format!("{ctx}.members"),
                        count: usize_to_u64(member_paths.len(), "member_paths")?.saturating_add(1),
                        max: MAX_VEIN_CLUSTER_MEMBERS,
                    });
                }
                member_paths.push(path_str.to_owned());
            }
        }
    }

    let is_algo_equiv = is_algo_equiv_kind(&exact_kind);
    let is_large_seam = max_lines > large_cluster_min_lines;

    Ok(VeinClusterEntry {
        exact_kind,
        max_lines,
        is_algo_equiv,
        is_large_seam,
        member_paths,
    })
}

fn is_algo_equiv_kind(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "algo_equiv" | "algo-equiv" | "algorithmic_equiv" | "algorithmic-equiv"
    )
}

/// Count bug-class lint suppression attributes (`allow(...)`, `expect(...)`, and
/// `cfg_attr(..., allow/expect(...))`) in Rust source text across single-line and
/// multi-line attributes while ignoring line/block comments and string literals.
#[must_use]
pub fn count_bug_class_allow_suppressions(source: &str) -> u64 {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut block_comment_depth = 0u64;
    let mut count = 0u64;

    while i < len {
        let b = bytes.get(i).copied().unwrap_or(0);
        let next = bytes.get(i.saturating_add(1)).copied().unwrap_or(0);

        if block_comment_depth > 0 {
            if b == b'/' && next == b'*' {
                block_comment_depth = block_comment_depth.saturating_add(1);
                i = i.saturating_add(2);
            } else if b == b'*' && next == b'/' {
                block_comment_depth = block_comment_depth.saturating_sub(1);
                i = i.saturating_add(2);
            } else {
                i = i.saturating_add(1);
            }
            continue;
        }

        // Line comment.
        if b == b'/' && next == b'/' {
            i = i.saturating_add(2);
            while i < len && bytes.get(i).copied() != Some(b'\n') {
                i = i.saturating_add(1);
            }
            continue;
        }

        // Block comment start.
        if b == b'/' && next == b'*' {
            block_comment_depth = 1;
            i = i.saturating_add(2);
            continue;
        }

        // Raw string literal r#"..."# / br#"..."#.
        if (b == b'r' || b == b'b')
            && let Some(end_idx) = try_skip_raw_string(bytes, i)
        {
            i = end_idx;
            continue;
        }

        // Byte char literal b'x' / b'\'' / b'"' or char literal 'x' / '\'' / '"' / '\u{...}'.
        if b == b'b'
            && next == b'\''
            && let Some(end_idx) = try_skip_char_literal(bytes, i.saturating_add(1))
        {
            i = end_idx;
            continue;
        }
        if b == b'\''
            && let Some(end_idx) = try_skip_char_literal(bytes, i)
        {
            i = end_idx;
            continue;
        }

        // Normal string literal "...".
        if b == b'"' {
            i = skip_quoted_literal(bytes, i, b'"');
            continue;
        }

        // Attribute start: `#` followed by optional `!` and optional whitespace then `[`.
        if b == b'#'
            && let Some((attr_body, after_idx)) = extract_attribute_body(source, i)
        {
            if attribute_contains_bug_class_suppression(attr_body) {
                count = count.saturating_add(1);
            }
            i = after_idx;
            continue;
        }

        i = i.saturating_add(1);
    }

    count
}

fn try_skip_char_literal(bytes: &[u8], quote_idx: usize) -> Option<usize> {
    if bytes.get(quote_idx).copied() != Some(b'\'') {
        return None;
    }
    let len = bytes.len();
    let after_open = quote_idx.saturating_add(1);
    let first = bytes.get(after_open).copied()?;
    if first == b'\\' {
        // Escaped char literal: '\'', '\"', '\n', '\x7f', '\u{...}'.
        let mut pos = after_open.saturating_add(2);
        while pos < len {
            let cur = bytes.get(pos).copied()?;
            if cur == b'\'' {
                return Some(pos.saturating_add(1));
            }
            if cur == b'\n' || cur == b'\r' {
                return None;
            }
            pos = pos.saturating_add(1);
        }
        return None;
    }
    if first == b'\'' || first == b'\n' || first == b'\r' {
        return None;
    }
    // Determine exact UTF-8 byte width of the single character so ASCII `'a` lifetimes
    // never match a later `'` (e.g., `'a, 'b`).
    let char_width = if first < 0x80 {
        1usize
    } else if (first & 0xE0) == 0xC0 {
        2usize
    } else if (first & 0xF0) == 0xE0 {
        3usize
    } else if (first & 0xF8) == 0xF0 {
        4usize
    } else {
        return None;
    };
    let close_idx = after_open.saturating_add(char_width);
    if bytes.get(close_idx).copied() == Some(b'\'') {
        return Some(close_idx.saturating_add(1));
    }
    // Not a char literal (e.g., lifetime `'a` or `'static`).
    None
}

fn try_skip_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut pos = start;
    if bytes.get(pos).copied() == Some(b'b') {
        pos = pos.saturating_add(1);
    }
    if bytes.get(pos).copied() != Some(b'r') {
        return None;
    }
    pos = pos.saturating_add(1);
    let mut hashes = 0usize;
    while bytes.get(pos).copied() == Some(b'#') {
        hashes = hashes.saturating_add(1);
        pos = pos.saturating_add(1);
    }
    if bytes.get(pos).copied() != Some(b'"') {
        return None;
    }
    pos = pos.saturating_add(1);
    let len = bytes.len();
    while pos < len {
        if bytes.get(pos).copied() == Some(b'"') {
            let mut matched = 0usize;
            while matched < hashes
                && bytes
                    .get(pos.saturating_add(1).saturating_add(matched))
                    .copied()
                    == Some(b'#')
            {
                matched = matched.saturating_add(1);
            }
            if matched == hashes {
                return Some(pos.saturating_add(1).saturating_add(hashes));
            }
        }
        pos = pos.saturating_add(1);
    }
    Some(len)
}

fn skip_quoted_literal(bytes: &[u8], start: usize, quote: u8) -> usize {
    let len = bytes.len();
    let mut pos = start.saturating_add(1);
    while pos < len {
        let cur = bytes.get(pos).copied().unwrap_or(0);
        if cur == b'\\' {
            pos = pos.saturating_add(2);
            continue;
        }
        if cur == quote {
            return pos.saturating_add(1);
        }
        pos = pos.saturating_add(1);
    }
    len
}

fn extract_attribute_body(source: &str, hash_idx: usize) -> Option<(&str, usize)> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut pos = hash_idx.saturating_add(1);
    while pos < len && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
        pos = pos.saturating_add(1);
    }
    if bytes.get(pos).copied() == Some(b'!') {
        pos = pos.saturating_add(1);
        while pos < len && bytes.get(pos).is_some_and(u8::is_ascii_whitespace) {
            pos = pos.saturating_add(1);
        }
    }
    if bytes.get(pos).copied() != Some(b'[') {
        return None;
    }
    pos = pos.saturating_add(1);
    let body_start = pos;
    let mut body_end = len;
    let mut bracket_depth = 1u64;
    while pos < len && bracket_depth > 0 {
        let cur = bytes.get(pos).copied().unwrap_or(0);
        let next = bytes.get(pos.saturating_add(1)).copied().unwrap_or(0);
        if cur == b'/' && next == b'/' {
            pos = pos.saturating_add(2);
            while pos < len && bytes.get(pos).copied() != Some(b'\n') {
                pos = pos.saturating_add(1);
            }
            continue;
        }
        if cur == b'"' {
            pos = skip_quoted_literal(bytes, pos, b'"');
            continue;
        }
        if cur == b'[' {
            bracket_depth = bracket_depth.saturating_add(1);
        } else if cur == b']' {
            bracket_depth = bracket_depth.saturating_sub(1);
            if bracket_depth == 0 {
                body_end = pos;
                pos = pos.saturating_add(1);
                break;
            }
        }
        pos = pos.saturating_add(1);
    }
    let text = source.get(body_start..body_end)?;
    Some((text, pos))
}

fn attribute_contains_bug_class_suppression(attr_body: &str) -> bool {
    let max_len = attr_body.len();
    let mut compact = String::with_capacity(max_len);
    let mut in_comment = false;
    let mut in_string = false;
    let mut escape = false;
    let bytes = attr_body.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        let b = bytes.get(idx).copied().unwrap_or(0);
        let next = bytes.get(idx.saturating_add(1)).copied().unwrap_or(0);
        if in_comment {
            if b == b'\n' {
                in_comment = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'/' && next == b'/' {
            in_comment = true;
            idx = idx.saturating_add(2);
            continue;
        }
        if b == b'"' {
            in_string = true;
            idx = idx.saturating_add(1);
            continue;
        }
        if !b.is_ascii_whitespace() && compact.len() < max_len {
            compact.push(char::from(b));
        }
        idx = idx.saturating_add(1);
    }
    let has_suppression_head = compact.starts_with("allow(")
        || compact.starts_with("expect(")
        || (compact.starts_with("cfg_attr(")
            && (compact.contains(",allow(") || compact.contains(",expect(")));
    if !has_suppression_head {
        return false;
    }
    for token in BUG_CLASS_ALLOW_TOKENS {
        if compact.contains(token) {
            return true;
        }
    }
    false
}

/// Project parsed Octet and Vein scan outputs plus explicit per-scope bug-class suppression
/// counts into a [`QualityRatchetObservation`] aligned with `baseline.scopes`.
///
/// Fails closed if:
/// - `vein` is a compact summary without per-cluster `member_paths` (`has_cluster_details == false`),
/// - any Vein cluster omits `member_paths` (cannot be attributed safely to scopes), or
/// - any scope in `baseline` is missing from `bug_class_allows_by_scope`.
///
/// # Errors
/// Returns [`QualityRatchetError`] on invalid baseline, missing metrics, pathless clusters,
/// or exceeded bounds.
pub fn build_observation_from_scans(
    baseline: &QualityRatchetBaseline,
    octet: &OctetScanReport,
    vein: &VeinScanSummary,
    bug_class_allows_by_scope: &BTreeMap<String, u64>,
) -> Result<QualityRatchetObservation, QualityRatchetError> {
    baseline.validate()?;
    if !vein.has_cluster_details {
        return Err(QualityRatchetError::InvalidInput {
            context: "build_observation_from_scans".to_owned(),
            reason: "compact vein_scan_summary without per-cluster member paths cannot be projected into per-scope ceilings".to_owned(),
        });
    }
    for (idx, cluster) in vein.clusters.iter().enumerate() {
        if cluster.member_paths.is_empty() {
            return Err(QualityRatchetError::InvalidInput {
                context: format!("vein.clusters[{idx}]"),
                reason: "cluster has no member_paths and cannot be safely attributed to scopes"
                    .to_owned(),
            });
        }
    }

    let mut scopes: BTreeMap<String, ScopeQualityMetrics> = BTreeMap::new();

    for (scope_name, ceiling) in &baseline.scopes {
        let Some(&bug_class_allow_suppressions) = bug_class_allows_by_scope.get(scope_name) else {
            return Err(QualityRatchetError::MissingObservedMetric {
                scope: scope_name.clone(),
                metric: "suppressions.bug_class_allow".to_owned(),
            });
        };

        let mut metrics = ScopeQualityMetrics {
            bug_class_allow_suppressions,
            ..ScopeQualityMetrics::default()
        };

        // Initialize every baseline-tracked per-lint ceiling explicitly to 0 so
        // evaluate_quality_ratchet can enforce strict presence without fail-open defaults.
        for lint_name in ceiling.octet_lint_ceilings.keys() {
            if metrics.octet_lint_counts.len() >= MAX_RATCHET_LINTS_PER_SCOPE_USIZE {
                return Err(QualityRatchetError::LimitExceeded {
                    field: format!("observed.scopes.{scope_name}.octet_lint_counts"),
                    count: usize_to_u64(metrics.octet_lint_counts.len(), "octet_lint_counts")?
                        .saturating_add(1),
                    max: MAX_RATCHET_LINTS_PER_SCOPE,
                });
            }
            let _prev = metrics.octet_lint_counts.insert(lint_name.clone(), 0);
        }

        for (file_path, file_findings) in &octet.by_file {
            if !path_matches_prefix(file_path, &ceiling.path_prefix) {
                continue;
            }
            metrics.octet_tier1_total = metrics
                .octet_tier1_total
                .saturating_add(file_findings.tier1_total);
            metrics.octet_tier2_total = metrics
                .octet_tier2_total
                .saturating_add(file_findings.tier2_total);
            for (lint_name, &lint_count) in &file_findings.lint_counts {
                if matches!(
                    classify_octet_lint_tier(lint_name),
                    OctetLintTier::Tier1 | OctetLintTier::Tier2
                ) || ceiling.octet_lint_ceilings.contains_key(lint_name)
                {
                    if !metrics.octet_lint_counts.contains_key(lint_name)
                        && metrics.octet_lint_counts.len() >= MAX_RATCHET_LINTS_PER_SCOPE_USIZE
                    {
                        return Err(QualityRatchetError::LimitExceeded {
                            field: format!("observed.scopes.{scope_name}.octet_lint_counts"),
                            count: usize_to_u64(
                                metrics.octet_lint_counts.len(),
                                "octet_lint_counts",
                            )?
                            .saturating_add(1),
                            max: MAX_RATCHET_LINTS_PER_SCOPE,
                        });
                    }
                    let slot = metrics
                        .octet_lint_counts
                        .entry(lint_name.clone())
                        .or_insert(0);
                    *slot = slot.saturating_add(lint_count);
                }
            }
        }

        for cluster in &vein.clusters {
            let touches_scope = cluster
                .member_paths
                .iter()
                .any(|p| path_matches_prefix(p, &ceiling.path_prefix));
            if !touches_scope {
                continue;
            }
            if cluster.is_algo_equiv {
                metrics.vein_algo_equiv_clusters =
                    metrics.vein_algo_equiv_clusters.saturating_add(1);
            }
            if cluster.is_large_seam {
                metrics.vein_large_seam_clusters =
                    metrics.vein_large_seam_clusters.saturating_add(1);
            }
        }

        if scopes.len() >= MAX_RATCHET_SCOPES_USIZE {
            return Err(QualityRatchetError::LimitExceeded {
                field: "observed.scopes".to_owned(),
                count: usize_to_u64(scopes.len(), "scopes")?.saturating_add(1),
                max: MAX_RATCHET_SCOPES,
            });
        }
        let _previous = scopes.insert(scope_name.clone(), metrics);
    }

    Ok(QualityRatchetObservation {
        schema: QUALITY_RATCHET_SCHEMA.to_owned(),
        repo: baseline.repo.clone(),
        scopes,
    })
}

/// Pure fail-closed evaluator comparing `observed` metrics against `baseline` ceilings.
///
/// Fails closed with:
/// - [`QualityRatchetError::MissingObservedScope`] if any scope in `baseline` is absent
///   from `observed`,
/// - [`QualityRatchetError::MissingObservedMetric`] if any per-lint ceiling key in
///   `baseline` is absent from `observed.scopes[scope].octet_lint_counts`,
/// - [`QualityRatchetReport`] with `passed == false` and exact per-metric
///   [`QualityRatchetRegression`] entries whenever `observed > ceiling`.
///
/// # Errors
/// Returns [`QualityRatchetError`] on invalid schema/bounds, repo mismatch, or missing scope/metric.
pub fn evaluate_quality_ratchet(
    baseline: &QualityRatchetBaseline,
    observed: &QualityRatchetObservation,
) -> Result<QualityRatchetReport, QualityRatchetError> {
    baseline.validate()?;
    observed.validate()?;
    if baseline.repo != observed.repo {
        return Err(QualityRatchetError::InvalidInput {
            context: "evaluate_quality_ratchet".to_owned(),
            reason: format!(
                "repo mismatch: baseline is '{}', observed is '{}'",
                baseline.repo, observed.repo
            ),
        });
    }

    let mut regressions = Vec::new();
    let mut improvements = Vec::new();
    let mut scopes_checked = 0u64;

    for (scope_name, ceiling) in &baseline.scopes {
        let Some(metrics) = observed.scopes.get(scope_name) else {
            return Err(QualityRatchetError::MissingObservedScope {
                scope: scope_name.clone(),
            });
        };
        scopes_checked = scopes_checked.saturating_add(1);

        compare_metric(
            scope_name,
            "octet.tier1_total",
            ceiling.octet_tier1_max,
            metrics.octet_tier1_total,
            &mut regressions,
            &mut improvements,
        )?;
        compare_metric(
            scope_name,
            "octet.tier2_total",
            ceiling.octet_tier2_max,
            metrics.octet_tier2_total,
            &mut regressions,
            &mut improvements,
        )?;

        for (lint_name, &lint_ceiling) in &ceiling.octet_lint_ceilings {
            let Some(&observed_count) = metrics.octet_lint_counts.get(lint_name) else {
                return Err(QualityRatchetError::MissingObservedMetric {
                    scope: scope_name.clone(),
                    metric: format!("octet.lint.{lint_name}"),
                });
            };
            let metric_name = format!("octet.lint.{lint_name}");
            compare_metric(
                scope_name,
                &metric_name,
                lint_ceiling,
                observed_count,
                &mut regressions,
                &mut improvements,
            )?;
        }

        compare_metric(
            scope_name,
            "vein.algo_equiv_clusters",
            ceiling.vein_algo_equiv_max,
            metrics.vein_algo_equiv_clusters,
            &mut regressions,
            &mut improvements,
        )?;
        compare_metric(
            scope_name,
            "vein.large_seam_clusters",
            ceiling.vein_large_seam_max,
            metrics.vein_large_seam_clusters,
            &mut regressions,
            &mut improvements,
        )?;
        compare_metric(
            scope_name,
            "suppressions.bug_class_allow",
            ceiling.bug_class_allow_max,
            metrics.bug_class_allow_suppressions,
            &mut regressions,
            &mut improvements,
        )?;
    }

    let passed = regressions.is_empty();
    Ok(QualityRatchetReport {
        schema: QUALITY_RATCHET_SCHEMA.to_owned(),
        repo: baseline.repo.clone(),
        passed,
        scopes_checked,
        regressions,
        improvements,
    })
}

/// Strictly lower baseline ceilings when observed counts improve (never raises!).
///
/// Refuses to ratchet with [`QualityRatchetError::RegressionBlockedRatchet`] if any
/// observed metric exceeds its current baseline ceiling.
///
/// # Errors
/// Returns [`QualityRatchetError`] if validation fails, a scope or metric is missing,
/// or any metric regressed above its current ceiling.
pub fn ratchet_down_baseline(
    baseline: &QualityRatchetBaseline,
    observed: &QualityRatchetObservation,
) -> Result<QualityRatchetBaseline, QualityRatchetError> {
    let report = evaluate_quality_ratchet(baseline, observed)?;
    if !report.passed {
        let regression_count = usize_to_u64(report.regressions.len(), "regressions")?;
        return Err(QualityRatchetError::RegressionBlockedRatchet { regression_count });
    }

    let mut next_scopes: BTreeMap<String, ScopeQualityCeiling> = BTreeMap::new();
    for (scope_name, ceiling) in &baseline.scopes {
        let Some(metrics) = observed.scopes.get(scope_name) else {
            return Err(QualityRatchetError::MissingObservedScope {
                scope: scope_name.clone(),
            });
        };

        let mut next_lint_ceilings: BTreeMap<String, u64> = BTreeMap::new();
        for (lint_name, &lint_ceiling) in &ceiling.octet_lint_ceilings {
            let Some(&observed_count) = metrics.octet_lint_counts.get(lint_name) else {
                return Err(QualityRatchetError::MissingObservedMetric {
                    scope: scope_name.clone(),
                    metric: format!("octet.lint.{lint_name}"),
                });
            };
            if next_lint_ceilings.len() >= MAX_RATCHET_LINTS_PER_SCOPE_USIZE {
                return Err(QualityRatchetError::LimitExceeded {
                    field: format!("ratchet.{scope_name}.octet_lint_ceilings"),
                    count: usize_to_u64(next_lint_ceilings.len(), "octet_lint_ceilings")?
                        .saturating_add(1),
                    max: MAX_RATCHET_LINTS_PER_SCOPE,
                });
            }
            let _prev =
                next_lint_ceilings.insert(lint_name.clone(), lint_ceiling.min(observed_count));
        }

        if next_scopes.len() >= MAX_RATCHET_SCOPES_USIZE {
            return Err(QualityRatchetError::LimitExceeded {
                field: "ratchet.scopes".to_owned(),
                count: usize_to_u64(next_scopes.len(), "scopes")?.saturating_add(1),
                max: MAX_RATCHET_SCOPES,
            });
        }
        let _prev = next_scopes.insert(
            scope_name.clone(),
            ScopeQualityCeiling {
                path_prefix: ceiling.path_prefix.clone(),
                octet_tier1_max: ceiling.octet_tier1_max.min(metrics.octet_tier1_total),
                octet_tier2_max: ceiling.octet_tier2_max.min(metrics.octet_tier2_total),
                octet_lint_ceilings: next_lint_ceilings,
                vein_algo_equiv_max: ceiling
                    .vein_algo_equiv_max
                    .min(metrics.vein_algo_equiv_clusters),
                vein_large_seam_max: ceiling
                    .vein_large_seam_max
                    .min(metrics.vein_large_seam_clusters),
                bug_class_allow_max: ceiling
                    .bug_class_allow_max
                    .min(metrics.bug_class_allow_suppressions),
            },
        );
    }

    Ok(QualityRatchetBaseline {
        schema: baseline.schema.clone(),
        repo: baseline.repo.clone(),
        vein_large_cluster_min_lines: baseline.vein_large_cluster_min_lines,
        scopes: next_scopes,
    })
}

fn compare_metric(
    scope: &str,
    metric: &str,
    ceiling: u64,
    observed: u64,
    regressions: &mut Vec<QualityRatchetRegression>,
    improvements: &mut Vec<QualityRatchetImprovement>,
) -> Result<(), QualityRatchetError> {
    if observed > ceiling {
        if regressions.len() >= MAX_RATCHET_FINDINGS_USIZE {
            return Err(QualityRatchetError::LimitExceeded {
                field: "report.regressions".to_owned(),
                count: usize_to_u64(regressions.len(), "regressions")?.saturating_add(1),
                max: MAX_RATCHET_FINDINGS,
            });
        }
        regressions.push(QualityRatchetRegression {
            scope: scope.to_owned(),
            metric: metric.to_owned(),
            ceiling,
            observed,
        });
    } else if observed < ceiling {
        if improvements.len() >= MAX_RATCHET_FINDINGS_USIZE {
            return Err(QualityRatchetError::LimitExceeded {
                field: "report.improvements".to_owned(),
                count: usize_to_u64(improvements.len(), "improvements")?.saturating_add(1),
                max: MAX_RATCHET_FINDINGS,
            });
        }
        improvements.push(QualityRatchetImprovement {
            scope: scope.to_owned(),
            metric: metric.to_owned(),
            ceiling,
            observed,
        });
    }
    Ok(())
}

fn path_matches_prefix(file_path: &str, prefix: &str) -> bool {
    if prefix.ends_with('/') {
        file_path.starts_with(prefix)
    } else {
        file_path == prefix
            || file_path
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.starts_with('/'))
    }
}

fn extract_required_u64(
    obj: &serde_json::Map<String, Value>,
    field: &str,
    context: &str,
) -> Result<u64, QualityRatchetError> {
    let Some(val) = obj.get(field) else {
        return Err(QualityRatchetError::InvalidInput {
            context: context.to_owned(),
            reason: format!("missing required unsigned integer field '{field}'"),
        });
    };
    val.as_u64()
        .ok_or_else(|| QualityRatchetError::InvalidInput {
            context: context.to_owned(),
            reason: format!("field '{field}' must be an unsigned integer"),
        })
}

fn validate_identifier(value: &str, field: &str) -> Result<(), QualityRatchetError> {
    let len = usize_to_u64(value.len(), field)?;
    if value.is_empty()
        || len > MAX_IDENTIFIER_BYTES
        || value
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(QualityRatchetError::InvalidInput {
            context: field.to_owned(),
            reason: "identifier is empty, oversized, or contains whitespace/control characters"
                .to_owned(),
        });
    }
    Ok(())
}

fn validate_path_prefix(value: &str, field: &str) -> Result<(), QualityRatchetError> {
    let len = usize_to_u64(value.len(), field)?;
    if value.is_empty()
        || len > MAX_IDENTIFIER_BYTES
        || value.starts_with('/')
        || value.contains("..")
        || value.bytes().any(|b| b.is_ascii_control())
    {
        return Err(QualityRatchetError::InvalidInput {
            context: field.to_owned(),
            reason: "path_prefix must be a non-empty relative path without '..' or control chars"
                .to_owned(),
        });
    }
    Ok(())
}

fn usize_to_u64(value: usize, field: &str) -> Result<u64, QualityRatchetError> {
    u64::try_from(value).map_err(|_| QualityRatchetError::InvalidInput {
        context: field.to_owned(),
        reason: "integer exceeds u64 range".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_baseline() -> QualityRatchetBaseline {
        let mut lint_ceilings = BTreeMap::new();
        let _prev = lint_ceilings.insert("no_unwrap".to_owned(), 0);
        let _prev = lint_ceilings.insert("ignored_result".to_owned(), 2);
        let _prev = lint_ceilings.insert("raw_bool_parameter".to_owned(), 1);

        let mut scopes = BTreeMap::new();
        let _prev = scopes.insert(
            "ops_tools_converge".to_owned(),
            ScopeQualityCeiling {
                path_prefix: "crates/kiln-cli/src/ops_tools/converge_daemon.rs".to_owned(),
                octet_tier1_max: 2,
                octet_tier2_max: 1,
                octet_lint_ceilings: lint_ceilings,
                vein_algo_equiv_max: 1,
                vein_large_seam_max: 2,
                bug_class_allow_max: 1,
            },
        );

        QualityRatchetBaseline {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            vein_large_cluster_min_lines: DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES,
            scopes,
        }
    }

    #[test]
    fn evaluate_quality_ratchet_passes_when_within_ceilings() -> Result<(), QualityRatchetError> {
        let baseline = sample_baseline();
        let mut lint_counts = BTreeMap::new();
        let _prev = lint_counts.insert("no_unwrap".to_owned(), 0);
        let _prev = lint_counts.insert("ignored_result".to_owned(), 1);
        let _prev = lint_counts.insert("raw_bool_parameter".to_owned(), 0);

        let mut observed_scopes = BTreeMap::new();
        let _prev = observed_scopes.insert(
            "ops_tools_converge".to_owned(),
            ScopeQualityMetrics {
                octet_tier1_total: 1,
                octet_tier2_total: 0,
                octet_lint_counts: lint_counts,
                vein_algo_equiv_clusters: 0,
                vein_large_seam_clusters: 1,
                bug_class_allow_suppressions: 0,
            },
        );
        let observed = QualityRatchetObservation {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            scopes: observed_scopes,
        };

        let report = evaluate_quality_ratchet(&baseline, &observed)?;
        assert!(report.passed);
        assert_eq!(report.scopes_checked, 1);
        assert!(report.regressions.is_empty());
        assert!(!report.improvements.is_empty());
        Ok(())
    }

    #[test]
    fn evaluate_quality_ratchet_fails_closed_on_exact_per_metric_regressions()
    -> Result<(), QualityRatchetError> {
        let baseline = sample_baseline();
        let mut lint_counts = BTreeMap::new();
        let _prev = lint_counts.insert("no_unwrap".to_owned(), 1);
        let _prev = lint_counts.insert("ignored_result".to_owned(), 3);
        let _prev = lint_counts.insert("raw_bool_parameter".to_owned(), 1);

        let mut observed_scopes = BTreeMap::new();
        let _prev = observed_scopes.insert(
            "ops_tools_converge".to_owned(),
            ScopeQualityMetrics {
                octet_tier1_total: 4,
                octet_tier2_total: 1,
                octet_lint_counts: lint_counts,
                vein_algo_equiv_clusters: 2,
                vein_large_seam_clusters: 2,
                bug_class_allow_suppressions: 2,
            },
        );
        let observed = QualityRatchetObservation {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            scopes: observed_scopes,
        };

        let report = evaluate_quality_ratchet(&baseline, &observed)?;
        assert!(!report.passed);
        assert_eq!(report.regressions.len(), 5);
        assert!(report.regressions.contains(&QualityRatchetRegression {
            scope: "ops_tools_converge".to_owned(),
            metric: "octet.tier1_total".to_owned(),
            ceiling: 2,
            observed: 4,
        }));
        assert!(report.regressions.contains(&QualityRatchetRegression {
            scope: "ops_tools_converge".to_owned(),
            metric: "octet.lint.no_unwrap".to_owned(),
            ceiling: 0,
            observed: 1,
        }));
        assert!(report.regressions.contains(&QualityRatchetRegression {
            scope: "ops_tools_converge".to_owned(),
            metric: "vein.algo_equiv_clusters".to_owned(),
            ceiling: 1,
            observed: 2,
        }));
        assert!(report.regressions.contains(&QualityRatchetRegression {
            scope: "ops_tools_converge".to_owned(),
            metric: "suppressions.bug_class_allow".to_owned(),
            ceiling: 1,
            observed: 2,
        }));

        // Ratcheting down must refuse when any regression exists (never raises ceilings).
        assert_eq!(
            ratchet_down_baseline(&baseline, &observed),
            Err(QualityRatchetError::RegressionBlockedRatchet {
                regression_count: 5,
            })
        );
        Ok(())
    }

    #[test]
    fn ratchet_down_baseline_strictly_lowers_ceilings_and_never_raises()
    -> Result<(), QualityRatchetError> {
        let baseline = sample_baseline();
        let mut lint_counts = BTreeMap::new();
        let _prev = lint_counts.insert("no_unwrap".to_owned(), 0);
        let _prev = lint_counts.insert("ignored_result".to_owned(), 0);
        let _prev = lint_counts.insert("raw_bool_parameter".to_owned(), 0);

        let mut observed_scopes = BTreeMap::new();
        let _prev = observed_scopes.insert(
            "ops_tools_converge".to_owned(),
            ScopeQualityMetrics {
                octet_tier1_total: 0,
                octet_tier2_total: 0,
                octet_lint_counts: lint_counts,
                vein_algo_equiv_clusters: 0,
                vein_large_seam_clusters: 1,
                bug_class_allow_suppressions: 0,
            },
        );
        let observed = QualityRatchetObservation {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            scopes: observed_scopes,
        };

        let ratcheted = ratchet_down_baseline(&baseline, &observed)?;
        let Some(scope) = ratcheted.scopes.get("ops_tools_converge") else {
            return Err(QualityRatchetError::MissingObservedScope {
                scope: "ops_tools_converge".to_owned(),
            });
        };
        assert_eq!(scope.octet_tier1_max, 0);
        assert_eq!(scope.octet_tier2_max, 0);
        assert_eq!(scope.octet_lint_ceilings.get("ignored_result"), Some(&0));
        assert_eq!(
            scope.octet_lint_ceilings.get("raw_bool_parameter"),
            Some(&0)
        );
        assert_eq!(scope.vein_algo_equiv_max, 0);
        assert_eq!(scope.vein_large_seam_max, 1);
        assert_eq!(scope.bug_class_allow_max, 0);
        Ok(())
    }

    #[test]
    fn missing_scope_or_missing_metric_in_observed_fails_closed() {
        let baseline = sample_baseline();
        let empty_observed = QualityRatchetObservation {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            scopes: BTreeMap::new(),
        };
        assert_eq!(
            evaluate_quality_ratchet(&baseline, &empty_observed),
            Err(QualityRatchetError::MissingObservedScope {
                scope: "ops_tools_converge".to_owned(),
            })
        );

        // Missing a tracked per-lint count must fail closed (never unwrap_or(0)).
        let mut partial_scopes = BTreeMap::new();
        let _prev = partial_scopes.insert(
            "ops_tools_converge".to_owned(),
            ScopeQualityMetrics {
                octet_tier1_total: 0,
                octet_tier2_total: 0,
                octet_lint_counts: BTreeMap::new(),
                vein_algo_equiv_clusters: 0,
                vein_large_seam_clusters: 0,
                bug_class_allow_suppressions: 0,
            },
        );
        let partial_observed = QualityRatchetObservation {
            schema: QUALITY_RATCHET_SCHEMA.to_owned(),
            repo: "OnixResearch/kiln".to_owned(),
            scopes: partial_scopes,
        };
        assert!(matches!(
            evaluate_quality_ratchet(&baseline, &partial_observed),
            Err(QualityRatchetError::MissingObservedMetric { .. })
        ));

        // JSON deserialization omitting `octet_lint_counts` must fail closed (no serde(default)).
        let missing_lint_map_json = serde_json::json!({
            "octet_tier1_total": 0,
            "octet_tier2_total": 0,
            "vein_algo_equiv_clusters": 0,
            "vein_large_seam_clusters": 0,
            "bug_class_allow_suppressions": 0
        })
        .to_string();
        assert!(serde_json::from_str::<ScopeQualityMetrics>(&missing_lint_map_json).is_err());
    }

    #[test]
    fn parsers_and_projection_fail_closed_on_compact_or_pathless_vein_and_missing_allows()
    -> Result<(), QualityRatchetError> {
        let octet_jsonl = concat!(
            r#"{"version":2,"lint":"no_unwrap","file":"crates/kiln-cli/src/ops_tools/converge_daemon.rs","line":42}"#,
            "\n",
            r#"{"version":2,"lint":"raw_bool_parameter","file":"crates/kiln-cli/src/ops_tools/converge_daemon.rs","line":88}"#,
            "\n",
            r#"{"version":2,"lint":"non_trait_imports","file":"crates/kiln-cli/src/ops_tools/converge_daemon.rs","line":5}"#,
            "\n"
        );
        let octet = parse_octet_jsonl(octet_jsonl)?;
        assert_eq!(octet.lines_parsed, 3);
        assert_eq!(octet.tier1_total, 1);
        assert_eq!(octet.tier2_total, 1);
        assert_eq!(octet.other_total, 1);

        let vein_full = serde_json::json!({
            "schema_version": 2,
            "clusters": [
                {
                    "exact_kind": "algo_equiv",
                    "avg_lines": 18,
                    "duplicated_lines": 18,
                    "members": [
                        { "path": "crates/kiln-cli/src/ops_tools/converge_daemon.rs", "line_count": 18 }
                    ]
                },
                {
                    "exact_kind": "near-clone",
                    "avg_lines": 55,
                    "duplicated_lines": 55,
                    "members": [
                        { "path": "crates/kiln-cli/src/ops_tools/converge_daemon.rs", "line_count": 55 }
                    ]
                }
            ]
        })
        .to_string();
        let vein = parse_vein_scan_summary_json(&vein_full, DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES)?;
        assert!(vein.has_cluster_details);
        assert_eq!(vein.total_clusters, 2);
        assert_eq!(vein.algo_equiv_clusters, 1);
        assert_eq!(vein.large_seam_clusters, 1);

        let vein_compact = serde_json::json!({
            "total_clusters": 4,
            "algo_equiv_clusters": 1,
            "large_seam_clusters": 2
        })
        .to_string();
        let parsed_compact =
            parse_vein_scan_summary_json(&vein_compact, DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES)?;
        assert!(!parsed_compact.has_cluster_details);
        assert_eq!(parsed_compact.total_clusters, 4);
        assert_eq!(parsed_compact.algo_equiv_clusters, 1);
        assert_eq!(parsed_compact.large_seam_clusters, 2);

        let baseline = sample_baseline();
        let mut allows = BTreeMap::new();
        let _prev = allows.insert("ops_tools_converge".to_owned(), 0);

        // Compact Vein summary without cluster paths must fail closed during projection!
        assert!(matches!(
            build_observation_from_scans(&baseline, &octet, &parsed_compact, &allows),
            Err(QualityRatchetError::InvalidInput { .. })
        ));

        // Pathless cluster must also fail closed during projection!
        let vein_pathless = serde_json::json!({
            "clusters": [
                { "exact_kind": "algo_equiv", "duplicated_lines": 50, "members": [] }
            ]
        })
        .to_string();
        let parsed_pathless =
            parse_vein_scan_summary_json(&vein_pathless, DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES)?;
        assert!(matches!(
            build_observation_from_scans(&baseline, &octet, &parsed_pathless, &allows),
            Err(QualityRatchetError::InvalidInput { .. })
        ));

        // Missing scope in bug_class_allows_by_scope must fail closed!
        assert_eq!(
            build_observation_from_scans(&baseline, &octet, &vein, &BTreeMap::new()),
            Err(QualityRatchetError::MissingObservedMetric {
                scope: "ops_tools_converge".to_owned(),
                metric: "suppressions.bug_class_allow".to_owned(),
            })
        );

        // Project scans into observation and evaluate against baseline.
        let observed = build_observation_from_scans(&baseline, &octet, &vein, &allows)?;
        let report = evaluate_quality_ratchet(&baseline, &observed)?;
        // no_unwrap ceiling is 0, observed 1 -> fails closed!
        assert!(!report.passed);
        assert!(report.regressions.contains(&QualityRatchetRegression {
            scope: "ops_tools_converge".to_owned(),
            metric: "octet.lint.no_unwrap".to_owned(),
            ceiling: 0,
            observed: 1,
        }));

        // Malformed JSON inputs must fail closed.
        assert!(matches!(
            parse_quality_ratchet_baseline("{not valid json"),
            Err(QualityRatchetError::InvalidJson { .. })
        ));
        assert!(matches!(
            parse_octet_jsonl("{\"lint\":\"no_unwrap\"}\n"),
            Err(QualityRatchetError::InvalidInput { .. })
        ));
        assert!(matches!(
            parse_octet_jsonl("not-json-at-all\n"),
            Err(QualityRatchetError::InvalidJson { .. })
        ));
        assert!(matches!(
            parse_vein_scan_summary_json("[]", DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES),
            Err(QualityRatchetError::InvalidInput { .. })
        ));
        assert!(matches!(
            parse_vein_scan_summary_json("{broken", DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES),
            Err(QualityRatchetError::InvalidJson { .. })
        ));
        assert!(matches!(
            parse_vein_scan_summary_json("{}", DEFAULT_VEIN_LARGE_CLUSTER_MIN_LINES),
            Err(QualityRatchetError::InvalidInput { .. })
        ));
        Ok(())
    }

    #[test]
    fn suppression_scanner_catches_multiline_whitespace_cfg_attr_and_expect_while_ignoring_comments()
     {
        let sample_src = concat!(
            "// #[",
            "allow(clippy::unwrap_used)]\n",
            "/* #[",
            "allow(no_recursion)] */\n",
            "const S: &str = \"#[",
            "allow(no_unwrap)]\";\n",
            "#[",
            "allow(\n    clippy::unwrap_used\n)]\n",
            "fn a() {}\n",
            "#[ ",
            "allow ( no_recursion ) ]\n",
            "fn b() {}\n",
            "#[",
            "cfg_attr(test, allow(ignored_result))]\n",
            "fn c() {}\n",
            "#[",
            "expect(clippy::indexing_slicing)]\n",
            "fn d() {}\n",
        );
        assert_eq!(count_bug_class_allow_suppressions(sample_src), 4);

        // Char literals containing `"` (`'"'` / `b'"'`) and lifetimes must NOT swallow following attributes,
        // and long (>4096-byte) attribute lists must not truncate!
        let mut long_attr = String::from(
            "let _q = '\"';\nlet _b = b'\"';\nfn f<'a>(s: &'a str) -> &'a str { s }\n#[",
        );
        long_attr.push_str("allow(");
        for _ in 0..300 {
            long_attr.push_str("some_long_benign_lint_name, ");
        }
        long_attr.push_str("clippy::unwrap_used)]\nfn hidden_at_end() {}\n");
        assert!(long_attr.len() > 5_000);
        assert_eq!(count_bug_class_allow_suppressions(&long_attr), 1);
    }

    #[test]
    fn repo_cairn_quality_ratchet_json_parses_and_validates() -> Result<(), QualityRatchetError> {
        let raw = include_str!("../../../../.cairn/quality-ratchet.json");
        let baseline = parse_quality_ratchet_baseline(raw)?;
        assert_eq!(baseline.schema, QUALITY_RATCHET_SCHEMA);
        assert_eq!(baseline.repo, "OnixResearch/kiln");
        assert!(baseline.scopes.contains_key("kiln_cli_converge_daemon"));
        assert!(baseline.scopes.contains_key("kiln_cli_quality_ratchet"));
        assert_eq!(
            count_bug_class_allow_suppressions(include_str!("quality_ratchet.rs")),
            0
        );
        Ok(())
    }
}
