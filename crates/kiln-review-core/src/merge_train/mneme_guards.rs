//! Pure `#![no_std]` + `alloc` Wave 47 closed-loop bug-immunity engine:
//! executable guard rules on [`MnemePlaybookFailureEntry`], deterministic
//! compilation into `mneme-compiled-guards.v1`, `<5ms` source evaluation for
//! Rust and Nickel files, and incident-to-guard synthesis from `chaoscontrol`
//! and `compiler-lab` counterexample reports.
//!
//! Performs zero filesystem, network, clock, or subprocess I/O.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use super::playbook::{
    EntryDigestInput, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1, MnemePlaybookFailureEntry, PlaybookSeverity,
    compute_entry_digest,
};

/// Canonical schema identifier for compiled Mneme executable guard packs
/// consumed by both `kiln-fleet pre-commit-vein-gate` and `cargo-octet daemon`.
pub const MNEME_COMPILED_GUARDS_SCHEMA_V1: &str = "mneme-compiled-guards.v1";

/// Domain-separation prefix for deterministic [`ExecutableGuardRule::rule_blake3`] hashes.
pub const MNEME_GUARD_RULE_DOMAIN_V1: &str = "kiln.mneme_guard.rule.v1";

/// Domain-separation prefix for deterministic [`CompiledMnemeGuardPack::compiled_blake3`] hashes.
pub const MNEME_COMPILED_PACK_DOMAIN_V1: &str = "kiln.mneme_guard.pack.v1";

/// Default severity for compiled executable guard rules.
pub const DEFAULT_GUARD_SEVERITY: &str = "error";

fn default_guard_severity() -> String {
    DEFAULT_GUARD_SEVERITY.to_string()
}

/// Provenance of a recorded bug-immunity incident.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum IncidentOrigin {
    CiFailure,
    PrReview,
    ChaosControlCounterexample { seed: u64, invariant: String },
    CompilerLabDiff { seed: u64, backend: String },
    Manual,
}

impl IncidentOrigin {
    /// Canonical wire identifier for this incident origin kind.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::CiFailure => "ci_failure",
            Self::PrReview => "pr_review",
            Self::ChaosControlCounterexample { .. } => "chaos_control_counterexample",
            Self::CompilerLabDiff { .. } => "compiler_lab_diff",
            Self::Manual => "manual",
        }
    }
}

/// Typed executable guard predicate compiled from a Mneme playbook incident.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GuardRuleKind {
    ForbiddenCallPattern {
        match_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        scope_glob: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        replacement_hint: Option<String>,
    },
    KamaciteContractTightening {
        contract_name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_len: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        required_substring: Option<String>,
    },
    VeinWeakerDriftRule {
        canonical_fn: String,
        #[serde(default)]
        required_guard_tokens: Vec<String>,
    },
    OctetTier0Pattern {
        lint_id: String,
        match_pattern: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fix_replacement: Option<String>,
    },
}

impl GuardRuleKind {
    /// Flat wire kind name emitted in `mneme-compiled-guards.v1`.
    #[must_use]
    pub const fn kind_name(&self) -> &'static str {
        match self {
            Self::ForbiddenCallPattern { .. } => "forbidden_call_pattern",
            Self::KamaciteContractTightening { .. } => "kamacite_contract_tightening",
            Self::VeinWeakerDriftRule { .. } => "vein_weaker_drift_rule",
            Self::OctetTier0Pattern { .. } => "octet_tier0_pattern",
        }
    }

    /// Returns a normalized clone with trimmed non-empty strings and sorted/deduped token sets.
    #[must_use]
    pub fn normalized(&self) -> Self {
        match self {
            Self::ForbiddenCallPattern {
                match_pattern,
                scope_glob,
                replacement_hint,
            } => Self::ForbiddenCallPattern {
                match_pattern: match_pattern.trim().to_string(),
                scope_glob: normalize_opt_str(scope_glob.as_deref()),
                replacement_hint: normalize_opt_str(replacement_hint.as_deref()),
            },
            Self::KamaciteContractTightening {
                contract_name,
                min_len,
                max_len,
                required_substring,
            } => Self::KamaciteContractTightening {
                contract_name: contract_name.trim().to_string(),
                min_len: *min_len,
                max_len: *max_len,
                required_substring: normalize_opt_str(required_substring.as_deref()),
            },
            Self::VeinWeakerDriftRule {
                canonical_fn,
                required_guard_tokens,
            } => {
                let tokens: Vec<String> = required_guard_tokens
                    .iter()
                    .map(|tok| tok.trim())
                    .filter(|tok| !tok.is_empty())
                    .map(ToString::to_string)
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                Self::VeinWeakerDriftRule {
                    canonical_fn: canonical_fn.trim().to_string(),
                    required_guard_tokens: tokens,
                }
            }
            Self::OctetTier0Pattern {
                lint_id,
                match_pattern,
                fix_replacement,
            } => Self::OctetTier0Pattern {
                lint_id: lint_id.trim().to_string(),
                match_pattern: match_pattern.trim().to_string(),
                fix_replacement: normalize_opt_str(fix_replacement.as_deref()),
            },
        }
    }
}

/// Executable guard rule attached to a [`MnemePlaybookFailureEntry`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ExecutableGuardRule {
    pub rule_id: String,
    /// Deterministic lowercase 64-hex BLAKE3 over normalized rule fields.
    #[serde(default)]
    pub rule_blake3: String,
    pub kind: GuardRuleKind,
    /// `"error"` | `"warning"` (default `"error"`).
    #[serde(default = "default_guard_severity")]
    pub severity: String,
    pub rationale: String,
}

impl ExecutableGuardRule {
    /// Builds a normalized [`ExecutableGuardRule`] with a freshly computed
    /// deterministic lowercase 64-hex [`Self::rule_blake3`].
    #[must_use]
    pub fn new(
        rule_id: impl Into<String>,
        kind: GuardRuleKind,
        severity: impl Into<String>,
        rationale: impl Into<String>,
    ) -> Self {
        let rule_id = rule_id.into().trim().to_string();
        let kind = kind.normalized();
        let severity = normalize_severity(&severity.into());
        let rationale = rationale.into().trim().to_string();
        let rule_blake3 = compute_guard_rule_blake3(&rule_id, &kind, &severity, &rationale);
        Self {
            rule_id,
            rule_blake3,
            kind,
            severity,
            rationale,
        }
    }

    /// Returns a normalized copy with canonical `severity` and recomputed `rule_blake3`.
    #[must_use]
    pub fn normalized(&self) -> Self {
        Self::new(
            self.rule_id.as_str(),
            self.kind.clone(),
            self.severity.as_str(),
            self.rationale.as_str(),
        )
    }
}

/// Flat compiled rule entry in `mneme-compiled-guards.v1` consumable by both
/// `kiln-fleet pre-commit-vein-gate` and `cargo-octet daemon`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompiledGuardRule {
    pub rule_id: String,
    pub rule_blake3: String,
    pub kind: String,
    #[serde(default)]
    pub match_pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope_glob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_hint: Option<String>,
    #[serde(default = "default_guard_severity")]
    pub severity: String,
    #[serde(default)]
    pub rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_len: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_substring: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_fn: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub required_guard_tokens: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lint_id: Option<String>,
}

impl CompiledGuardRule {
    /// Compiles a normalized [`ExecutableGuardRule`] into its flat wire form.
    #[must_use]
    pub fn from_executable(rule: &ExecutableGuardRule) -> Self {
        let norm = rule.normalized();
        match norm.kind {
            GuardRuleKind::ForbiddenCallPattern {
                match_pattern,
                scope_glob,
                replacement_hint,
            } => Self {
                rule_id: norm.rule_id,
                rule_blake3: norm.rule_blake3,
                kind: "forbidden_call_pattern".to_string(),
                match_pattern,
                scope_glob,
                replacement_hint,
                severity: norm.severity,
                rationale: norm.rationale,
                contract_name: None,
                min_len: None,
                max_len: None,
                required_substring: None,
                canonical_fn: None,
                required_guard_tokens: Vec::new(),
                lint_id: None,
            },
            GuardRuleKind::KamaciteContractTightening {
                contract_name,
                min_len,
                max_len,
                required_substring,
            } => Self {
                rule_id: norm.rule_id,
                rule_blake3: norm.rule_blake3,
                kind: "kamacite_contract_tightening".to_string(),
                match_pattern: contract_name.clone(),
                scope_glob: Some("**/*.ncl".to_string()),
                replacement_hint: None,
                severity: norm.severity,
                rationale: norm.rationale,
                contract_name: Some(contract_name),
                min_len,
                max_len,
                required_substring,
                canonical_fn: None,
                required_guard_tokens: Vec::new(),
                lint_id: None,
            },
            GuardRuleKind::VeinWeakerDriftRule {
                canonical_fn,
                required_guard_tokens,
            } => Self {
                rule_id: norm.rule_id,
                rule_blake3: norm.rule_blake3,
                kind: "vein_weaker_drift_rule".to_string(),
                match_pattern: canonical_fn.clone(),
                scope_glob: Some("**/*.rs".to_string()),
                replacement_hint: None,
                severity: norm.severity,
                rationale: norm.rationale,
                contract_name: None,
                min_len: None,
                max_len: None,
                required_substring: None,
                canonical_fn: Some(canonical_fn),
                required_guard_tokens,
                lint_id: None,
            },
            GuardRuleKind::OctetTier0Pattern {
                lint_id,
                match_pattern,
                fix_replacement,
            } => Self {
                rule_id: norm.rule_id,
                rule_blake3: norm.rule_blake3,
                kind: "octet_tier0_pattern".to_string(),
                match_pattern,
                scope_glob: Some("**/*.rs".to_string()),
                replacement_hint: fix_replacement,
                severity: norm.severity,
                rationale: norm.rationale,
                contract_name: None,
                min_len: None,
                max_len: None,
                required_substring: None,
                canonical_fn: None,
                required_guard_tokens: Vec::new(),
                lint_id: Some(lint_id),
            },
        }
    }
}

/// Deterministic `mneme-compiled-guards.v1` compiled guard pack.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompiledMnemeGuardPack {
    pub schema: String,
    pub compiled_blake3: String,
    pub source_playbook_entries: usize,
    pub rules: Vec<CompiledGuardRule>,
}

/// Single violation emitted by [`evaluate_compiled_guards`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MnemeGuardViolation {
    pub rule_id: String,
    pub rule_blake3: String,
    pub kind: String,
    pub severity: String,
    pub file_path: String,
    pub line: usize,
    pub matched_pattern: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_hint: Option<String>,
    pub rationale: String,
}

impl MnemeGuardViolation {
    /// Returns `true` when this violation has blocking `"error"` severity.
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity.eq_ignore_ascii_case("error")
    }
}

/// Computes the deterministic lowercase 64-hex BLAKE3 digest for a normalized
/// [`ExecutableGuardRule`].
#[must_use]
pub fn compute_guard_rule_blake3(
    rule_id: &str,
    kind: &GuardRuleKind,
    severity: &str,
    rationale: &str,
) -> String {
    let norm_kind = kind.normalized();
    let norm_severity = normalize_severity(severity);
    let mut hasher = blake3::Hasher::new();
    hash_str(&mut hasher, MNEME_GUARD_RULE_DOMAIN_V1);
    hash_str(&mut hasher, rule_id.trim());
    hash_str(&mut hasher, &norm_severity);
    hash_str(&mut hasher, rationale.trim());
    hash_guard_rule_kind(&mut hasher, &norm_kind);
    hasher.finalize().to_hex().to_string()
}

/// Pure compiler turning a slice of [`MnemePlaybookFailureEntry`] records into a
/// deterministic, deduplicated [`CompiledMnemeGuardPack`] (`mneme-compiled-guards.v1`).
///
/// Auto-promotes structured legacy entries (entries without an explicit
/// `executable_guard`) via [`synthesize_legacy_guard_rule`] as non-blocking
/// `"warning"` rules while preserving explicit guards and their declared severities.
/// Rules are normalized, deduplicated by `rule_blake3`, and sorted deterministically
/// by `(rule_id, rule_blake3)`.
#[must_use]
pub fn compile_mneme_guards(
    playbook_store: &[MnemePlaybookFailureEntry],
) -> CompiledMnemeGuardPack {
    compile_mneme_guards_with_options(playbook_store, true)
}

/// Pure compiler turning a slice of [`MnemePlaybookFailureEntry`] records into a
/// deterministic, deduplicated [`CompiledMnemeGuardPack`] (`mneme-compiled-guards.v1`),
/// with explicit control over whether structured legacy entries without an
/// `executable_guard` are auto-promoted via [`synthesize_legacy_guard_rule`].
///
/// Rules are normalized, deduplicated by `rule_blake3`, and sorted deterministically
/// by `(rule_id, rule_blake3)`.
#[must_use]
pub fn compile_mneme_guards_with_options(
    playbook_store: &[MnemePlaybookFailureEntry],
    promote_legacy: bool,
) -> CompiledMnemeGuardPack {
    let mut by_blake3: BTreeMap<String, CompiledGuardRule> = BTreeMap::new();
    for entry in playbook_store {
        let compiled_opt = match entry.executable_guard {
            Some(ref guard) => Some(CompiledGuardRule::from_executable(guard)),
            None if promote_legacy => synthesize_legacy_guard_rule(entry)
                .map(|synthesized| CompiledGuardRule::from_executable(&synthesized)),
            None => None,
        };
        if let Some(compiled) = compiled_opt {
            if compiled.rule_id.is_empty() {
                continue;
            }
            by_blake3
                .entry(compiled.rule_blake3.clone())
                .or_insert(compiled);
        }
    }

    let mut rules: Vec<CompiledGuardRule> = by_blake3.into_values().collect();
    rules.sort_by(|left, right| {
        (left.rule_id.as_str(), left.rule_blake3.as_str())
            .cmp(&(right.rule_id.as_str(), right.rule_blake3.as_str()))
    });

    let compiled_blake3 = compute_compiled_pack_blake3(&rules);
    CompiledMnemeGuardPack {
        schema: MNEME_COMPILED_GUARDS_SCHEMA_V1.to_string(),
        compiled_blake3,
        source_playbook_entries: playbook_store.len(),
        rules,
    }
}

/// Minimum character length for a standalone concrete identifier/pattern
/// auto-promoted from a legacy [`MnemePlaybookFailureEntry`].
const MIN_LEGACY_SYMBOL_LEN: usize = 6;

/// Maximum character length for an auto-promoted legacy symbol/pattern.
const MAX_LEGACY_SYMBOL_LEN: usize = 128;

/// Maximum character length for the slug suffix in `legacy.<category>.<slug>`.
const MAX_LEGACY_RULE_SLUG_LEN: usize = 64;

const GENERIC_LEGACY_IDENTIFIERS: &[&str] = &[
    "anonymous",
    "unknown",
    "default",
    "string",
    "option",
    "result",
    "vector",
    "object",
    "struct",
    "method",
    "function",
    "module",
    "origin",
    "master",
    "branch",
    "commit",
    "source",
    "target",
    "config",
    "policy",
    "legacy",
    "witness",
    "report",
    "status",
    "failed",
    "errors",
    "warning",
    "critical",
    "placeholder",
];

const EXCLUDED_LEGACY_RULES: &[&str] = &[
    "vein.drift_scan_command_failed",
    "vein.missing_drift_report",
    "vein.invalid_config",
    "vein.input_limit_exceeded",
    "vein.invalid_changed_path",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LegacyGuardCategory {
    SemanticDrift,
    Octet,
    Kamacite,
}

struct DomainBoundaryDriftSpec<'a> {
    symbol: &'a str,
    leaf: &'a str,
    raw_type: &'a str,
    target_type: Option<&'a str>,
    use_import: Option<&'a str>,
}

/// Pure, deterministic synthesizer that promotes high-signal legacy
/// [`MnemePlaybookFailureEntry`] records (without an explicit `executable_guard`)
/// into non-blocking `"warning"` [`ExecutableGuardRule`]s.
///
/// Returns `None` when:
/// - `entry.executable_guard` is already present (explicit guards are never overwritten),
/// - the entry references `<anonymous>` / `<unknown>` or carries a single-character
///   witness (such as `_` or `E`),
/// - the entry represents a command/infrastructure failure (`vein.drift_scan_command_failed`,
///   `vein.missing_drift_report`, etc.) rather than a concrete code symbol/pattern, or
/// - no concrete, high-signal, non-generic identifier or code pattern (`>= 6` chars)
///   can be extracted.
#[must_use]
pub fn synthesize_legacy_guard_rule(
    entry: &MnemePlaybookFailureEntry,
) -> Option<ExecutableGuardRule> {
    if entry.executable_guard.is_some() {
        return None;
    }
    if contains_anonymous_placeholder(&entry.title)
        || contains_anonymous_placeholder(&entry.summary)
    {
        return None;
    }
    if let Some(ref witness) = entry.failing_input_witness {
        let trimmed = witness.trim();
        if !trimmed.is_empty() && trimmed.len() <= 1 {
            return None;
        }
    }

    let category_lower = entry.category.trim().to_ascii_lowercase();
    let rule_lower = entry.rule.trim().to_ascii_lowercase();
    if EXCLUDED_LEGACY_RULES.iter().any(|rule| *rule == rule_lower) {
        return None;
    }

    let legacy_category = classify_legacy_category(&category_lower, &rule_lower)?;
    let real_files: Vec<&str> = entry
        .affected_files
        .iter()
        .map(|path| normalize_rel_path(path))
        .filter(|path| !path.is_empty() && !path.starts_with('<') && !path.contains(".."))
        .collect();

    let cat_slug = sanitize_legacy_slug(&category_lower);

    match legacy_category {
        LegacyGuardCategory::SemanticDrift => {
            if let Some(spec) = entry
                .failing_input_witness
                .as_deref()
                .and_then(|witness| parse_domain_boundary_drift_witness(witness, &entry.title))
                .or_else(|| parse_domain_boundary_drift_witness(&entry.summary, &entry.title))
            {
                let match_pattern = format!("{}: {}", spec.leaf, spec.raw_type);
                let scope_glob = infer_legacy_scope_glob(&real_files, false);
                let replacement_hint = match (spec.target_type, spec.use_import) {
                    (Some(target), Some(use_stmt)) => {
                        Some(format!("{}: {target} ({use_stmt})", spec.leaf))
                    }
                    (Some(target), None) => Some(format!("{}: {target}", spec.leaf)),
                    (None, _) => normalize_opt_str(Some(entry.remediation.as_str())),
                };
                let sym_slug = sanitize_legacy_slug(spec.symbol);
                let rule_id = format!("legacy.{cat_slug}.{sym_slug}");
                let rationale = match spec.target_type {
                    Some(target) => format!(
                        "Auto-promoted legacy {cat_slug} guard for `{}`: avoid raw `{}` on domain boundary (prefer `{target}`)",
                        spec.symbol, spec.raw_type
                    ),
                    None => format!(
                        "Auto-promoted legacy {cat_slug} guard for `{}`: avoid raw `{}` on domain boundary",
                        spec.symbol, spec.raw_type
                    ),
                };
                return Some(ExecutableGuardRule::new(
                    rule_id,
                    GuardRuleKind::ForbiddenCallPattern {
                        match_pattern,
                        scope_glob,
                        replacement_hint,
                    },
                    "warning",
                    rationale,
                ));
            }

            let symbol = extract_concrete_symbol(&entry.title)
                .or_else(|| extract_concrete_symbol(&entry.summary))?;
            let scope_glob = infer_legacy_scope_glob(&real_files, false);
            let replacement_hint = normalize_opt_str(Some(entry.remediation.as_str()));
            let sym_slug = sanitize_legacy_slug(symbol);
            let rule_id = format!("legacy.{cat_slug}.{sym_slug}");
            let rationale = build_legacy_rationale(&cat_slug, symbol, entry);
            Some(ExecutableGuardRule::new(
                rule_id,
                GuardRuleKind::ForbiddenCallPattern {
                    match_pattern: symbol.to_string(),
                    scope_glob,
                    replacement_hint,
                },
                "warning",
                rationale,
            ))
        }
        LegacyGuardCategory::Octet => {
            let pattern = extract_concrete_pattern_from_entry(entry)?;
            if real_files.is_empty() && !is_high_signal_pattern(pattern) {
                return None;
            }
            let scope_glob = infer_legacy_scope_glob(&real_files, false);
            let replacement_hint = normalize_opt_str(Some(entry.remediation.as_str()));
            let sym_slug = sanitize_legacy_slug(pattern);
            let rule_id = format!("legacy.octet.{sym_slug}");
            let rationale = build_legacy_rationale("octet", pattern, entry);
            Some(ExecutableGuardRule::new(
                rule_id,
                GuardRuleKind::ForbiddenCallPattern {
                    match_pattern: pattern.to_string(),
                    scope_glob,
                    replacement_hint,
                },
                "warning",
                rationale,
            ))
        }
        LegacyGuardCategory::Kamacite => {
            let pattern = extract_concrete_pattern_from_entry(entry)?;
            if real_files.is_empty() && !is_high_signal_pattern(pattern) {
                return None;
            }
            let prefer_nickel = real_files.iter().any(|path| has_ascii_ext(path, ".ncl"))
                || entry.title.to_ascii_lowercase().contains("nickel")
                || entry.summary.to_ascii_lowercase().contains(".ncl")
                || entry
                    .tags
                    .iter()
                    .any(|tag| tag.eq_ignore_ascii_case("nickel"));
            let scope_glob = infer_legacy_scope_glob(&real_files, prefer_nickel);
            let replacement_hint = normalize_opt_str(Some(entry.remediation.as_str()));
            let sym_slug = sanitize_legacy_slug(pattern);
            let rule_id = format!("legacy.kamacite.{sym_slug}");
            let rationale = build_legacy_rationale("kamacite", pattern, entry);
            Some(ExecutableGuardRule::new(
                rule_id,
                GuardRuleKind::ForbiddenCallPattern {
                    match_pattern: pattern.to_string(),
                    scope_glob,
                    replacement_hint,
                },
                "warning",
                rationale,
            ))
        }
    }
}

fn contains_anonymous_placeholder(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("<anonymous>") || lower.contains("<unknown>") || lower.contains("<none>")
}

fn classify_legacy_category(category_lower: &str, rule_lower: &str) -> Option<LegacyGuardCategory> {
    if category_lower == "semantic_drift" || category_lower == "weaker_drift" {
        if rule_lower.contains("failed")
            || rule_lower.contains("missing_")
            || rule_lower.contains("invalid_")
        {
            return None;
        }
        return Some(LegacyGuardCategory::SemanticDrift);
    }
    if category_lower == "octet"
        || rule_lower.starts_with("octet.")
        || rule_lower.starts_with("octet::")
    {
        return Some(LegacyGuardCategory::Octet);
    }
    if category_lower == "kamacite" || rule_lower.starts_with("kamacite.") {
        return Some(LegacyGuardCategory::Kamacite);
    }
    None
}

fn parse_domain_boundary_drift_witness<'a>(
    witness: &'a str,
    title: &'a str,
) -> Option<DomainBoundaryDriftSpec<'a>> {
    const RAW_TYPE_MARKER: &str = "uses raw string type `";
    const BOUNDARY_PARSE_MARKER: &str = "parse at the boundary using `";
    const USE_STMT_MARKER: &str = "`use ";

    let marker_idx = witness.find(RAW_TYPE_MARKER)?;
    let after_marker = witness.get(marker_idx.saturating_add(RAW_TYPE_MARKER.len())..)?;
    let raw_type_end = after_marker.find('`')?;
    let raw_type = after_marker.get(..raw_type_end)?.trim();
    if raw_type.is_empty()
        || raw_type.len() > 48
        || raw_type
            .bytes()
            .any(|b| b == b'\n' || b == b'\r' || b.is_ascii_control())
    {
        return None;
    }

    let before_marker = witness.get(..marker_idx)?;
    let symbol = extract_last_backticked(before_marker)
        .filter(|candidate| is_high_signal_symbol(candidate))
        .or_else(|| extract_concrete_symbol(title))?;

    let leaf = symbol.rsplit("::").next().unwrap_or(symbol);
    if leaf.len() < 3 || !is_valid_rust_ident(leaf) || leaf == "_" {
        return None;
    }

    let rest = after_marker
        .get(raw_type_end.saturating_add(1)..)
        .unwrap_or("");
    let target_type = rest.find(BOUNDARY_PARSE_MARKER).and_then(|idx| {
        let tail = rest.get(idx.saturating_add(BOUNDARY_PARSE_MARKER.len())..)?;
        let end = tail.find('`')?;
        let candidate = tail.get(..end)?.trim();
        (!candidate.is_empty() && candidate.len() <= 64).then_some(candidate)
    });
    let use_import = rest.find(USE_STMT_MARKER).and_then(|idx| {
        let tail = rest.get(idx.saturating_add(1)..)?;
        let end = tail.find('`')?;
        let candidate = tail.get(..end)?.trim();
        (candidate.starts_with("use ") && candidate.len() <= 128).then_some(candidate)
    });

    Some(DomainBoundaryDriftSpec {
        symbol,
        leaf,
        raw_type,
        target_type,
        use_import,
    })
}

fn extract_last_backticked(text: &str) -> Option<&str> {
    let mut last: Option<&str> = None;
    let bytes = text.as_bytes();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes.get(idx).copied() == Some(b'`') {
            let start = idx.saturating_add(1);
            let mut end = start;
            while end < bytes.len() && bytes.get(end).copied() != Some(b'`') {
                if bytes.get(end).copied() == Some(b'\n') {
                    break;
                }
                end = end.saturating_add(1);
            }
            if bytes.get(end).copied() == Some(b'`') {
                if let Some(slice) = text.get(start..end) {
                    last = Some(slice.trim());
                }
                idx = end.saturating_add(1);
                continue;
            }
        }
        idx = idx.saturating_add(1);
    }
    last
}

fn extract_quoted_candidates(text: &str) -> Vec<&str> {
    let bytes = text.as_bytes();
    let mut candidates = Vec::new();
    let mut idx = 0usize;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if b == b'`' {
            let start = idx.saturating_add(1);
            let mut end = start;
            while end < bytes.len()
                && bytes.get(end).copied() != Some(b'`')
                && bytes.get(end).copied() != Some(b'\n')
            {
                end = end.saturating_add(1);
            }
            if bytes.get(end).copied() == Some(b'`') {
                if let Some(slice) = text.get(start..end) {
                    let trimmed = slice.trim();
                    if !trimmed.is_empty() {
                        candidates.push(trimmed);
                    }
                }
                idx = end.saturating_add(1);
                continue;
            }
        } else if b == b'\'' {
            let prev_allows_quote = idx == 0
                || bytes
                    .get(idx.saturating_sub(1))
                    .is_some_and(|prev| !prev.is_ascii_alphanumeric() && *prev != b'_');
            if prev_allows_quote {
                let start = idx.saturating_add(1);
                let mut end = start;
                while end < bytes.len()
                    && bytes.get(end).copied() != Some(b'\'')
                    && bytes.get(end).copied() != Some(b'\n')
                {
                    end = end.saturating_add(1);
                }
                if bytes.get(end).copied() == Some(b'\'') {
                    if let Some(slice) = text.get(start..end) {
                        let trimmed = slice.trim();
                        if !trimmed.is_empty() {
                            candidates.push(trimmed);
                        }
                    }
                    idx = end.saturating_add(1);
                    continue;
                }
            }
        }
        idx = idx.saturating_add(1);
    }

    candidates
}

fn extract_concrete_symbol(text: &str) -> Option<&str> {
    extract_quoted_candidates(text)
        .into_iter()
        .find(|candidate| is_high_signal_symbol(candidate))
}

fn extract_concrete_pattern_from_entry(entry: &MnemePlaybookFailureEntry) -> Option<&str> {
    if let Some(ref witness) = entry.failing_input_witness {
        if let Some(quoted) = extract_quoted_candidates(witness)
            .into_iter()
            .find(|candidate| is_high_signal_pattern(candidate))
        {
            return Some(quoted);
        }
        let trimmed = witness.trim();
        if is_high_signal_pattern(trimmed) {
            return Some(trimmed);
        }
    }
    if let Some(quoted) = extract_quoted_candidates(&entry.title)
        .into_iter()
        .find(|candidate| is_high_signal_pattern(candidate))
    {
        return Some(quoted);
    }
    extract_quoted_candidates(&entry.summary)
        .into_iter()
        .find(|candidate| is_high_signal_pattern(candidate))
}

fn is_valid_rust_ident(ident: &str) -> bool {
    let mut bytes = ident.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == b'_') {
        return false;
    }
    bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn is_high_signal_symbol(raw: &str) -> bool {
    let candidate = raw.trim();
    if candidate.len() < MIN_LEGACY_SYMBOL_LEN || candidate.len() > MAX_LEGACY_SYMBOL_LEN {
        return false;
    }
    if candidate.contains('<')
        || candidate.contains('>')
        || candidate.contains('/')
        || candidate.contains('\\')
        || candidate
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return false;
    }
    if candidate.starts_with(':')
        || candidate.ends_with(':')
        || candidate.starts_with('.')
        || candidate.ends_with('.')
    {
        return false;
    }

    if candidate.contains("::") {
        let mut segment_count = 0usize;
        let mut has_substantial_segment = false;
        for segment in candidate.split("::") {
            if !is_valid_rust_ident(segment) || segment == "_" {
                return false;
            }
            if segment.len() >= 4 {
                has_substantial_segment = true;
            }
            segment_count = segment_count.saturating_add(1);
        }
        return segment_count >= 2 && has_substantial_segment;
    }

    if !is_valid_rust_ident(candidate) || candidate.starts_with('_') {
        return false;
    }
    let lower = candidate.to_ascii_lowercase();
    if GENERIC_LEGACY_IDENTIFIERS
        .iter()
        .any(|generic| *generic == lower)
    {
        return false;
    }
    let has_underscore = candidate.contains('_');
    let has_upper = candidate.bytes().any(|b| b.is_ascii_uppercase());
    let has_lower = candidate.bytes().any(|b| b.is_ascii_lowercase());
    has_underscore || (has_upper && has_lower)
}

fn is_high_signal_pattern(raw: &str) -> bool {
    let candidate = raw.trim();
    if is_high_signal_symbol(candidate) {
        return true;
    }
    if candidate.len() < MIN_LEGACY_SYMBOL_LEN || candidate.len() > MAX_LEGACY_SYMBOL_LEN {
        return false;
    }
    if candidate.contains('<')
        || candidate.contains('>')
        || candidate.contains('/')
        || candidate.contains('\\')
        || candidate
            .bytes()
            .any(|b| b == b'\n' || b == b'\r' || b.is_ascii_control())
    {
        return false;
    }
    if has_ascii_ext(candidate, ".rs")
        || has_ascii_ext(candidate, ".ncl")
        || has_ascii_ext(candidate, ".toml")
        || has_ascii_ext(candidate, ".json")
        || has_ascii_ext(candidate, ".lean")
        || has_ascii_ext(candidate, ".nix")
        || has_ascii_ext(candidate, ".md")
    {
        return false;
    }
    let space_count = candidate.bytes().filter(|b| *b == b' ').count();
    if space_count > 1 {
        return false;
    }
    let alpha_count = candidate.bytes().filter(u8::is_ascii_alphabetic).count();
    let has_code_punct = candidate.contains("::")
        || candidate.contains('.')
        || candidate.contains('(')
        || candidate.contains('!')
        || candidate.contains(": ");
    alpha_count >= 4 && has_code_punct
}

fn infer_legacy_scope_glob(real_files: &[&str], prefer_nickel: bool) -> Option<String> {
    if let [single] = real_files {
        return Some((*single).to_string());
    }
    if !real_files.is_empty() {
        if real_files.iter().all(|path| has_ascii_ext(path, ".ncl")) {
            return Some("**/*.ncl".to_string());
        }
        if real_files.iter().all(|path| has_ascii_ext(path, ".rs")) {
            return Some("**/*.rs".to_string());
        }
    }
    if prefer_nickel {
        Some("**/*.ncl".to_string())
    } else {
        Some("**/*.rs".to_string())
    }
}

fn build_legacy_rationale(
    cat_slug: &str,
    symbol_or_pattern: &str,
    entry: &MnemePlaybookFailureEntry,
) -> String {
    let title = entry.title.trim();
    if title.is_empty() {
        format!("Auto-promoted legacy {cat_slug} guard for `{symbol_or_pattern}`")
    } else {
        format!("Auto-promoted legacy {cat_slug} guard for `{symbol_or_pattern}`: {title}")
    }
}

fn sanitize_legacy_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
        if out.len() >= MAX_LEGACY_RULE_SLUG_LEN {
            break;
        }
    }
    let trimmed = out.trim_end_matches('_');
    if trimmed.is_empty() {
        "entry".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Pure `<5ms` evaluator enforcing a [`CompiledMnemeGuardPack`] over changed
/// `(file_path, source_content)` pairs.
#[must_use]
pub fn evaluate_compiled_guards(
    pack: &CompiledMnemeGuardPack,
    changed_files: &[(String, String)],
) -> Vec<MnemeGuardViolation> {
    if pack.rules.is_empty() || changed_files.is_empty() {
        return Vec::new();
    }

    let mut violations = Vec::new();
    let mut seen: BTreeSet<(String, usize, String, String)> = BTreeSet::new();

    for (raw_path, source) in changed_files {
        let file_path = normalize_rel_path(raw_path);
        if file_path.is_empty() {
            continue;
        }
        let is_rs = has_ascii_ext(file_path, ".rs");
        let is_ncl = has_ascii_ext(file_path, ".ncl");

        // Lazy per-file sanitized views so we only sanitize once per file if needed.
        let mut rust_sanitized_no_tests: Option<String> = None;
        let mut rust_sanitized_with_tests: Option<String> = None;
        let mut nickel_sanitized: Option<String> = None;

        for rule in &pack.rules {
            if let Some(ref glob) = rule.scope_glob
                && !matches_scope_glob(file_path, glob)
            {
                continue;
            }

            match rule.kind.as_str() {
                "forbidden_call_pattern" | "octet_tier0_pattern" => {
                    if rule.kind == "octet_tier0_pattern" && rule.scope_glob.is_none() && !is_rs {
                        continue;
                    }
                    if rule.match_pattern.is_empty() {
                        continue;
                    }
                    let scan_text: &str = if is_rs {
                        let keep_tests = rule
                            .scope_glob
                            .as_deref()
                            .is_some_and(|glob| glob.contains("test"));
                        if keep_tests {
                            rust_sanitized_with_tests
                                .get_or_insert_with(|| sanitize_rust_source(source, false))
                                .as_str()
                        } else {
                            rust_sanitized_no_tests
                                .get_or_insert_with(|| sanitize_rust_source(source, true))
                                .as_str()
                        }
                    } else if is_ncl {
                        nickel_sanitized
                            .get_or_insert_with(|| sanitize_nickel_source(source))
                            .as_str()
                    } else {
                        source.as_str()
                    };

                    for (idx, line) in scan_text.lines().enumerate() {
                        if line.contains(rule.match_pattern.as_str()) {
                            let line_no = idx.saturating_add(1);
                            push_unique_violation(
                                &mut violations,
                                &mut seen,
                                MnemeGuardViolation {
                                    rule_id: rule.rule_id.clone(),
                                    rule_blake3: rule.rule_blake3.clone(),
                                    kind: rule.kind.clone(),
                                    severity: normalize_severity(&rule.severity),
                                    file_path: file_path.to_string(),
                                    line: line_no,
                                    matched_pattern: rule.match_pattern.clone(),
                                    replacement_hint: rule.replacement_hint.clone(),
                                    rationale: rule.rationale.clone(),
                                },
                            );
                        }
                    }
                }
                "vein_weaker_drift_rule" => {
                    if !is_rs {
                        continue;
                    }
                    let canonical_fn = rule
                        .canonical_fn
                        .as_deref()
                        .unwrap_or(rule.match_pattern.as_str());
                    if canonical_fn.is_empty() || rule.required_guard_tokens.is_empty() {
                        continue;
                    }
                    let sanitized = rust_sanitized_no_tests
                        .get_or_insert_with(|| sanitize_rust_source(source, true))
                        .as_str();
                    for (line_no, body_text) in find_rust_fn_bodies(sanitized, canonical_fn) {
                        let missing: Vec<&str> = rule
                            .required_guard_tokens
                            .iter()
                            .map(String::as_str)
                            .filter(|token| !token.is_empty() && !body_text.contains(*token))
                            .collect();
                        if !missing.is_empty() {
                            let missing_joined = missing.join(", ");
                            let hint = rule.replacement_hint.clone().or_else(|| {
                                Some(format!(
                                    "Ensure `{canonical_fn}` includes required guard token(s): {missing_joined}"
                                ))
                            });
                            push_unique_violation(
                                &mut violations,
                                &mut seen,
                                MnemeGuardViolation {
                                    rule_id: rule.rule_id.clone(),
                                    rule_blake3: rule.rule_blake3.clone(),
                                    kind: rule.kind.clone(),
                                    severity: normalize_severity(&rule.severity),
                                    file_path: file_path.to_string(),
                                    line: line_no,
                                    matched_pattern: format!(
                                        "fn {canonical_fn} missing guard token(s): {missing_joined}"
                                    ),
                                    replacement_hint: hint,
                                    rationale: rule.rationale.clone(),
                                },
                            );
                        }
                    }
                }
                "kamacite_contract_tightening" => {
                    if !is_ncl {
                        continue;
                    }
                    let contract_name = rule
                        .contract_name
                        .as_deref()
                        .unwrap_or(rule.match_pattern.as_str());
                    if contract_name.is_empty() {
                        continue;
                    }
                    let sanitized = nickel_sanitized
                        .get_or_insert_with(|| sanitize_nickel_source(source))
                        .as_str();
                    for (line_no, block) in find_nickel_contract_blocks(sanitized, contract_name) {
                        let failures = evaluate_nickel_contract_constraints(
                            contract_name,
                            &block,
                            rule.min_len,
                            rule.max_len,
                            rule.required_substring.as_deref(),
                        );
                        if !failures.is_empty() {
                            let failure_summary = failures.join("; ");
                            let hint = rule.replacement_hint.clone().or_else(|| {
                                Some(format!(
                                    "Tighten Nickel contract `{contract_name}`: {failure_summary}"
                                ))
                            });
                            push_unique_violation(
                                &mut violations,
                                &mut seen,
                                MnemeGuardViolation {
                                    rule_id: rule.rule_id.clone(),
                                    rule_blake3: rule.rule_blake3.clone(),
                                    kind: rule.kind.clone(),
                                    severity: normalize_severity(&rule.severity),
                                    file_path: file_path.to_string(),
                                    line: line_no,
                                    matched_pattern: failure_summary,
                                    replacement_hint: hint,
                                    rationale: rule.rationale.clone(),
                                },
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    }

    violations.sort_by(|left, right| {
        (
            left.file_path.as_str(),
            left.line,
            left.rule_id.as_str(),
            left.rule_blake3.as_str(),
        )
            .cmp(&(
                right.file_path.as_str(),
                right.line,
                right.rule_id.as_str(),
                right.rule_blake3.as_str(),
            ))
    });
    violations
}

/// Parameters for manually recording a bug-immunity incident entry.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ManualIncidentSpec<'a> {
    pub rule_id: &'a str,
    pub match_pattern: &'a str,
    pub rationale: &'a str,
    pub scope_glob: Option<&'a str>,
    pub replacement_hint: Option<&'a str>,
    pub seed: Option<u64>,
    pub severity: Option<&'a str>,
}

/// Pure builder converting manual CLI incident flags into a ready-to-compile
/// [`MnemePlaybookFailureEntry`] with an attached [`ExecutableGuardRule`].
pub fn build_manual_incident_entry(
    spec: &ManualIncidentSpec<'_>,
) -> Result<MnemePlaybookFailureEntry, String> {
    let rule_id = spec.rule_id.trim();
    if rule_id.is_empty() {
        return Err("incident rule_id must be non-empty".to_string());
    }
    let pattern = spec.match_pattern.trim();
    if pattern.is_empty() {
        return Err("incident match_pattern must be non-empty".to_string());
    }
    let rationale = spec.rationale.trim();
    if rationale.is_empty() {
        return Err("incident rationale must be non-empty".to_string());
    }

    let severity_str = normalize_severity(spec.severity.unwrap_or(DEFAULT_GUARD_SEVERITY));
    let scope_glob = normalize_opt_str(spec.scope_glob);
    let replacement_hint = normalize_opt_str(spec.replacement_hint);

    let guard = ExecutableGuardRule::new(
        rule_id,
        GuardRuleKind::ForbiddenCallPattern {
            match_pattern: pattern.to_string(),
            scope_glob: scope_glob.clone(),
            replacement_hint: replacement_hint.clone(),
        },
        severity_str.as_str(),
        rationale,
    );

    let origin = match spec.seed {
        Some(seed) => IncidentOrigin::ChaosControlCounterexample {
            seed,
            invariant: rule_id.to_string(),
        },
        None => IncidentOrigin::Manual,
    };

    let remediation = match replacement_hint.as_deref() {
        Some(hint) => format!("Replace `{pattern}` with `{hint}` ({rationale})."),
        None => format!("Remove forbidden pattern `{pattern}` ({rationale})."),
    };

    let mut extra_tags = vec!["bug-immunity", "executable-guard"];
    if spec.seed.is_some() {
        extra_tags.push("chaoscontrol");
    } else {
        extra_tags.push("manual");
    }

    Ok(assemble_incident_playbook_entry(IncidentEntryAssembly {
        rule: format!("mneme.guard.{rule_id}"),
        category: "bug_immunity".to_string(),
        severity: guard_severity_to_playbook(&severity_str),
        title: format!("Forbidden pattern `{pattern}` ({rule_id})"),
        summary: rationale.to_string(),
        remediation,
        affected_files: Vec::new(),
        failing_input_witness: spec.seed.map(|seed| format!("seed={seed}")),
        receipt_digest: Some(guard.rule_blake3.clone()),
        extra_tags,
        executable_guard: guard,
        incident_origin: origin,
    }))
}

/// Pure incident-to-guard synthesizer parsing a `chaoscontrol` or `compiler-lab`
/// counterexample failure JSON report into a ready-to-compile [`MnemePlaybookFailureEntry`].
///
/// Accepts `seed`, `invariant` / `pattern`, `offending_symbol` / `match_pattern`,
/// `replacement_hint` / `fix_replacement`, optional `backend` (for `compiler-lab`),
/// optional `rule_id`, `scope_glob` / `scope`, `rationale`, `severity`,
/// `file_path` / `affected_files`, `witness` / `counterexample`, and optional
/// structured kind fields (`kind`, `lint_id`, `canonical_fn`,
/// `required_guard_tokens`, `contract_name`, `min_len`, `max_len`,
/// `required_substring`).
pub fn incident_from_chaoscontrol_report(
    report_json: &str,
) -> Result<MnemePlaybookFailureEntry, String> {
    let value: serde_json::Value = serde_json::from_str(report_json)
        .map_err(|err| format!("invalid chaoscontrol/compiler-lab report JSON: {err}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "incident report JSON must be a JSON object".to_string())?;

    let nested = root
        .get("counterexample")
        .and_then(serde_json::Value::as_object)
        .or_else(|| root.get("failure").and_then(serde_json::Value::as_object));

    let seed = extract_u64(root, nested, "seed")
        .ok_or_else(|| "incident report missing required integer `seed`".to_string())?;

    let backend = extract_non_empty_str(root, nested, "backend");
    let invariant = extract_non_empty_str(root, nested, "invariant")
        .or_else(|| extract_non_empty_str(root, nested, "pattern"))
        .or_else(|| extract_non_empty_str(root, nested, "offending_symbol"))
        .ok_or_else(|| {
            "incident report missing required `invariant` or `pattern` field".to_string()
        })?;

    let offending_symbol = extract_non_empty_str(root, nested, "offending_symbol");
    let match_pattern = extract_non_empty_str(root, nested, "match_pattern")
        .or_else(|| offending_symbol.clone())
        .or_else(|| extract_non_empty_str(root, nested, "pattern"))
        .or_else(|| extract_non_empty_str(root, nested, "contract_name"))
        .or_else(|| extract_non_empty_str(root, nested, "canonical_fn"))
        .ok_or_else(|| {
            "incident report missing required `match_pattern`, `offending_symbol`, `pattern`, `contract_name`, or `canonical_fn`"
                .to_string()
        })?;

    let scope_glob = extract_non_empty_str(root, nested, "scope_glob")
        .or_else(|| extract_non_empty_str(root, nested, "scope"));
    let replacement_hint = extract_non_empty_str(root, nested, "replacement_hint")
        .or_else(|| extract_non_empty_str(root, nested, "fix_replacement"))
        .or_else(|| extract_non_empty_str(root, nested, "remediation"));
    let severity_str = normalize_severity(
        extract_non_empty_str(root, nested, "severity")
            .as_deref()
            .unwrap_or(DEFAULT_GUARD_SEVERITY),
    );

    let origin = if let Some(ref backend_name) = backend {
        IncidentOrigin::CompilerLabDiff {
            seed,
            backend: backend_name.clone(),
        }
    } else {
        IncidentOrigin::ChaosControlCounterexample {
            seed,
            invariant: invariant.clone(),
        }
    };

    let origin_prefix = match &origin {
        IncidentOrigin::CompilerLabDiff { .. } => "compiler_lab",
        IncidentOrigin::ChaosControlCounterexample { .. } => "chaoscontrol",
        IncidentOrigin::CiFailure => "ci_failure",
        IncidentOrigin::PrReview => "pr_review",
        IncidentOrigin::Manual => "manual",
    };

    let rule_id = extract_non_empty_str(root, nested, "rule_id").unwrap_or_else(|| {
        let slug = sanitize_rule_slug(&invariant);
        format!("{origin_prefix}.{slug}.seed_{seed}")
    });

    let rationale = extract_non_empty_str(root, nested, "rationale").unwrap_or_else(|| {
        match &origin {
            IncidentOrigin::CompilerLabDiff { backend, .. } => format!(
                "compiler-lab differential mismatch on backend `{backend}` (seed={seed}, invariant=`{invariant}`) triggered by `{match_pattern}`"
            ),
            IncidentOrigin::ChaosControlCounterexample { .. } => format!(
                "chaoscontrol counterexample (seed={seed}, invariant=`{invariant}`) triggered by `{match_pattern}`"
            ),
            IncidentOrigin::CiFailure | IncidentOrigin::PrReview | IncidentOrigin::Manual => {
                format!("incident (seed={seed}, invariant=`{invariant}`) triggered by `{match_pattern}`")
            }
        }
    });

    let kind_name = extract_non_empty_str(root, nested, "kind")
        .unwrap_or_else(|| "forbidden_call_pattern".to_string());
    let guard_kind = match kind_name.as_str() {
        "forbidden_call_pattern" => GuardRuleKind::ForbiddenCallPattern {
            match_pattern: match_pattern.clone(),
            scope_glob: scope_glob.clone(),
            replacement_hint: replacement_hint.clone(),
        },
        "octet_tier0_pattern" => GuardRuleKind::OctetTier0Pattern {
            lint_id: extract_non_empty_str(root, nested, "lint_id")
                .unwrap_or_else(|| rule_id.clone()),
            match_pattern: match_pattern.clone(),
            fix_replacement: replacement_hint.clone(),
        },
        "vein_weaker_drift_rule" => {
            let canonical_fn = extract_non_empty_str(root, nested, "canonical_fn")
                .unwrap_or_else(|| match_pattern.clone());
            let required_guard_tokens = extract_string_array(root, nested, "required_guard_tokens");
            GuardRuleKind::VeinWeakerDriftRule {
                canonical_fn,
                required_guard_tokens,
            }
        }
        "kamacite_contract_tightening" => {
            let contract_name = extract_non_empty_str(root, nested, "contract_name")
                .unwrap_or_else(|| match_pattern.clone());
            let min_len = extract_usize(root, nested, "min_len");
            let max_len = extract_usize(root, nested, "max_len");
            let required_substring = extract_non_empty_str(root, nested, "required_substring");
            GuardRuleKind::KamaciteContractTightening {
                contract_name,
                min_len,
                max_len,
                required_substring,
            }
        }
        other => {
            return Err(format!(
                "unsupported guard rule kind `{other}` in incident report"
            ));
        }
    };

    let guard = ExecutableGuardRule::new(
        rule_id.as_str(),
        guard_kind,
        severity_str.as_str(),
        rationale.as_str(),
    );

    let mut affected_files = extract_string_array(root, nested, "affected_files");
    if let Some(single_file) = extract_non_empty_str(root, nested, "file_path")
        .or_else(|| extract_non_empty_str(root, nested, "affected_file"))
    {
        affected_files.push(single_file);
    }

    let witness = extract_non_empty_str(root, nested, "witness")
        .or_else(|| extract_non_empty_str(root, nested, "full_input_witness"))
        .or_else(|| match root.get("counterexample") {
            Some(serde_json::Value::String(text)) if !text.trim().is_empty() => {
                Some(text.trim().to_string())
            }
            _ => None,
        })
        .unwrap_or_else(|| format!("seed={seed} invariant={invariant} pattern={match_pattern}"));

    let remediation = match replacement_hint.as_deref() {
        Some(hint) => {
            format!("Replace `{match_pattern}` with `{hint}` to preserve invariant `{invariant}`.")
        }
        None => format!(
            "Eliminate `{match_pattern}` to preserve invariant `{invariant}` (repro seed={seed})."
        ),
    };

    let mut extra_tags = vec!["bug-immunity", "executable-guard"];
    match &origin {
        IncidentOrigin::CompilerLabDiff { .. } => extra_tags.push("compiler-lab"),
        IncidentOrigin::ChaosControlCounterexample { .. } => extra_tags.push("chaoscontrol"),
        IncidentOrigin::CiFailure => extra_tags.push("ci-failure"),
        IncidentOrigin::PrReview => extra_tags.push("pr-review"),
        IncidentOrigin::Manual => extra_tags.push("manual"),
    }

    Ok(assemble_incident_playbook_entry(IncidentEntryAssembly {
        rule: format!("mneme.{origin_prefix}.{rule_id}"),
        category: "bug_immunity".to_string(),
        severity: guard_severity_to_playbook(&severity_str),
        title: format!("{origin_prefix} guard `{rule_id}` ({invariant})"),
        summary: rationale,
        remediation,
        affected_files,
        failing_input_witness: Some(witness),
        receipt_digest: Some(guard.rule_blake3.clone()),
        extra_tags,
        executable_guard: guard,
        incident_origin: origin,
    }))
}

struct IncidentEntryAssembly {
    rule: String,
    category: String,
    severity: PlaybookSeverity,
    title: String,
    summary: String,
    remediation: String,
    affected_files: Vec<String>,
    failing_input_witness: Option<String>,
    receipt_digest: Option<String>,
    extra_tags: Vec<&'static str>,
    executable_guard: ExecutableGuardRule,
    incident_origin: IncidentOrigin,
}

fn assemble_incident_playbook_entry(input: IncidentEntryAssembly) -> MnemePlaybookFailureEntry {
    let affected_files: Vec<String> = input
        .affected_files
        .into_iter()
        .map(|path| normalize_rel_path(&path).to_string())
        .filter(|path| !path.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let mut tag_set = BTreeSet::new();
    tag_set.insert("kiln".to_string());
    tag_set.insert("mneme".to_string());
    tag_set.insert("pre-commit".to_string());
    tag_set.insert(input.category.clone());
    tag_set.insert(input.rule.clone());
    tag_set.insert(input.executable_guard.kind.kind_name().to_string());
    for tag in input.extra_tags {
        tag_set.insert(tag.to_string());
    }
    let tags: Vec<String> = tag_set.into_iter().collect();

    let entry_digest = compute_entry_digest(&EntryDigestInput {
        rule: &input.rule,
        category: &input.category,
        severity: input.severity,
        title: &input.title,
        summary: &input.summary,
        remediation: &input.remediation,
        affected_files: &affected_files,
        failing_input_witness: input.failing_input_witness.as_deref(),
        receipt_digest: input.receipt_digest.as_deref(),
        tags: &tags,
        executable_guard: Some(&input.executable_guard),
        incident_origin: Some(&input.incident_origin),
    });

    MnemePlaybookFailureEntry {
        schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_string(),
        entry_digest,
        rule: input.rule,
        category: input.category,
        severity: input.severity,
        title: input.title,
        summary: input.summary,
        remediation: input.remediation,
        affected_files,
        failing_input_witness: input.failing_input_witness,
        receipt_digest: input.receipt_digest,
        tags,
        executable_guard: Some(input.executable_guard),
        incident_origin: Some(input.incident_origin),
    }
}

fn guard_severity_to_playbook(severity: &str) -> PlaybookSeverity {
    if severity.eq_ignore_ascii_case("warning") {
        PlaybookSeverity::High
    } else {
        PlaybookSeverity::Critical
    }
}

fn normalize_severity(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("warning") {
        "warning".to_string()
    } else {
        "error".to_string()
    }
}

fn normalize_opt_str(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn normalize_rel_path(raw: &str) -> &str {
    let trimmed = raw.trim();
    trimmed.strip_prefix("./").unwrap_or(trimmed)
}

fn has_ascii_ext(path: &str, ext: &str) -> bool {
    if path.len() < ext.len() {
        return false;
    }
    let split_at = path.len().saturating_sub(ext.len());
    path.get(split_at..)
        .is_some_and(|suffix| suffix.eq_ignore_ascii_case(ext))
}

fn sanitize_rule_slug(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_underscore = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_underscore = false;
        } else if !prev_underscore && !out.is_empty() {
            out.push('_');
            prev_underscore = true;
        }
        if out.len() >= 48 {
            break;
        }
    }
    let trimmed = out.trim_end_matches('_');
    if trimmed.is_empty() {
        "incident".to_string()
    } else {
        trimmed.to_string()
    }
}

fn extract_non_empty_str(
    root: &serde_json::Map<String, serde_json::Value>,
    nested: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<String> {
    root.get(key)
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            nested
                .and_then(|map| map.get(key))
                .and_then(serde_json::Value::as_str)
        })
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
}

fn extract_u64(
    root: &serde_json::Map<String, serde_json::Value>,
    nested: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<u64> {
    root.get(key)
        .and_then(serde_json::Value::as_u64)
        .or_else(|| {
            nested
                .and_then(|map| map.get(key))
                .and_then(serde_json::Value::as_u64)
        })
}

fn extract_usize(
    root: &serde_json::Map<String, serde_json::Value>,
    nested: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Option<usize> {
    extract_u64(root, nested, key).and_then(|value| usize::try_from(value).ok())
}

fn extract_string_array(
    root: &serde_json::Map<String, serde_json::Value>,
    nested: Option<&serde_json::Map<String, serde_json::Value>>,
    key: &str,
) -> Vec<String> {
    let array = root
        .get(key)
        .and_then(serde_json::Value::as_array)
        .or_else(|| {
            nested
                .and_then(|map| map.get(key))
                .and_then(serde_json::Value::as_array)
        });
    match array {
        Some(items) => items
            .iter()
            .filter_map(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .collect(),
        None => Vec::new(),
    }
}

fn push_unique_violation(
    violations: &mut Vec<MnemeGuardViolation>,
    seen: &mut BTreeSet<(String, usize, String, String)>,
    violation: MnemeGuardViolation,
) {
    let key = (
        violation.file_path.clone(),
        violation.line,
        violation.rule_id.clone(),
        violation.rule_blake3.clone(),
    );
    if seen.insert(key) {
        violations.push(violation);
    }
}

pub(crate) fn hash_executable_guard(hasher: &mut blake3::Hasher, guard: &ExecutableGuardRule) {
    let norm = guard.normalized();
    hash_str(hasher, &norm.rule_id);
    hash_str(hasher, &norm.rule_blake3);
    hash_str(hasher, &norm.severity);
    hash_str(hasher, &norm.rationale);
    hash_guard_rule_kind(hasher, &norm.kind);
}

pub(crate) fn hash_incident_origin(hasher: &mut blake3::Hasher, origin: &IncidentOrigin) {
    hash_str(hasher, origin.as_str());
    match origin {
        IncidentOrigin::CiFailure | IncidentOrigin::PrReview | IncidentOrigin::Manual => {}
        IncidentOrigin::ChaosControlCounterexample { seed, invariant } => {
            hasher.update(&seed.to_le_bytes());
            hash_str(hasher, invariant);
        }
        IncidentOrigin::CompilerLabDiff { seed, backend } => {
            hasher.update(&seed.to_le_bytes());
            hash_str(hasher, backend);
        }
    }
}

fn hash_guard_rule_kind(hasher: &mut blake3::Hasher, kind: &GuardRuleKind) {
    hash_str(hasher, kind.kind_name());
    match kind {
        GuardRuleKind::ForbiddenCallPattern {
            match_pattern,
            scope_glob,
            replacement_hint,
        } => {
            hash_str(hasher, match_pattern);
            hash_opt_str(hasher, scope_glob.as_deref());
            hash_opt_str(hasher, replacement_hint.as_deref());
        }
        GuardRuleKind::KamaciteContractTightening {
            contract_name,
            min_len,
            max_len,
            required_substring,
        } => {
            hash_str(hasher, contract_name);
            hash_opt_usize(hasher, *min_len);
            hash_opt_usize(hasher, *max_len);
            hash_opt_str(hasher, required_substring.as_deref());
        }
        GuardRuleKind::VeinWeakerDriftRule {
            canonical_fn,
            required_guard_tokens,
        } => {
            hash_str(hasher, canonical_fn);
            let count = u64::try_from(required_guard_tokens.len()).unwrap_or(u64::MAX);
            hasher.update(&count.to_le_bytes());
            for token in required_guard_tokens {
                hash_str(hasher, token);
            }
        }
        GuardRuleKind::OctetTier0Pattern {
            lint_id,
            match_pattern,
            fix_replacement,
        } => {
            hash_str(hasher, lint_id);
            hash_str(hasher, match_pattern);
            hash_opt_str(hasher, fix_replacement.as_deref());
        }
    }
}

fn compute_compiled_pack_blake3(rules: &[CompiledGuardRule]) -> String {
    let mut hasher = blake3::Hasher::new();
    hash_str(&mut hasher, MNEME_COMPILED_PACK_DOMAIN_V1);
    hash_str(&mut hasher, MNEME_COMPILED_GUARDS_SCHEMA_V1);
    let len = u64::try_from(rules.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    for rule in rules {
        hash_str(&mut hasher, &rule.rule_id);
        hash_str(&mut hasher, &rule.rule_blake3);
        hash_str(&mut hasher, &rule.kind);
        hash_str(&mut hasher, &rule.match_pattern);
        hash_opt_str(&mut hasher, rule.scope_glob.as_deref());
        hash_opt_str(&mut hasher, rule.replacement_hint.as_deref());
        hash_str(&mut hasher, &rule.severity);
        hash_str(&mut hasher, &rule.rationale);
    }
    hasher.finalize().to_hex().to_string()
}

fn hash_str(hasher: &mut blake3::Hasher, value: &str) {
    let len = u64::try_from(value.len()).unwrap_or(u64::MAX);
    hasher.update(&len.to_le_bytes());
    hasher.update(value.as_bytes());
}

fn hash_opt_str(hasher: &mut blake3::Hasher, value: Option<&str>) {
    match value {
        Some(text) => {
            hasher.update(&[1u8]);
            hash_str(hasher, text);
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
}

fn hash_opt_usize(hasher: &mut blake3::Hasher, value: Option<usize>) {
    match value {
        Some(num) => {
            hasher.update(&[1u8]);
            let encoded = u64::try_from(num).unwrap_or(u64::MAX);
            hasher.update(&encoded.to_le_bytes());
        }
        None => {
            hasher.update(&[0u8]);
        }
    }
}

/// Pure, bounded glob matcher supporting `*`, `?`, and `**` path-segment wildcards.
#[must_use]
pub fn matches_scope_glob(path: &str, glob: &str) -> bool {
    let norm_path = normalize_rel_path(path).trim_start_matches('/');
    let norm_glob = normalize_rel_path(glob).trim_start_matches('/');
    if norm_glob.is_empty() {
        return true;
    }
    if !norm_glob.contains('/') {
        let base = norm_path.rsplit('/').next().unwrap_or(norm_path);
        return match_single_segment(base.as_bytes(), norm_glob.as_bytes())
            || match_single_segment(norm_path.as_bytes(), norm_glob.as_bytes());
    }

    let path_segs: Vec<&str> = norm_path.split('/').filter(|seg| !seg.is_empty()).collect();
    let glob_segs: Vec<&str> = norm_glob.split('/').filter(|seg| !seg.is_empty()).collect();
    match_segments(&path_segs, &glob_segs)
}

fn match_segments(path_segs: &[&str], glob_segs: &[&str]) -> bool {
    let mut pi = 0usize;
    let mut gi = 0usize;
    let mut star_gi: Option<usize> = None;
    let mut star_pi = 0usize;

    while pi < path_segs.len() {
        let Some(&p_seg) = path_segs.get(pi) else {
            break;
        };
        if let Some(&g_seg) = glob_segs.get(gi) {
            if g_seg == "**" {
                star_gi = Some(gi);
                star_pi = pi;
                gi = gi.saturating_add(1);
                continue;
            }
            if match_single_segment(p_seg.as_bytes(), g_seg.as_bytes()) {
                pi = pi.saturating_add(1);
                gi = gi.saturating_add(1);
                continue;
            }
        }
        if let Some(saved_gi) = star_gi {
            star_pi = star_pi.saturating_add(1);
            pi = star_pi;
            gi = saved_gi.saturating_add(1);
        } else {
            return false;
        }
    }

    while glob_segs.get(gi).is_some_and(|seg| *seg == "**") {
        gi = gi.saturating_add(1);
    }
    gi == glob_segs.len()
}

fn match_single_segment(text: &[u8], pattern: &[u8]) -> bool {
    let mut ti = 0usize;
    let mut pi = 0usize;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0usize;

    while ti < text.len() {
        let Some(&tb) = text.get(ti) else {
            break;
        };
        if let Some(&pb) = pattern.get(pi) {
            if pb == b'*' {
                star_pi = Some(pi);
                star_ti = ti;
                pi = pi.saturating_add(1);
                continue;
            }
            if pb == b'?' || pb == tb {
                ti = ti.saturating_add(1);
                pi = pi.saturating_add(1);
                continue;
            }
        }
        if let Some(saved_pi) = star_pi {
            star_ti = star_ti.saturating_add(1);
            ti = star_ti;
            pi = saved_pi.saturating_add(1);
        } else {
            return false;
        }
    }

    while pattern.get(pi).is_some_and(|byte| *byte == b'*') {
        pi = pi.saturating_add(1);
    }
    pi == pattern.len()
}

/// Strips Rust `//` and nested `/* ... */` comments (and optionally `#[cfg(test)]`
/// items) while preserving exact `\n` line counts.
fn sanitize_rust_source(source: &str, strip_cfg_test: bool) -> String {
    let no_comments = strip_rust_comments(source);
    if strip_cfg_test {
        strip_rust_cfg_test_blocks(&no_comments)
    } else {
        no_comments
    }
}

fn strip_rust_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    let mut block_depth = 0usize;
    let mut in_line_comment = false;
    let mut in_string = false;
    let mut escape_next = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        let next = bytes.get(idx.saturating_add(1)).copied();

        if in_line_comment {
            if b == b'\n' {
                in_line_comment = false;
                out.push(b'\n');
            } else {
                out.push(b' ');
            }
            idx = idx.saturating_add(1);
            continue;
        }

        if block_depth > 0 {
            if b == b'/' && next == Some(b'*') {
                block_depth = block_depth.saturating_add(1);
                out.push(b' ');
                out.push(b' ');
                idx = idx.saturating_add(2);
                continue;
            }
            if b == b'*' && next == Some(b'/') {
                block_depth = block_depth.saturating_sub(1);
                out.push(b' ');
                out.push(b' ');
                idx = idx.saturating_add(2);
                continue;
            }
            if b == b'\n' {
                out.push(b'\n');
            } else {
                out.push(b' ');
            }
            idx = idx.saturating_add(1);
            continue;
        }

        if in_string {
            out.push(b);
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }

        if b == b'/' && next == Some(b'/') {
            in_line_comment = true;
            out.push(b' ');
            out.push(b' ');
            idx = idx.saturating_add(2);
            continue;
        }
        if b == b'/' && next == Some(b'*') {
            block_depth = 1;
            out.push(b' ');
            out.push(b' ');
            idx = idx.saturating_add(2);
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            idx = idx.saturating_add(1);
            continue;
        }
        // Handle single-character literals like `'/'` without confusing lifetimes `'a`.
        if b == b'\'' {
            if next == Some(b'\\') {
                let mut end = idx.saturating_add(2);
                while end < bytes.len()
                    && end < idx.saturating_add(12)
                    && bytes.get(end).copied() != Some(b'\'')
                    && bytes.get(end).copied() != Some(b'\n')
                {
                    end = end.saturating_add(1);
                }
                if bytes.get(end).copied() == Some(b'\'')
                    && let Some(slice) = bytes.get(idx..=end)
                {
                    out.extend_from_slice(slice);
                    idx = end.saturating_add(1);
                    continue;
                }
            } else if bytes.get(idx.saturating_add(2)).copied() == Some(b'\'')
                && next != Some(b'\n')
                && let Some(slice) = bytes.get(idx..=idx.saturating_add(2))
            {
                out.extend_from_slice(slice);
                idx = idx.saturating_add(3);
                continue;
            }
        }

        out.push(b);
        idx = idx.saturating_add(1);
    }

    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

fn strip_rust_cfg_test_blocks(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = bytes.to_vec();
    let mut idx = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if in_string {
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            idx = idx.saturating_add(1);
            continue;
        }

        if b == b'#'
            && let Some(attr_end) = match_cfg_test_attr(bytes, idx)
        {
            let block_end = find_item_end(bytes, attr_end);
            for pos in idx..block_end {
                if let Some(slot) = out.get_mut(pos)
                    && *slot != b'\n'
                {
                    *slot = b' ';
                }
            }
            idx = block_end;
            continue;
        }
        idx = idx.saturating_add(1);
    }

    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

fn match_cfg_test_attr(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes.get(start).copied() != Some(b'#') {
        return None;
    }
    let mut idx = start.saturating_add(1);
    while bytes.get(idx).is_some_and(u8::is_ascii_whitespace) {
        idx = idx.saturating_add(1);
    }
    if bytes.get(idx).copied() != Some(b'[') {
        return None;
    }
    let mut depth = 1usize;
    let mut end = idx.saturating_add(1);
    while end < bytes.len() && depth > 0 {
        match bytes.get(end).copied() {
            Some(b'[') => depth = depth.saturating_add(1),
            Some(b']') => depth = depth.saturating_sub(1),
            _ => {}
        }
        end = end.saturating_add(1);
    }
    if depth != 0 {
        return None;
    }
    let inner = bytes.get(idx.saturating_add(1)..end.saturating_sub(1))?;
    let compact: Vec<u8> = inner
        .iter()
        .copied()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    if compact == b"cfg(test)" {
        Some(end)
    } else {
        None
    }
}

fn find_item_end(bytes: &[u8], start: usize) -> usize {
    let mut idx = start;
    let mut in_string = false;
    let mut escape_next = false;
    let mut brace_depth = 0usize;
    let mut saw_brace = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if in_string {
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'{' {
            brace_depth = brace_depth.saturating_add(1);
            saw_brace = true;
        } else if b == b'}' && saw_brace {
            brace_depth = brace_depth.saturating_sub(1);
            if brace_depth == 0 {
                return idx.saturating_add(1);
            }
        } else if b == b';' && !saw_brace {
            return idx.saturating_add(1);
        }
        idx = idx.saturating_add(1);
    }
    bytes.len()
}

/// Strips Nickel `# ...` comments outside `"..."` strings while preserving `\n`.
fn sanitize_nickel_source(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut idx = 0usize;
    let mut in_comment = false;
    let mut in_string = false;
    let mut escape_next = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if in_comment {
            if b == b'\n' {
                in_comment = false;
                out.push(b'\n');
            } else {
                out.push(b' ');
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if in_string {
            out.push(b);
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'#' {
            in_comment = true;
            out.push(b' ');
            idx = idx.saturating_add(1);
            continue;
        }
        out.push(b);
        idx = idx.saturating_add(1);
    }

    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

/// Finds all `fn <canonical_fn>(...) { ... }` definitions in sanitized Rust source,
/// returning `(1_based_line, fn_text)`.
fn find_rust_fn_bodies<'a>(source: &'a str, canonical_fn: &str) -> Vec<(usize, &'a str)> {
    let bytes = source.as_bytes();
    let needle = canonical_fn.as_bytes();
    let mut results = Vec::new();
    let mut idx = 0usize;
    let mut line_no = 1usize;
    let mut in_string = false;
    let mut escape_next = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if b == b'\n' {
            line_no = line_no.saturating_add(1);
        }
        if in_string {
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            idx = idx.saturating_add(1);
            continue;
        }

        let prev_ok = idx == 0
            || bytes
                .get(idx.saturating_sub(1))
                .is_none_or(|prev| !(prev.is_ascii_alphanumeric() || *prev == b'_'));
        if prev_ok
            && bytes.get(idx..idx.saturating_add(2)) == Some(b"fn")
            && bytes
                .get(idx.saturating_add(2))
                .is_some_and(u8::is_ascii_whitespace)
        {
            let mut cursor = idx.saturating_add(2);
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor = cursor.saturating_add(1);
            }
            let name_end = cursor.saturating_add(needle.len());
            let after_ok = bytes
                .get(name_end)
                .is_none_or(|after| !(after.is_ascii_alphanumeric() || *after == b'_'));
            if bytes.get(cursor..name_end) == Some(needle) && after_ok {
                let end = find_item_end(bytes, name_end);
                if let Some(body) = source.get(idx..end)
                    && body.contains('{')
                {
                    results.push((line_no, body));
                }
            }
        }
        idx = idx.saturating_add(1);
    }

    results
}

/// Finds contract bindings named `contract_name` in sanitized Nickel source,
/// returning `(1_based_line, contract_block_text)`.
fn find_nickel_contract_blocks(source: &str, contract_name: &str) -> Vec<(usize, String)> {
    let lines: Vec<&str> = source.lines().collect();
    let mut results = Vec::new();
    let mut idx = 0usize;

    while idx < lines.len() {
        let Some(&line) = lines.get(idx) else {
            break;
        };
        if is_nickel_binding_line(line, contract_name) {
            let start_line = idx.saturating_add(1);
            let mut block = String::from(line);
            let mut paren_depth = count_net_delims(line, b'(', b')');
            let mut brace_depth = count_net_delims(line, b'{', b'}');
            let mut bracket_depth = count_net_delims(line, b'[', b']');
            let start_indent = leading_spaces(line);

            let mut scan = idx.saturating_add(1);
            while scan < lines.len() {
                let Some(&next_line) = lines.get(scan) else {
                    break;
                };
                let trimmed = next_line.trim();
                let balanced = paren_depth <= 0 && brace_depth <= 0 && bracket_depth <= 0;
                if balanced {
                    if trimmed.is_empty()
                        || trimmed == "in"
                        || trimmed.starts_with("in ")
                        || trimmed == "}"
                        || trimmed == "},"
                        || (leading_spaces(next_line) <= start_indent
                            && looks_like_nickel_binding_start(trimmed))
                    {
                        break;
                    }
                    if line_ends_record_field(block.as_str()) {
                        break;
                    }
                }
                block.push('\n');
                block.push_str(next_line);
                paren_depth = paren_depth.saturating_add(count_net_delims(next_line, b'(', b')'));
                brace_depth = brace_depth.saturating_add(count_net_delims(next_line, b'{', b'}'));
                bracket_depth =
                    bracket_depth.saturating_add(count_net_delims(next_line, b'[', b']'));
                scan = scan.saturating_add(1);
            }

            results.push((start_line, block));
            idx = scan;
            continue;
        }
        idx = idx.saturating_add(1);
    }

    results
}

fn is_nickel_binding_line(line: &str, name: &str) -> bool {
    let trimmed = line.trim();
    let rest = trimmed
        .strip_prefix("let ")
        .map(str::trim_start)
        .unwrap_or(trimmed);
    let Some(after_name) = rest.strip_prefix(name) else {
        return false;
    };
    if after_name
        .as_bytes()
        .first()
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        return false;
    }
    let after_ws = after_name.trim_start();
    after_ws.starts_with('=') || after_ws.starts_with('|')
}

fn looks_like_nickel_binding_start(trimmed: &str) -> bool {
    if trimmed.starts_with("let ") {
        return true;
    }
    let bytes = trimmed.as_bytes();
    let mut pos = 0usize;
    while bytes
        .get(pos)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        pos = pos.saturating_add(1);
    }
    if pos == 0 {
        return false;
    }
    let rest = trimmed.get(pos..).unwrap_or("").trim_start();
    rest.starts_with('=') || rest.starts_with('|')
}

fn line_ends_record_field(block: &str) -> bool {
    block.trim_end().ends_with(',')
}

fn leading_spaces(line: &str) -> usize {
    line.bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count()
}

fn count_net_delims(line: &str, open: u8, close: u8) -> isize {
    let mut net = 0isize;
    let mut in_string = false;
    let mut escape_next = false;
    for b in line.bytes() {
        if in_string {
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            continue;
        }
        if b == open {
            net = net.saturating_add(1);
        } else if b == close {
            net = net.saturating_sub(1);
        }
    }
    net
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BoundOp {
    Eq,
    Ge,
    Gt,
    Le,
    Lt,
}

fn evaluate_nickel_contract_constraints(
    contract_name: &str,
    block: &str,
    min_len: Option<usize>,
    max_len: Option<usize>,
    required_substring: Option<&str>,
) -> Vec<String> {
    let mut failures = Vec::new();
    if let Some(sub) = required_substring
        && !sub.is_empty()
        && !block.contains(sub)
    {
        failures.push(format!(
            "contract `{contract_name}` missing required substring `{sub}`"
        ));
    }

    let bounds = extract_numeric_comparisons(block);

    if let Some(min) = min_len {
        let has_valid_min = bounds.iter().any(|(op, val)| match op {
            BoundOp::Eq | BoundOp::Ge => *val >= min,
            BoundOp::Gt => val.saturating_add(1) >= min,
            BoundOp::Le | BoundOp::Lt => false,
        });
        let has_weaker_eq = bounds
            .iter()
            .any(|(op, val)| matches!(op, BoundOp::Eq) && *val < min);
        if !has_valid_min || has_weaker_eq {
            failures.push(format!(
                "contract `{contract_name}` does not enforce min_len >= {min}"
            ));
        }
    }

    if let Some(max) = max_len {
        let has_valid_max = bounds.iter().any(|(op, val)| match op {
            BoundOp::Eq | BoundOp::Le => *val <= max,
            BoundOp::Lt => val.saturating_sub(1) <= max,
            BoundOp::Ge | BoundOp::Gt => false,
        });
        let has_weaker_eq = bounds
            .iter()
            .any(|(op, val)| matches!(op, BoundOp::Eq) && *val > max);
        if !has_valid_max || has_weaker_eq {
            failures.push(format!(
                "contract `{contract_name}` does not enforce max_len <= {max}"
            ));
        }
    }

    failures
}

fn extract_numeric_comparisons(text: &str) -> Vec<(BoundOp, usize)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut idx = 0usize;
    let mut in_string = false;
    let mut escape_next = false;

    while idx < bytes.len() {
        let Some(&b) = bytes.get(idx) else {
            break;
        };
        if in_string {
            if escape_next {
                escape_next = false;
            } else if b == b'\\' {
                escape_next = true;
            } else if b == b'"' {
                in_string = false;
            }
            idx = idx.saturating_add(1);
            continue;
        }
        if b == b'"' {
            in_string = true;
            idx = idx.saturating_add(1);
            continue;
        }

        let next = bytes.get(idx.saturating_add(1)).copied();
        let (op, step) = match (b, next) {
            (b'=', Some(b'=')) => (Some(BoundOp::Eq), 2usize),
            (b'>', Some(b'=')) => (Some(BoundOp::Ge), 2usize),
            (b'<', Some(b'=')) => (Some(BoundOp::Le), 2usize),
            (b'>', _) => {
                // Skip `=>` arrow in Nickel `fun x => ...`!
                if idx > 0 && bytes.get(idx.saturating_sub(1)).copied() == Some(b'=') {
                    (None, 1usize)
                } else {
                    (Some(BoundOp::Gt), 1usize)
                }
            }
            (b'<', _) => (Some(BoundOp::Lt), 1usize),
            _ => (None, 1usize),
        };

        if let Some(bound_op) = op {
            let mut cursor = idx.saturating_add(step);
            while bytes.get(cursor).is_some_and(u8::is_ascii_whitespace) {
                cursor = cursor.saturating_add(1);
            }
            let num_start = cursor;
            while bytes.get(cursor).is_some_and(u8::is_ascii_digit) {
                cursor = cursor.saturating_add(1);
            }
            if cursor > num_start
                && let Some(digits) = text.get(num_start..cursor)
                && let Ok(parsed) = digits.parse::<usize>()
            {
                out.push((bound_op, parsed));
            }
            idx = cursor;
            continue;
        }

        idx = idx.saturating_add(step);
    }

    out
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::merge_train::playbook::{build_mneme_playbook_entry, merge_playbook_entries};
    use crate::merge_train::vein_gate::{VeinGateRejectionReason, is_canonical_blake3_hex};

    #[test]
    fn chaoscontrol_report_synthesizes_executable_guard_and_compiles_deterministically()
    -> Result<(), String> {
        let offending_symbol = concat!("std::", "process::Command::new");
        let replacement_hint = concat!("bounded_exec", "::BoundedCommand::new");
        let report_json = format!(
            r#"{{
            "seed": 133742,
            "invariant": "no_unbounded_std_process_command",
            "offending_symbol": "{offending_symbol}",
            "scope_glob": "crates/**/src/**/*.rs",
            "replacement_hint": "{replacement_hint}",
            "file_path": "crates/kiln-fleet/src/exec.rs",
            "witness": "seed=133742 hung child process exceeded 30s budget"
        }}"#
        );

        let entry = incident_from_chaoscontrol_report(&report_json)?;
        assert_eq!(entry.schema, MNEME_PLAYBOOK_ENTRY_SCHEMA_V1);
        assert_eq!(entry.severity, PlaybookSeverity::Critical);
        assert_eq!(
            entry.incident_origin,
            Some(IncidentOrigin::ChaosControlCounterexample {
                seed: 133742,
                invariant: "no_unbounded_std_process_command".to_string(),
            })
        );
        let guard = entry
            .executable_guard
            .as_ref()
            .ok_or_else(|| "expected executable_guard".to_string())?;
        assert!(is_canonical_blake3_hex(&guard.rule_blake3));
        assert_eq!(guard.severity, "error");
        assert_eq!(
            guard.kind,
            GuardRuleKind::ForbiddenCallPattern {
                match_pattern: offending_symbol.to_string(),
                scope_glob: Some("crates/**/src/**/*.rs".to_string()),
                replacement_hint: Some(replacement_hint.to_string()),
            }
        );

        let pack_a = compile_mneme_guards(core::slice::from_ref(&entry));
        let pack_b = compile_mneme_guards(&[entry.clone(), entry]);
        assert_eq!(pack_a.schema, MNEME_COMPILED_GUARDS_SCHEMA_V1);
        assert!(is_canonical_blake3_hex(&pack_a.compiled_blake3));
        assert_eq!(pack_a.compiled_blake3, pack_b.compiled_blake3);
        assert_eq!(pack_a.rules.len(), 1);
        assert_eq!(pack_b.rules.len(), 1);
        assert_eq!(pack_b.source_playbook_entries, 2);
        let compiled_rule = pack_a
            .rules
            .first()
            .ok_or_else(|| "expected compiled rule".to_string())?;
        assert_eq!(compiled_rule.kind, "forbidden_call_pattern");
        assert_eq!(compiled_rule.match_pattern, offending_symbol);
        assert_eq!(
            compiled_rule.replacement_hint.as_deref(),
            Some(replacement_hint)
        );
        Ok(())
    }

    #[test]
    fn compiler_lab_diff_report_uses_compiler_lab_origin() -> Result<(), String> {
        let report_json = r#"{
            "seed": 99,
            "backend": "cranelift-aarch64",
            "invariant": "overflow_wrapping_mismatch",
            "match_pattern": "unchecked_add(",
            "replacement_hint": "checked_add("
        }"#;
        let entry = incident_from_chaoscontrol_report(report_json)?;
        assert_eq!(
            entry.incident_origin,
            Some(IncidentOrigin::CompilerLabDiff {
                seed: 99,
                backend: "cranelift-aarch64".to_string(),
            })
        );
        assert!(entry.tags.iter().any(|tag| tag == "compiler-lab"));
        Ok(())
    }

    #[test]
    fn evaluator_enforces_all_four_guard_rule_kinds_and_ignores_comments_and_tests() {
        let forbidden_cmd = concat!("std::", "process::Command::new");
        let safe_cmd = concat!("bounded_exec", "::run");
        let rules = vec![
            CompiledGuardRule::from_executable(&ExecutableGuardRule::new(
                "ban-std-cmd",
                GuardRuleKind::ForbiddenCallPattern {
                    match_pattern: forbidden_cmd.to_string(),
                    scope_glob: Some("crates/**/src/**/*.rs".to_string()),
                    replacement_hint: Some(safe_cmd.to_string()),
                },
                "error",
                "Unbounded subprocess spawn",
            )),
            CompiledGuardRule::from_executable(&ExecutableGuardRule::new(
                "octet-no-unwrap",
                GuardRuleKind::OctetTier0Pattern {
                    lint_id: "octet::no_unwrap".to_string(),
                    match_pattern: ".unwrap()".to_string(),
                    fix_replacement: Some(".ok_or_else(...)".to_string()),
                },
                "error",
                "No unwrap in production code",
            )),
            CompiledGuardRule::from_executable(&ExecutableGuardRule::new(
                "vein-hex-lower",
                GuardRuleKind::VeinWeakerDriftRule {
                    canonical_fn: "is_blake3_hex".to_string(),
                    required_guard_tokens: vec!["is_ascii_lowercase".to_string(), "64".to_string()],
                },
                "error",
                "BLAKE3 hex validator must check length 64 and lowercase",
            )),
            CompiledGuardRule::from_executable(&ExecutableGuardRule::new(
                "kamacite-blake3-ncl",
                GuardRuleKind::KamaciteContractTightening {
                    contract_name: "Blake3Hex".to_string(),
                    min_len: Some(64),
                    max_len: Some(64),
                    required_substring: Some("^[0-9a-f]{64}$".to_string()),
                },
                "error",
                "Blake3Hex Nickel contract must enforce 64 lowercase hex chars",
            )),
        ];

        let pack = CompiledMnemeGuardPack {
            schema: MNEME_COMPILED_GUARDS_SCHEMA_V1.to_string(),
            compiled_blake3: compute_compiled_pack_blake3(&rules),
            source_playbook_entries: rules.len(),
            rules,
        };

        let rust_bad = format!(
            r#"
// Comment mentioning {forbidden_cmd} and .unwrap() must be ignored.
/* Block comment with .unwrap() must also be ignored. */
pub fn spawn_it() {{
    let _ = {forbidden_cmd}("ls");
}}

pub fn is_blake3_hex(s: &str) -> bool {{
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}}

#[cfg(test)]
mod tests {{
    #[test]
    fn ok_in_tests() {{
        let _ = Some(1).unwrap();
        let _ = {forbidden_cmd}("echo");
    }}
}}
"#
        );
        let nickel_bad = r#"
# Blake3Hex = std.string.length s == 64
let Blake3Hex =
  std.contract.from_predicate (fun s =>
    std.is_string s
    && std.string.length s >= 32
    && std.string.is_match "^[0-9a-fA-F]+$" s
  )
in
{ Blake3Hex }
"#;

        let violations = evaluate_compiled_guards(
            &pack,
            &[
                ("crates/foo/src/lib.rs".to_string(), rust_bad),
                ("config/contracts.ncl".to_string(), nickel_bad.to_string()),
            ],
        );

        let ids: Vec<&str> = violations.iter().map(|v| v.rule_id.as_str()).collect();
        assert_eq!(
            ids,
            vec!["kamacite-blake3-ncl", "ban-std-cmd", "vein-hex-lower"]
        );
        // `.unwrap()` was only in comments and #[cfg(test)], so it must NOT trigger!
        assert!(!ids.contains(&"octet-no-unwrap"));

        // Now verify fixed versions pass cleanly.
        let rust_good = format!(
            r#"
pub fn spawn_it() {{
    let _ = {safe_cmd}("ls");
}}

pub fn is_blake3_hex(s: &str) -> bool {{
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b.is_ascii_hexdigit() && b.is_ascii_lowercase()))
}}
"#
        );
        let nickel_good = r#"
let Blake3Hex =
  std.contract.from_predicate (fun s =>
    std.is_string s
    && std.string.length s == 64
    && std.string.is_match "^[0-9a-f]{64}$" s
  )
in
{ Blake3Hex }
"#;
        let clean = evaluate_compiled_guards(
            &pack,
            &[
                ("crates/foo/src/lib.rs".to_string(), rust_good.to_string()),
                ("config/contracts.ncl".to_string(), nickel_good.to_string()),
            ],
        );
        assert!(clean.is_empty(), "expected 0 violations, got {clean:?}");
    }

    #[test]
    fn merge_playbook_entries_never_drops_existing_executable_guard() {
        let base = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "check_id".to_string(),
                file_path: "crates/a/src/lib.rs".to_string(),
                full_input_witness: Some("BAD".to_string()),
                counterexample: None,
            },
            None,
        );
        let mut with_guard = base.clone();
        let guard = ExecutableGuardRule::new(
            "check-id-guard",
            GuardRuleKind::VeinWeakerDriftRule {
                canonical_fn: "check_id".to_string(),
                required_guard_tokens: vec!["is_ascii_lowercase".to_string()],
            },
            "error",
            "Prevent uppercase bypass",
        );
        with_guard.executable_guard = Some(guard.clone());
        with_guard.incident_origin = Some(IncidentOrigin::CiFailure);

        // Incoming entry has the same entry_digest without an executable_guard.
        let merged = merge_playbook_entries(
            core::slice::from_ref(&with_guard),
            core::slice::from_ref(&base),
        );
        assert_eq!(merged.len(), 1);
        assert_eq!(
            merged.first().and_then(|e| e.executable_guard.as_ref()),
            Some(&guard)
        );
        assert_eq!(
            merged.first().and_then(|e| e.incident_origin.as_ref()),
            Some(&IncidentOrigin::CiFailure)
        );
    }

    #[test]
    fn backward_compatible_deserialization_of_legacy_playbook_entry() -> Result<(), String> {
        let legacy = build_mneme_playbook_entry(&VeinGateRejectionReason::MissingDriftReport, None);
        let json =
            serde_json::to_string(&legacy).map_err(|err| format!("serialize failed: {err}"))?;
        assert!(!json.contains("executable_guard"));
        assert!(!json.contains("incident_origin"));

        let parsed: MnemePlaybookFailureEntry =
            serde_json::from_str(&json).map_err(|err| format!("deserialize failed: {err}"))?;
        assert_eq!(parsed, legacy);
        assert!(parsed.executable_guard.is_none());
        assert!(parsed.incident_origin.is_none());
        Ok(())
    }

    #[test]
    fn glob_matcher_handles_recursive_and_basename_patterns() {
        assert!(matches_scope_glob("crates/a/src/lib.rs", "**/*.rs"));
        assert!(matches_scope_glob("lib.rs", "**/*.rs"));
        assert!(matches_scope_glob("crates/a/src/lib.rs", "*.rs"));
        assert!(matches_scope_glob(
            "crates/kiln-fleet/src/cmd.rs",
            "crates/kiln-*/src/**/*.rs"
        ));
        assert!(!matches_scope_glob(
            "crates/other/src/cmd.rs",
            "crates/kiln-*/src/**/*.rs"
        ));
        assert!(matches_scope_glob("config/field-contracts.ncl", "**/*.ncl"));
        assert!(!matches_scope_glob("config/field-contracts.ncl", "**/*.rs"));
    }

    #[test]
    fn legacy_semantic_drift_domain_boundary_entry_promotes_to_warning_guard() -> Result<(), String>
    {
        let entry_a = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "SpeculativeWorkTicket::commit_sha".to_string(),
                file_path: "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"
                    .to_string(),
                full_input_witness: Some(
                    "public struct field `SpeculativeWorkTicket::commit_sha` uses raw string type `String` for registered domain boundary `GitRevision`; parse at the boundary using `GitRevision` (`use content_identity_core::GitRevision;`)"
                        .to_string(),
                ),
                counterexample: None,
            },
            Some("ce38cc5d570ca97973534e50c865ecd29e303d2c8c699bf62244119938ed8828"),
        );
        // Duplicate incident with a different receipt_digest must deduplicate cleanly.
        let entry_b = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "SpeculativeWorkTicket::commit_sha".to_string(),
                file_path: "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"
                    .to_string(),
                full_input_witness: Some(
                    "public struct field `SpeculativeWorkTicket::commit_sha` uses raw string type `String` for registered domain boundary `GitRevision`; parse at the boundary using `GitRevision` (`use content_identity_core::GitRevision;`)"
                        .to_string(),
                ),
                counterexample: None,
            },
            Some("d26a0522d9f7dd00fb51e25922d1ed5757950e107d97449eddbce18a0c8aeaed"),
        );
        let param_entry = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "SpeculativeWorkAdmissionBridge::ticket_key::commit_sha"
                    .to_string(),
                file_path: "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs"
                    .to_string(),
                full_input_witness: Some(
                    "public function parameter `SpeculativeWorkAdmissionBridge::ticket_key::commit_sha` uses raw string type `&str` for registered domain boundary `GitRevision`; parse at the boundary using `&GitRevision` (`use content_identity_core::GitRevision;`)"
                        .to_string(),
                ),
                counterexample: None,
            },
            None,
        );

        let synthesized = synthesize_legacy_guard_rule(&entry_a)
            .ok_or_else(|| "expected synthesized legacy guard".to_string())?;
        assert_eq!(
            synthesized.rule_id,
            "legacy.semantic_drift.speculativeworkticket_commit_sha"
        );
        assert_eq!(synthesized.severity, "warning");
        assert!(is_canonical_blake3_hex(&synthesized.rule_blake3));
        assert_eq!(
            synthesized.kind,
            GuardRuleKind::ForbiddenCallPattern {
                match_pattern: "commit_sha: String".to_string(),
                scope_glob: Some(
                    "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs".to_string()
                ),
                replacement_hint: Some(
                    "commit_sha: GitRevision (use content_identity_core::GitRevision;)".to_string()
                ),
            }
        );

        let pack = compile_mneme_guards(&[entry_a, entry_b, param_entry]);
        assert_eq!(pack.source_playbook_entries, 3);
        assert_eq!(pack.rules.len(), 2);
        assert!(pack.rules.iter().all(|rule| rule.severity == "warning"));

        // Verify evaluation triggers warning on raw String / &str in scoped file,
        // and produces zero false positives when tightened or in other files.
        let bad_src =
            "pub struct SpeculativeWorkTicket {\n    pub commit_sha: String,\n}\n".to_string();
        let good_src =
            "pub struct SpeculativeWorkTicket {\n    pub commit_sha: GitRevision,\n}\n".to_string();
        let violations = evaluate_compiled_guards(
            &pack,
            &[
                (
                    "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs".to_string(),
                    bad_src.clone(),
                ),
                ("crates/other/src/lib.rs".to_string(), bad_src),
            ],
        );
        assert_eq!(violations.len(), 1);
        let first = violations
            .first()
            .ok_or_else(|| "expected one violation".to_string())?;
        assert_eq!(first.severity, "warning");
        assert!(!first.is_error());
        assert_eq!(first.matched_pattern, "commit_sha: String");

        let clean = evaluate_compiled_guards(
            &pack,
            &[(
                "crates/kiln-fleet/src/orchestrate/runner/cycle/rollout_loop.rs".to_string(),
                good_src,
            )],
        );
        assert!(
            clean.is_empty(),
            "expected 0 violations after fix: {clean:?}"
        );
        Ok(())
    }

    #[test]
    fn legacy_promotion_skips_anonymous_single_char_witnesses_and_command_failures() {
        let anon_underscore = build_mneme_playbook_entry(
            &VeinGateRejectionReason::ConcreteWitnessDivergence {
                function_name: "<anonymous>".to_string(),
                file_path: "crates/kiln-review-core/src/merge_train/mneme_guards.rs".to_string(),
                relation: crate::merge_train::vein_gate::DriftRelation::Incomparable,
                full_input_witness: "_".to_string(),
            },
            None,
        );
        let anon_e = build_mneme_playbook_entry(
            &VeinGateRejectionReason::ConcreteWitnessDivergence {
                function_name: "<anonymous>".to_string(),
                file_path: "tools/noble-pcc-self/src/nld1_cic.rs".to_string(),
                relation: crate::merge_train::vein_gate::DriftRelation::Incomparable,
                full_input_witness: "E".to_string(),
            },
            None,
        );
        let scan_failed = build_mneme_playbook_entry(
            &VeinGateRejectionReason::DriftScanCommandFailed {
                diff_base: "HEAD".to_string(),
            },
            None,
        );
        let missing_report =
            build_mneme_playbook_entry(&VeinGateRejectionReason::MissingDriftReport, None);
        let short_witness_entry = build_mneme_playbook_entry(
            &VeinGateRejectionReason::ConcreteWitnessDivergence {
                function_name: "validate_store_id".to_string(),
                file_path: "crates/kiln-types/src/lib.rs".to_string(),
                relation: crate::merge_train::vein_gate::DriftRelation::Incomparable,
                full_input_witness: "E".to_string(),
            },
            None,
        );
        let short_symbol = MnemePlaybookFailureEntry {
            schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_string(),
            entry_digest: "b".repeat(64),
            rule: "octet.short".to_string(),
            category: "octet".to_string(),
            severity: PlaybookSeverity::High,
            title: "Octet warning on 'HEAD' in 'lib.rs'".to_string(),
            summary: "Generic short symbol 'foo' in 'rollout_loop.rs'".to_string(),
            remediation: "Fix it".to_string(),
            affected_files: vec!["crates/a/src/lib.rs".to_string()],
            failing_input_witness: Some("_".to_string()),
            receipt_digest: None,
            tags: vec!["octet".to_string()],
            executable_guard: None,
            incident_origin: None,
        };

        for noisy in [
            &anon_underscore,
            &anon_e,
            &scan_failed,
            &missing_report,
            &short_witness_entry,
            &short_symbol,
        ] {
            assert!(
                synthesize_legacy_guard_rule(noisy).is_none(),
                "expected noisy entry `{}` to be skipped",
                noisy.title
            );
        }

        let pack = compile_mneme_guards(&[
            anon_underscore,
            anon_e,
            scan_failed,
            missing_report,
            short_witness_entry,
            short_symbol,
        ]);
        assert!(
            pack.rules.is_empty(),
            "noisy entries must produce 0 rules, got {:?}",
            pack.rules
        );
    }

    #[test]
    fn legacy_promotion_supports_general_drift_octet_kamacite_and_preserves_explicit_guards()
    -> Result<(), String> {
        let general_drift = build_mneme_playbook_entry(
            &VeinGateRejectionReason::WeakerSemanticDrift {
                function_name: "SpeculativeWorkAdmissionBridge::ticket_id".to_string(),
                file_path: "crates/kiln-fleet/src/rollout.rs".to_string(),
                full_input_witness: Some("empty ticket_id accepted".to_string()),
                counterexample: None,
            },
            None,
        );
        let octet_legacy = MnemePlaybookFailureEntry {
            schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_string(),
            entry_digest: "c".repeat(64),
            rule: "octet.no_wall_clock_sleep".to_string(),
            category: "octet".to_string(),
            severity: PlaybookSeverity::High,
            title: "Forbidden wall-clock sleep `std::thread::sleep`".to_string(),
            summary: "Avoid calling `std::thread::sleep` in deterministic state machines."
                .to_string(),
            remediation: "Use simulated clock advance".to_string(),
            affected_files: vec!["crates/kiln-sim/src/lib.rs".to_string()],
            failing_input_witness: Some("std::thread::sleep".to_string()),
            receipt_digest: None,
            tags: vec!["octet".to_string()],
            executable_guard: None,
            incident_origin: None,
        };
        let kamacite_legacy = MnemePlaybookFailureEntry {
            schema: MNEME_PLAYBOOK_ENTRY_SCHEMA_V1.to_string(),
            entry_digest: "d".repeat(64),
            rule: "kamacite.contract_drift".to_string(),
            category: "kamacite".to_string(),
            severity: PlaybookSeverity::High,
            title: "Kamacite Nickel contract `Blake3Hex` weakened".to_string(),
            summary: "Contract `Blake3Hex` allowed uppercase hex".to_string(),
            remediation: "Enforce 64 lowercase hex digits".to_string(),
            affected_files: vec!["config/contracts.ncl".to_string()],
            failing_input_witness: None,
            receipt_digest: None,
            tags: vec!["kamacite".to_string(), "nickel".to_string()],
            executable_guard: None,
            incident_origin: None,
        };
        let explicit_entry = build_manual_incident_entry(&ManualIncidentSpec {
            rule_id: "explicit-ban-todo",
            match_pattern: "todo!(",
            rationale: "Never leave todo! macros in production",
            scope_glob: Some("**/*.rs"),
            replacement_hint: Some("return Err(...)"),
            seed: None,
            severity: Some("error"),
        })?;

        // Explicit entries are never synthesized as legacy rules.
        assert!(synthesize_legacy_guard_rule(&explicit_entry).is_none());

        let all_entries = vec![general_drift, octet_legacy, kamacite_legacy, explicit_entry];
        let promoted_pack = compile_mneme_guards_with_options(&all_entries, true);
        assert_eq!(promoted_pack.rules.len(), 4);

        let explicit_rule = promoted_pack
            .rules
            .iter()
            .find(|r| r.rule_id == "explicit-ban-todo")
            .ok_or_else(|| "missing explicit rule".to_string())?;
        assert_eq!(explicit_rule.severity, "error");

        let legacy_rules: Vec<&CompiledGuardRule> = promoted_pack
            .rules
            .iter()
            .filter(|r| r.rule_id.starts_with("legacy."))
            .collect();
        assert_eq!(legacy_rules.len(), 3);
        assert!(legacy_rules.iter().all(|r| r.severity == "warning"));
        assert!(legacy_rules.iter().any(|r| {
            r.rule_id == "legacy.kamacite.blake3hex"
                && r.scope_glob.as_deref() == Some("config/contracts.ncl")
        }));
        assert!(legacy_rules.iter().any(|r| {
            r.rule_id == "legacy.octet.std_thread_sleep" && r.match_pattern == "std::thread::sleep"
        }));
        assert!(legacy_rules.iter().any(|r| {
            r.rule_id == "legacy.semantic_drift.speculativeworkadmissionbridge_ticket_id"
                && r.match_pattern == "SpeculativeWorkAdmissionBridge::ticket_id"
        }));

        // Opting out of legacy promotion leaves only the explicit error rule.
        let explicit_only = compile_mneme_guards_with_options(&all_entries, false);
        assert_eq!(explicit_only.rules.len(), 1);
        assert_eq!(
            explicit_only.rules.first().map(|r| r.rule_id.as_str()),
            Some("explicit-ban-todo")
        );
        Ok(())
    }
}
