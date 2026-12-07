//! Pure `no_std + alloc` Buildbot-parity scheduler taxonomy, persistent-cursor
//! poller/webhook start convergence, Try/fork capability isolation, and admitted
//! typed step DAG plans.
//!
//! Zero `std`, zero ambient clocks, zero provider imports, and zero untyped
//! mutable global property bags.

// r[impl kiln.ci.sched.taxonomy]
// r[impl kiln.ci.sched.try_isolation]

pub mod step_logs;
mod step_plan;

pub use step_plan::*;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use core::fmt;

use serde::{Deserialize, Serialize};

use crate::monorepo::{ChangedFallback, ChangedFiles};
use crate::paths;
use crate::trigger_filter::{MAX_FILTER_PATTERN_BYTES, MAX_FILTER_PATTERNS};
use crate::types::{
    Alias, AttemptId, BLAKE3_HEX_BYTES, BoundedText, CandidateId, ContentId, CoreResult,
    Diagnostic, EvaluationId, ExternalRef, encode_framed_parts, is_valid_blake3_hex,
};
use crate::untrusted::{ExecutionGrants, TRUSTED_GRANTS, UNTRUSTED_GRANTS};

/// Maximum length in bytes of a scheduler identifier.
pub const MAX_SCHEDULER_ID_BYTES: usize = 128;
/// Maximum length in bytes of an IANA timezone label.
pub const MAX_TIMEZONE_BYTES: usize = 64;
/// Minimum allowed UTC offset in minutes (`UTC-12:00`).
pub const MIN_UTC_OFFSET_MINUTES: i16 = -12 * 60;
/// Maximum allowed UTC offset in minutes (`UTC+14:00`).
pub const MAX_UTC_OFFSET_MINUTES: i16 = 14 * 60;
/// Maximum number of author patterns in a change filter.
pub const MAX_FILTER_AUTHORS: usize = 64;
/// Maximum length in bytes of an author pattern or identifier.
pub const MAX_AUTHOR_BYTES: usize = 128;
/// Maximum number of parameters declared in a `Force` scheduler schema.
pub const MAX_FORCE_PARAMS: usize = 32;
/// Maximum length in bytes of a Force or step property name.
pub const MAX_PARAM_NAME_BYTES: usize = 64;
/// Maximum length in bytes of a Force text parameter value.
pub const MAX_PARAM_STRING_BYTES: usize = 512;
/// Maximum number of allowed values in a `ForceParamType::Choice`.
pub const MAX_FORCE_ENUM_OPTIONS: usize = 32;
/// Maximum number of entries retained in a bounded logical-start ledger.
pub const MAX_START_LEDGER_ENTRIES: usize = 4096;
/// Maximum number of nightly days scanned in a single missed-tick evaluation.
pub const MAX_MISSED_NIGHTLY_SCAN_DAYS: u64 = 366;
/// Grace window in seconds for an on-time scheduled tick under `MissedTickPolicy::Skip`.
pub const ON_TIME_TICK_GRACE_SECS: u64 = 60;
/// Bitmask for all seven days of the week (Monday bit 0 .. Sunday bit 6).
pub const ALL_DAYS_OF_WEEK_MASK: u8 = 0b0111_1111;

const DEDUP_DOMAIN_V1: &[u8] = b"kiln.ci.sched.dedup.v1";
const SECONDS_PER_MINUTE: u64 = 60;
const SECONDS_PER_HOUR: u64 = 3600;
const SECONDS_PER_DAY: u64 = 86_400;

/// Validated, bounded scheduler identifier.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct SchedulerId(BoundedText);

impl SchedulerId {
    /// Construct a validated scheduler identifier.
    pub fn new(value: impl Into<String>) -> CoreResult<Self> {
        let text = BoundedText::new(value, MAX_SCHEDULER_ID_BYTES, "scheduler_id")?;
        if text
            .as_str()
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(Diagnostic::new(
                "invalid_scheduler_id",
                "scheduler_id",
                "scheduler identifier must not contain whitespace or control characters",
            ));
        }
        Ok(Self(text))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// Immutable BLAKE3 hex digest of a `Try` patch payload.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub struct TryPatchDigest(String);

impl TryPatchDigest {
    /// Compute a canonical BLAKE3 digest over raw patch bytes.
    #[must_use]
    pub fn from_patch_bytes(patch: &[u8]) -> Self {
        let hash = blake3::hash(patch);
        Self(hash.to_hex().as_str().to_string())
    }

    /// Parse and validate an existing 64-character lowercase BLAKE3 hex digest.
    pub fn parse(hex: impl Into<String>) -> CoreResult<Self> {
        let value = hex.into();
        if value.len() != BLAKE3_HEX_BYTES
            || !is_valid_blake3_hex(&value)
            || value.bytes().any(|byte| byte.is_ascii_uppercase())
        {
            return Err(Diagnostic::new(
                "invalid_try_patch_digest",
                "try.patch_digest",
                "try patch digest must be 64 lowercase hexadecimal BLAKE3 characters",
            ));
        }
        Ok(Self(value))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Explicit timezone specification for `Periodic` and `Nightly` schedulers.
///
/// Pure core never reads host timezone files; callers supply both the explicit
/// IANA label (for configuration audit/Nickel compilation) and the explicit
/// fixed UTC offset in minutes for deterministic evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeZoneSpec {
    pub iana_label: String,
    pub utc_offset_minutes: i16,
}

impl TimeZoneSpec {
    /// Convenience constructor for UTC.
    #[must_use]
    pub fn utc() -> Self {
        Self {
            iana_label: String::from("UTC"),
            utc_offset_minutes: 0,
        }
    }

    /// Validate label bounds, character set, and UTC offset bounds.
    pub fn admit(&self) -> CoreResult<()> {
        if self.iana_label.is_empty()
            || self.iana_label.len() > MAX_TIMEZONE_BYTES
            || self
                .iana_label
                .bytes()
                .any(|b| !b.is_ascii_graphic() || b.is_ascii_whitespace())
        {
            return Err(Diagnostic::new(
                "invalid_timezone_label",
                "schedule.timezone.iana_label",
                "timezone label must be non-empty ASCII graphic text within 64 bytes",
            ));
        }
        if self.utc_offset_minutes < MIN_UTC_OFFSET_MINUTES
            || self.utc_offset_minutes > MAX_UTC_OFFSET_MINUTES
        {
            return Err(Diagnostic::new(
                "invalid_timezone_offset",
                "schedule.timezone.utc_offset_minutes",
                "timezone UTC offset must be within -720..=+840 minutes",
            ));
        }
        Ok(())
    }
}

/// Policy controlling how missed scheduled windows are handled after downtime.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MissedTickPolicy {
    /// Drop any past scheduled windows missed while offline.
    Skip,
    /// Emit at most one logical start for the single most recent missed window.
    CatchUpLatest,
}

/// Periodic interval schedule with explicit timezone and missed-tick policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PeriodicSchedule {
    pub interval_seconds: u64,
    pub timezone: TimeZoneSpec,
    pub missed_tick_policy: MissedTickPolicy,
}

impl PeriodicSchedule {
    pub fn admit(&self) -> CoreResult<()> {
        if self.interval_seconds == 0 {
            return Err(Diagnostic::new(
                "invalid_periodic_interval",
                "schedule.interval_seconds",
                "periodic interval must be positive",
            ));
        }
        self.timezone.admit()
    }
}

/// Nightly wall-clock schedule in an explicit timezone.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NightlySchedule {
    pub hour: u8,
    pub minute: u8,
    /// Bitmask where bit 0 = Monday .. bit 6 = Sunday; must be non-zero and `<= 0x7F`.
    pub day_of_week_mask: u8,
    pub timezone: TimeZoneSpec,
    pub missed_tick_policy: MissedTickPolicy,
}

impl NightlySchedule {
    pub fn admit(&self) -> CoreResult<()> {
        if self.hour > 23 {
            return Err(Diagnostic::new(
                "invalid_nightly_hour",
                "schedule.hour",
                "nightly hour must be in 0..=23",
            ));
        }
        if self.minute > 59 {
            return Err(Diagnostic::new(
                "invalid_nightly_minute",
                "schedule.minute",
                "nightly minute must be in 0..=59",
            ));
        }
        if self.day_of_week_mask == 0 || (self.day_of_week_mask & !ALL_DAYS_OF_WEEK_MASK) != 0 {
            return Err(Diagnostic::new(
                "invalid_day_of_week_mask",
                "schedule.day_of_week_mask",
                "nightly day_of_week_mask must select at least one day in bits 0..=6",
            ));
        }
        self.timezone.admit()
    }
}

/// Bounded path, branch, and author change filter for Buildbot-parity schedulers.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChangeFilterRule {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub branches: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
}

/// Why a change was excluded by a [`ChangeFilterRule`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeFilterExclusion {
    Branch,
    Author,
    Path,
}

/// Deterministic decision of a [`ChangeFilterRule`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case", deny_unknown_fields)]
pub enum ChangeFilterMatch {
    Matched {
        paths_fallback: Option<ChangedFallback>,
    },
    Excluded {
        by: ChangeFilterExclusion,
    },
}

impl ChangeFilterRule {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.branches.is_empty() && self.paths.is_empty() && self.authors.is_empty()
    }

    pub fn admit(&self) -> CoreResult<()> {
        admit_glob_list("filter.branches", &self.branches, true)?;
        admit_glob_list("filter.paths", &self.paths, false)?;
        if self.authors.len() > MAX_FILTER_AUTHORS {
            return Err(Diagnostic::new(
                "filter_author_bound",
                "filter.authors",
                "author filter list exceeds its named bound",
            ));
        }
        for (idx, author) in self.authors.iter().enumerate() {
            if author.is_empty()
                || author.len() > MAX_AUTHOR_BYTES
                || author.chars().any(char::is_control)
            {
                return Err(Diagnostic::new(
                    "invalid_filter_author",
                    "filter.authors",
                    "author filter entry must be non-empty control-free text within 128 bytes",
                ));
            }
            if self.authors.iter().take(idx).any(|prev| prev == author) {
                return Err(Diagnostic::new(
                    "duplicate_filter_author",
                    "filter.authors",
                    "duplicate author entry in change filter",
                ));
            }
        }
        Ok(())
    }

    /// Evaluate a change against branch, author, and changed-path rules.
    ///
    /// Unknown changed files (`ChangedFiles::Fallback`) never skip a path filter.
    #[must_use]
    pub fn evaluate(
        &self,
        branch: &str,
        author: &str,
        changed: &ChangedFiles,
    ) -> ChangeFilterMatch {
        if !self.branches.is_empty()
            && !self
                .branches
                .iter()
                .any(|pattern| paths::matches(pattern, branch))
        {
            return ChangeFilterMatch::Excluded {
                by: ChangeFilterExclusion::Branch,
            };
        }
        if !self.authors.is_empty() && !self.authors.iter().any(|allowed| allowed == author) {
            return ChangeFilterMatch::Excluded {
                by: ChangeFilterExclusion::Author,
            };
        }
        if !self.paths.is_empty() {
            match changed {
                ChangedFiles::Fallback(fallback) => {
                    return ChangeFilterMatch::Matched {
                        paths_fallback: Some(*fallback),
                    };
                }
                ChangedFiles::Exact(files) => {
                    let matched_path = self
                        .paths
                        .iter()
                        .any(|pattern| files.iter().any(|file| paths::matches(pattern, file)));
                    if !matched_path {
                        return ChangeFilterMatch::Excluded {
                            by: ChangeFilterExclusion::Path,
                        };
                    }
                }
            }
        }
        ChangeFilterMatch::Matched {
            paths_fallback: None,
        }
    }
}

fn admit_glob_list(field: &'static str, patterns: &[String], is_ref: bool) -> CoreResult<()> {
    if patterns.len() > MAX_FILTER_PATTERNS {
        return Err(Diagnostic::new(
            "filter_pattern_bound",
            field,
            "filter pattern count exceeds its named bound",
        ));
    }
    for (idx, pattern) in patterns.iter().enumerate() {
        if pattern.is_empty() || pattern.len() > MAX_FILTER_PATTERN_BYTES {
            return Err(Diagnostic::new(
                "invalid_filter_pattern",
                field,
                "filter pattern length outside 1..=256 bytes",
            ));
        }
        if pattern.starts_with('!') || pattern.contains('+') || !paths::valid_pattern(pattern) {
            return Err(Diagnostic::new(
                "unsupported_filter_pattern",
                field,
                "pattern must use `*`, `?`, and whole-segment `**` only",
            ));
        }
        if is_ref
            && pattern
                .chars()
                .any(|ch| ch.is_whitespace() || matches!(ch, '~' | '^' | ':'))
        {
            return Err(Diagnostic::new(
                "invalid_ref_pattern",
                field,
                "branch pattern contains characters forbidden in Git refs",
            ));
        }
        if patterns.iter().take(idx).any(|prev| prev == pattern) {
            return Err(Diagnostic::new(
                "duplicate_filter_pattern",
                field,
                "duplicate pattern in filter list",
            ));
        }
    }
    Ok(())
}

/// Typed parameter constraint for a `Force` scheduler.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ForceParamType {
    Bool,
    Int {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<i64>,
    },
    Text {
        max_bytes: usize,
        non_empty: bool,
    },
    Choice {
        allowed: Vec<String>,
    },
}

/// Typed value supplied to a `Force` scheduler.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum ForceParamValue {
    Bool(bool),
    Int(i64),
    Text(String),
    Choice(String),
}

impl ForceParamValue {
    #[must_use]
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Bool(_) => "bool",
            Self::Int(_) => "int",
            Self::Text(_) => "text",
            Self::Choice(_) => "choice",
        }
    }
}

/// Declaration of one typed parameter on a `Force` scheduler.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForceParamSpec {
    pub name: String,
    pub param_type: ForceParamType,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<ForceParamValue>,
}

/// Schema checked at both configuration admission and `Force` trigger submission.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForceParamSchema {
    pub params: Vec<ForceParamSpec>,
}

impl ForceParamSchema {
    pub fn admit(&self) -> CoreResult<()> {
        if self.params.len() > MAX_FORCE_PARAMS {
            return Err(Diagnostic::new(
                "force_param_count_exceeded",
                "force.schema.params",
                "force schema parameter count exceeds its named bound",
            ));
        }
        let mut seen = BTreeSet::new();
        for spec in &self.params {
            validate_param_name(&spec.name, "force.schema.params.name")?;
            if !seen.insert(spec.name.as_str()) {
                return Err(Diagnostic::new(
                    "duplicate_force_param",
                    "force.schema.params.name",
                    "force schema contains duplicate parameter names",
                ));
            }
            validate_force_param_type(&spec.param_type)?;
            if let Some(default_val) = &spec.default {
                validate_force_value(&spec.param_type, default_val)?;
            }
        }
        Ok(())
    }

    /// Validate supplied `Force` parameters against this schema.
    ///
    /// Rejects unknown parameters, mistyped values, out-of-range ints,
    /// invalid choices, and missing required parameters with no default.
    pub fn validate_inputs(
        &self,
        provided: &BTreeMap<String, ForceParamValue>,
    ) -> CoreResult<BTreeMap<String, ForceParamValue>> {
        self.admit()?;
        let mut declared = BTreeMap::new();
        for spec in &self.params {
            declared.insert(spec.name.as_str(), spec);
        }
        for key in provided.keys() {
            if !declared.contains_key(key.as_str()) {
                return Err(Diagnostic::new(
                    "unknown_force_param",
                    "force.inputs",
                    "force request contains an undeclared parameter",
                ));
            }
        }
        let mut resolved = BTreeMap::new();
        for spec in &self.params {
            if let Some(value) = provided.get(&spec.name) {
                validate_force_value(&spec.param_type, value)?;
                resolved.insert(spec.name.clone(), value.clone());
            } else if let Some(default_val) = &spec.default {
                resolved.insert(spec.name.clone(), default_val.clone());
            } else if spec.required {
                return Err(Diagnostic::new(
                    "missing_required_force_param",
                    "force.inputs",
                    "force request omits a required parameter",
                ));
            }
        }
        Ok(resolved)
    }
}

fn validate_param_name(name: &str, field: &'static str) -> CoreResult<()> {
    if name.is_empty()
        || name.len() > MAX_PARAM_NAME_BYTES
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err(Diagnostic::new(
            "invalid_param_name",
            field,
            "parameter name must be non-empty ASCII alphanumeric/`_`/`-` within 64 bytes",
        ));
    }
    Ok(())
}

fn validate_force_param_type(param_type: &ForceParamType) -> CoreResult<()> {
    match param_type {
        ForceParamType::Bool => Ok(()),
        ForceParamType::Int { min, max } => {
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                return Err(Diagnostic::new(
                    "invalid_int_range",
                    "force.schema.param_type",
                    "integer parameter minimum exceeds maximum",
                ));
            }
            Ok(())
        }
        ForceParamType::Text { max_bytes, .. } => {
            if *max_bytes == 0 || *max_bytes > MAX_PARAM_STRING_BYTES {
                return Err(Diagnostic::new(
                    "invalid_text_bound",
                    "force.schema.param_type",
                    "text parameter max_bytes must be within 1..=512",
                ));
            }
            Ok(())
        }
        ForceParamType::Choice { allowed } => {
            if allowed.is_empty() || allowed.len() > MAX_FORCE_ENUM_OPTIONS {
                return Err(Diagnostic::new(
                    "invalid_choice_options",
                    "force.schema.param_type",
                    "choice parameter must declare between 1 and 32 allowed options",
                ));
            }
            let mut seen = BTreeSet::new();
            for option in allowed {
                if option.is_empty()
                    || option.len() > MAX_PARAM_STRING_BYTES
                    || option.chars().any(char::is_control)
                {
                    return Err(Diagnostic::new(
                        "invalid_choice_option",
                        "force.schema.param_type",
                        "choice option must be non-empty control-free text within 512 bytes",
                    ));
                }
                if !seen.insert(option.as_str()) {
                    return Err(Diagnostic::new(
                        "duplicate_choice_option",
                        "force.schema.param_type",
                        "choice parameter contains duplicate options",
                    ));
                }
            }
            Ok(())
        }
    }
}

fn validate_force_value(param_type: &ForceParamType, value: &ForceParamValue) -> CoreResult<()> {
    match (param_type, value) {
        (ForceParamType::Bool, ForceParamValue::Bool(_)) => Ok(()),
        (ForceParamType::Int { min, max }, ForceParamValue::Int(number)) => {
            if let Some(lo) = min
                && number < lo
            {
                return Err(Diagnostic::new(
                    "force_param_below_min",
                    "force.inputs",
                    "integer parameter value is below its declared minimum",
                ));
            }
            if let Some(hi) = max
                && number > hi
            {
                return Err(Diagnostic::new(
                    "force_param_above_max",
                    "force.inputs",
                    "integer parameter value exceeds its declared maximum",
                ));
            }
            Ok(())
        }
        (
            ForceParamType::Text {
                max_bytes,
                non_empty,
            },
            ForceParamValue::Text(text),
        ) => {
            if *non_empty && text.is_empty() {
                return Err(Diagnostic::new(
                    "force_param_empty_text",
                    "force.inputs",
                    "text parameter must not be empty",
                ));
            }
            if text.len() > *max_bytes || text.chars().any(char::is_control) {
                return Err(Diagnostic::new(
                    "force_param_invalid_text",
                    "force.inputs",
                    "text parameter exceeds max_bytes or contains control characters",
                ));
            }
            Ok(())
        }
        (ForceParamType::Choice { allowed }, ForceParamValue::Choice(choice)) => {
            if !allowed.iter().any(|opt| opt == choice) {
                return Err(Diagnostic::new(
                    "force_param_invalid_choice",
                    "force.inputs",
                    "choice parameter value is not in the declared option set",
                ));
            }
            Ok(())
        }
        (
            ForceParamType::Bool
            | ForceParamType::Int { .. }
            | ForceParamType::Text { .. }
            | ForceParamType::Choice { .. },
            ForceParamValue::Bool(_)
            | ForceParamValue::Int(_)
            | ForceParamValue::Text(_)
            | ForceParamValue::Choice(_),
        ) => Err(Diagnostic::new(
            "force_param_type_mismatch",
            "force.inputs",
            "force parameter value type does not match its declared schema",
        )),
    }
}

/// Nickel-compilable Buildbot-parity scheduler taxonomy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum SchedulerRule {
    SingleBranch {
        branch: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<ChangeFilterRule>,
    },
    AnyBranch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        filter: Option<ChangeFilterRule>,
    },
    ChangeFilter {
        filter: ChangeFilterRule,
    },
    Periodic {
        schedule: PeriodicSchedule,
    },
    Nightly {
        schedule: NightlySchedule,
    },
    Dependent {
        upstream_scheduler: SchedulerId,
        require_green: bool,
    },
    Triggerable {
        trigger_name: Alias,
        require_parent_binding: bool,
    },
    Force {
        schema: ForceParamSchema,
    },
    Try {
        max_patch_bytes: u64,
    },
}

/// Named, typed scheduler definition compiled from Nickel configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulerDefinition {
    pub id: SchedulerId,
    pub rule: SchedulerRule,
}

impl SchedulerDefinition {
    /// Admit a scheduler definition before execution or registration.
    pub fn admit(&self) -> CoreResult<()> {
        match &self.rule {
            SchedulerRule::SingleBranch { branch, filter } => {
                if branch.is_empty()
                    || branch.len() > MAX_FILTER_PATTERN_BYTES
                    || branch.chars().any(|ch| {
                        ch.is_whitespace() || ch.is_control() || matches!(ch, '~' | '^' | ':')
                    })
                {
                    return Err(Diagnostic::new(
                        "invalid_single_branch",
                        "scheduler.branch",
                        "single_branch scheduler requires a valid non-empty branch name",
                    ));
                }
                if let Some(rule) = filter {
                    rule.admit()?;
                }
                Ok(())
            }
            SchedulerRule::AnyBranch { filter } => {
                if let Some(rule) = filter {
                    rule.admit()?;
                }
                Ok(())
            }
            SchedulerRule::ChangeFilter { filter } => {
                if filter.is_empty() {
                    return Err(Diagnostic::new(
                        "empty_change_filter",
                        "scheduler.filter",
                        "change_filter scheduler must declare at least one filter predicate",
                    ));
                }
                filter.admit()
            }
            SchedulerRule::Periodic { schedule } => schedule.admit(),
            SchedulerRule::Nightly { schedule } => schedule.admit(),
            SchedulerRule::Dependent {
                upstream_scheduler, ..
            } => {
                if *upstream_scheduler == self.id {
                    return Err(Diagnostic::new(
                        "self_dependent_scheduler",
                        "scheduler.upstream_scheduler",
                        "dependent scheduler cannot depend on itself",
                    ));
                }
                Ok(())
            }
            SchedulerRule::Triggerable { .. } => Ok(()),
            SchedulerRule::Force { schema } => schema.admit(),
            SchedulerRule::Try { max_patch_bytes } => {
                if *max_patch_bytes == 0 {
                    return Err(Diagnostic::new(
                        "invalid_try_patch_bound",
                        "scheduler.max_patch_bytes",
                        "try scheduler requires a positive max_patch_bytes bound",
                    ));
                }
                Ok(())
            }
        }
    }
}

/// Exact parent evaluation and candidate identity binding a `Dependent` or
/// `Triggerable` downstream start.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParentResultIdentity {
    pub upstream_scheduler: SchedulerId,
    pub evaluation_id: EvaluationId,
    pub candidate_id: CandidateId,
    pub succeeded: bool,
}

/// Admit a `Dependent` scheduler invocation bound to an exact parent result identity.
pub fn admit_dependent_trigger(
    definition: &SchedulerDefinition,
    parent: &ParentResultIdentity,
) -> CoreResult<DedupKey> {
    definition.admit()?;
    let SchedulerRule::Dependent {
        upstream_scheduler,
        require_green,
    } = &definition.rule
    else {
        return Err(Diagnostic::new(
            "scheduler_kind_mismatch",
            "scheduler.rule",
            "expected a dependent scheduler definition",
        ));
    };
    if parent.upstream_scheduler != *upstream_scheduler {
        return Err(Diagnostic::new(
            "upstream_scheduler_mismatch",
            "parent.upstream_scheduler",
            "parent result originated from a different upstream scheduler",
        ));
    }
    if *require_green && !parent.succeeded {
        return Err(Diagnostic::new(
            "upstream_result_not_green",
            "parent.succeeded",
            "dependent scheduler requires a green parent result",
        ));
    }
    DedupKey::derive(
        definition.id.clone(),
        DedupWindowOrRev::ParentResult {
            evaluation_id: parent.evaluation_id.clone(),
            candidate_id: parent.candidate_id.clone(),
        },
    )
}

/// Admit a `Try` trigger bound to an immutable base candidate and patch digest.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TryTriggerRequest {
    pub base_candidate_id: CandidateId,
    pub patch_digest: TryPatchDigest,
    pub patch_bytes_len: u64,
}

/// Admission result for a `Try` trigger, pinned to [`CapabilityTier::UntrustedTryOrFork`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedTryTrigger {
    pub dedup_key: DedupKey,
    pub base_candidate_id: CandidateId,
    pub patch_digest: TryPatchDigest,
    pub capability_tier: CapabilityTier,
}

pub fn admit_try_trigger(
    definition: &SchedulerDefinition,
    request: &TryTriggerRequest,
) -> CoreResult<AdmittedTryTrigger> {
    definition.admit()?;
    let SchedulerRule::Try { max_patch_bytes } = definition.rule else {
        return Err(Diagnostic::new(
            "scheduler_kind_mismatch",
            "scheduler.rule",
            "expected a try scheduler definition",
        ));
    };
    if request.patch_bytes_len == 0 || request.patch_bytes_len > max_patch_bytes {
        return Err(Diagnostic::new(
            "try_patch_size_bound",
            "try.patch_bytes_len",
            "try patch size is zero or exceeds scheduler max_patch_bytes",
        ));
    }
    // Revalidate hex digest in case it arrived over serde.
    let validated_digest = TryPatchDigest::parse(request.patch_digest.as_str())?;
    let dedup_key = DedupKey::derive(
        definition.id.clone(),
        DedupWindowOrRev::TryPatch {
            base_candidate_id: request.base_candidate_id.clone(),
            patch_digest: validated_digest.clone(),
        },
    )?;
    Ok(AdmittedTryTrigger {
        dedup_key,
        base_candidate_id: request.base_candidate_id.clone(),
        patch_digest: validated_digest,
        capability_tier: CapabilityTier::UntrustedTryOrFork,
    })
}

/// Second half of the canonical deduplication key `(scheduler_id, window_or_rev)`.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DedupWindowOrRev {
    Revision {
        revision: String,
    },
    Window {
        window_epoch_secs: u64,
    },
    ParentResult {
        evaluation_id: EvaluationId,
        candidate_id: CandidateId,
    },
    TryPatch {
        base_candidate_id: CandidateId,
        patch_digest: TryPatchDigest,
    },
    ForceRequest {
        candidate_id: CandidateId,
        request_nonce: String,
    },
}

/// Deterministic deduplication key `(scheduler_id, window_or_rev)` hashed with BLAKE3.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DedupKey {
    pub scheduler_id: SchedulerId,
    pub window_or_rev: DedupWindowOrRev,
    pub digest: ContentId,
}

impl DedupKey {
    /// Derive a canonical, collision-resistant BLAKE3 dedup key.
    pub fn derive(scheduler_id: SchedulerId, window_or_rev: DedupWindowOrRev) -> CoreResult<Self> {
        let encoded = match &window_or_rev {
            DedupWindowOrRev::Revision { revision } => {
                if revision.is_empty() || revision.chars().any(char::is_control) {
                    return Err(Diagnostic::new(
                        "invalid_dedup_revision",
                        "dedup.revision",
                        "dedup revision must be non-empty control-free text",
                    ));
                }
                encode_framed_parts(
                    DEDUP_DOMAIN_V1,
                    &[
                        scheduler_id.as_str().as_bytes(),
                        b"revision",
                        revision.as_bytes(),
                    ],
                )?
            }
            DedupWindowOrRev::Window { window_epoch_secs } => {
                let bytes = window_epoch_secs.to_be_bytes();
                encode_framed_parts(
                    DEDUP_DOMAIN_V1,
                    &[scheduler_id.as_str().as_bytes(), b"window", &bytes],
                )?
            }
            DedupWindowOrRev::ParentResult {
                evaluation_id,
                candidate_id,
            } => encode_framed_parts(
                DEDUP_DOMAIN_V1,
                &[
                    scheduler_id.as_str().as_bytes(),
                    b"parent_result",
                    evaluation_id.as_str().as_bytes(),
                    candidate_id.as_str().as_bytes(),
                ],
            )?,
            DedupWindowOrRev::TryPatch {
                base_candidate_id,
                patch_digest,
            } => encode_framed_parts(
                DEDUP_DOMAIN_V1,
                &[
                    scheduler_id.as_str().as_bytes(),
                    b"try_patch",
                    base_candidate_id.as_str().as_bytes(),
                    patch_digest.as_str().as_bytes(),
                ],
            )?,
            DedupWindowOrRev::ForceRequest {
                candidate_id,
                request_nonce,
            } => {
                if request_nonce.is_empty() || request_nonce.chars().any(char::is_control) {
                    return Err(Diagnostic::new(
                        "invalid_force_nonce",
                        "dedup.request_nonce",
                        "force request nonce must be non-empty control-free text",
                    ));
                }
                encode_framed_parts(
                    DEDUP_DOMAIN_V1,
                    &[
                        scheduler_id.as_str().as_bytes(),
                        b"force_request",
                        candidate_id.as_str().as_bytes(),
                        request_nonce.as_bytes(),
                    ],
                )?
            }
        };
        let hash = blake3::hash(&encoded);
        let digest = ContentId::from_blake3_hex(hash.to_hex().as_str())?;
        Ok(Self {
            scheduler_id,
            window_or_rev,
            digest,
        })
    }
}

/// Pure result of evaluating due and missed scheduled windows.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledTickDecision {
    /// Canonical UTC window timestamps (seconds since UNIX epoch) that should fire now.
    pub due_windows: Vec<u64>,
    /// Number of scheduled windows skipped without starting a run.
    pub skipped_windows: u64,
}

/// Evaluate periodic ticks strictly within `(last_observed_utc_secs, now_utc_secs]`.
///
/// Windows are aligned to `interval_seconds` in local timezone coordinates.
pub fn evaluate_periodic_ticks(
    schedule: &PeriodicSchedule,
    last_observed_utc_secs: u64,
    now_utc_secs: u64,
) -> CoreResult<ScheduledTickDecision> {
    schedule.admit()?;
    if now_utc_secs < last_observed_utc_secs {
        return Err(Diagnostic::new(
            "clock_regression",
            "schedule.now_utc_secs",
            "observed time regressed before last_observed_utc_secs",
        ));
    }
    let offset_secs = i64::from(schedule.timezone.utc_offset_minutes).saturating_mul(60);
    let interval = schedule.interval_seconds;
    let last_local = i128::from(last_observed_utc_secs).saturating_add(i128::from(offset_secs));
    let now_local = i128::from(now_utc_secs).saturating_add(i128::from(offset_secs));
    let interval_i = i128::from(interval);

    let last_slot = last_local.div_euclid(interval_i);
    let now_slot = now_local.div_euclid(interval_i);
    if now_slot <= last_slot {
        return Ok(ScheduledTickDecision {
            due_windows: Vec::new(),
            skipped_windows: 0,
        });
    }
    let total_crossed = u64::try_from(now_slot.saturating_sub(last_slot)).unwrap_or(u64::MAX);
    let latest_local = now_slot.saturating_mul(interval_i);
    let latest_utc_i = latest_local.saturating_sub(i128::from(offset_secs));
    let latest_utc = u64::try_from(latest_utc_i).map_err(|_| {
        Diagnostic::new(
            "window_underflow",
            "schedule.window",
            "computed periodic window precedes UNIX epoch",
        )
    })?;

    Ok(apply_missed_tick_policy(
        schedule.missed_tick_policy,
        total_crossed,
        latest_utc,
        now_utc_secs,
    ))
}

/// Evaluate nightly ticks strictly within `(last_observed_utc_secs, now_utc_secs]`.
pub fn evaluate_nightly_ticks(
    schedule: &NightlySchedule,
    last_observed_utc_secs: u64,
    now_utc_secs: u64,
) -> CoreResult<ScheduledTickDecision> {
    schedule.admit()?;
    if now_utc_secs < last_observed_utc_secs {
        return Err(Diagnostic::new(
            "clock_regression",
            "schedule.now_utc_secs",
            "observed time regressed before last_observed_utc_secs",
        ));
    }
    let offset_secs = i128::from(schedule.timezone.utc_offset_minutes).saturating_mul(60);
    let last_local = i128::from(last_observed_utc_secs).saturating_add(offset_secs);
    let now_local = i128::from(now_utc_secs).saturating_add(offset_secs);

    let start_day = last_local.div_euclid(i128::from(SECONDS_PER_DAY));
    let end_day = now_local.div_euclid(i128::from(SECONDS_PER_DAY));
    let span_days = u64::try_from(end_day.saturating_sub(start_day)).unwrap_or(u64::MAX);
    if span_days > MAX_MISSED_NIGHTLY_SCAN_DAYS {
        return Err(Diagnostic::new(
            "nightly_scan_bound_exceeded",
            "schedule.scan_span",
            "elapsed interval exceeds bounded 366-day nightly evaluation window",
        ));
    }

    let time_of_day_secs = i128::from(schedule.hour)
        .saturating_mul(i128::from(SECONDS_PER_HOUR))
        .saturating_add(i128::from(schedule.minute).saturating_mul(i128::from(SECONDS_PER_MINUTE)));

    let mut total_crossed: u64 = 0;
    let mut latest_utc: Option<u64> = None;

    for day in start_day..=end_day {
        // 1970-01-01 (day 0) was Thursday (bit 3 in Monday=0..Sunday=6).
        let weekday = u8::try_from(day.saturating_add(3).rem_euclid(7)).unwrap_or(0);
        let mask_bit = 1_u8 << weekday;
        if (schedule.day_of_week_mask & mask_bit) == 0 {
            continue;
        }
        let candidate_local = day
            .saturating_mul(i128::from(SECONDS_PER_DAY))
            .saturating_add(time_of_day_secs);
        if candidate_local > last_local && candidate_local <= now_local {
            let candidate_utc_i = candidate_local.saturating_sub(offset_secs);
            let candidate_utc = u64::try_from(candidate_utc_i).map_err(|_| {
                Diagnostic::new(
                    "window_underflow",
                    "schedule.window",
                    "computed nightly window precedes UNIX epoch",
                )
            })?;
            total_crossed = total_crossed.saturating_add(1);
            latest_utc = Some(candidate_utc);
        }
    }

    let Some(latest) = latest_utc else {
        return Ok(ScheduledTickDecision {
            due_windows: Vec::new(),
            skipped_windows: 0,
        });
    };

    Ok(apply_missed_tick_policy(
        schedule.missed_tick_policy,
        total_crossed,
        latest,
        now_utc_secs,
    ))
}

fn apply_missed_tick_policy(
    policy: MissedTickPolicy,
    total_crossed: u64,
    latest_utc: u64,
    now_utc_secs: u64,
) -> ScheduledTickDecision {
    match policy {
        MissedTickPolicy::Skip => {
            if now_utc_secs.saturating_sub(latest_utc) < ON_TIME_TICK_GRACE_SECS {
                ScheduledTickDecision {
                    due_windows: vec![latest_utc],
                    skipped_windows: total_crossed.saturating_sub(1),
                }
            } else {
                ScheduledTickDecision {
                    due_windows: Vec::new(),
                    skipped_windows: total_crossed,
                }
            }
        }
        MissedTickPolicy::CatchUpLatest => ScheduledTickDecision {
            due_windows: vec![latest_utc],
            skipped_windows: total_crossed.saturating_sub(1),
        },
    }
}

/// Origin of a trigger delivery converging onto one deduplicated logical start.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "origin", rename_all = "snake_case", deny_unknown_fields)]
pub enum DeliveryOrigin {
    Webhook { delivery_id: String },
    Poller { cursor: PollerCursor },
    ScheduledTick { window_epoch_secs: u64 },
    ManualForce { actor: String },
    DependentParent { evaluation_id: EvaluationId },
    TrySubmission { patch_digest: TryPatchDigest },
}

/// Persistent cursor state owned by a change poller.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollerCursor {
    pub repository: ExternalRef,
    pub ref_name: String,
    pub last_seen_revision: String,
    pub sequence: u64,
}

impl PollerCursor {
    pub fn admit(&self) -> CoreResult<()> {
        if self.ref_name.is_empty()
            || self.ref_name.len() > MAX_FILTER_PATTERN_BYTES
            || self.ref_name.chars().any(char::is_control)
        {
            return Err(Diagnostic::new(
                "invalid_poller_ref",
                "poller_cursor.ref_name",
                "poller cursor ref_name must be non-empty control-free text",
            ));
        }
        if self.last_seen_revision.is_empty()
            || self.last_seen_revision.len() > MAX_FILTER_PATTERN_BYTES
            || self.last_seen_revision.chars().any(char::is_control)
        {
            return Err(Diagnostic::new(
                "invalid_poller_revision",
                "poller_cursor.last_seen_revision",
                "poller cursor last_seen_revision must be non-empty control-free text",
            ));
        }
        Ok(())
    }
}

/// Capability isolation tier assigned at trigger admission.
///
/// Try and untrusted fork runs are unconditionally assigned
/// [`CapabilityTier::UntrustedTryOrFork`] and can never obtain publish
/// credentials or authorize production effects.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CapabilityTier {
    TrustedCanonical,
    UntrustedTryOrFork,
}

impl CapabilityTier {
    /// Execution grants bound to this capability tier.
    #[must_use]
    pub const fn execution_grants(self) -> ExecutionGrants {
        match self {
            Self::TrustedCanonical => TRUSTED_GRANTS,
            Self::UntrustedTryOrFork => UNTRUSTED_GRANTS,
        }
    }

    #[must_use]
    pub const fn may_obtain_publish_credentials(self) -> bool {
        match self {
            Self::TrustedCanonical => true,
            Self::UntrustedTryOrFork => false,
        }
    }

    #[must_use]
    pub const fn may_authorize_production_effects(self) -> bool {
        match self {
            Self::TrustedCanonical => true,
            Self::UntrustedTryOrFork => false,
        }
    }
}

/// Derive the mandatory capability tier for a scheduler rule and fork status.
#[must_use]
pub const fn derive_capability_tier(rule: &SchedulerRule, is_fork: bool) -> CapabilityTier {
    if is_fork {
        return CapabilityTier::UntrustedTryOrFork;
    }
    match rule {
        SchedulerRule::Try { .. } => CapabilityTier::UntrustedTryOrFork,
        SchedulerRule::SingleBranch { .. }
        | SchedulerRule::AnyBranch { .. }
        | SchedulerRule::ChangeFilter { .. }
        | SchedulerRule::Periodic { .. }
        | SchedulerRule::Nightly { .. }
        | SchedulerRule::Dependent { .. }
        | SchedulerRule::Triggerable { .. }
        | SchedulerRule::Force { .. } => CapabilityTier::TrustedCanonical,
    }
}

/// Incoming trigger start request prior to deduplication.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogicalStartRequest {
    pub dedup_key: DedupKey,
    pub candidate_id: CandidateId,
    pub origin: DeliveryOrigin,
    pub capability_tier: CapabilityTier,
}

/// Durable record of one deduplicated logical start.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdmittedLogicalStart {
    pub logical_start_id: ContentId,
    pub dedup_key: DedupKey,
    pub candidate_id: CandidateId,
    pub capability_tier: CapabilityTier,
    pub origins: Vec<DeliveryOrigin>,
}

/// Outcome of submitting a trigger delivery to [`LogicalStartLedger`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum StartAdmissionOutcome {
    Admitted(AdmittedLogicalStart),
    Deduplicated {
        logical_start_id: ContentId,
        observed_origins: usize,
    },
}

/// Pure bounded state machine converging poller cursors, webhooks, and scheduled
/// ticks onto one deduplicated logical start per [`DedupKey`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LogicalStartLedger {
    max_entries: usize,
    starts: BTreeMap<ContentId, AdmittedLogicalStart>,
    poller_cursors: BTreeMap<(ExternalRef, String), PollerCursor>,
}

impl LogicalStartLedger {
    /// Construct a bounded ledger (capped at [`MAX_START_LEDGER_ENTRIES`]).
    pub fn new(max_entries: usize) -> CoreResult<Self> {
        if max_entries == 0 || max_entries > MAX_START_LEDGER_ENTRIES {
            return Err(Diagnostic::new(
                "invalid_ledger_bound",
                "ledger.max_entries",
                "ledger max_entries must be within 1..=4096",
            ));
        }
        Ok(Self {
            max_entries,
            starts: BTreeMap::new(),
            poller_cursors: BTreeMap::new(),
        })
    }

    /// Persist a monotonic poller cursor advance, rejecting stale regressions.
    pub fn advance_poller_cursor(&mut self, next: PollerCursor) -> CoreResult<()> {
        next.admit()?;
        let key = (next.repository.clone(), next.ref_name.clone());
        if let Some(existing) = self.poller_cursors.get(&key)
            && next.sequence < existing.sequence
        {
            return Err(Diagnostic::new(
                "poller_cursor_regression",
                "poller_cursor.sequence",
                "poller cursor sequence regressed behind persisted cursor",
            ));
        }
        if !self.poller_cursors.contains_key(&key) && self.poller_cursors.len() >= self.max_entries
        {
            return Err(Diagnostic::new(
                "poller_cursor_capacity_exceeded",
                "ledger.poller_cursors",
                "poller cursor table reached its named bound",
            ));
        }
        self.poller_cursors.insert(key, next);
        Ok(())
    }

    #[must_use]
    pub fn poller_cursor(&self, repository: &ExternalRef, ref_name: &str) -> Option<&PollerCursor> {
        self.poller_cursors
            .get(&(repository.clone(), ref_name.to_string()))
    }

    /// Admit or deduplicate a trigger delivery onto one logical start.
    pub fn admit_start(
        &mut self,
        request: LogicalStartRequest,
    ) -> CoreResult<StartAdmissionOutcome> {
        // Re-derive digest so a forged or mismatched dedup digest cannot bypass dedup.
        let canonical = DedupKey::derive(
            request.dedup_key.scheduler_id.clone(),
            request.dedup_key.window_or_rev.clone(),
        )?;
        if canonical.digest != request.dedup_key.digest {
            return Err(Diagnostic::new(
                "dedup_digest_mismatch",
                "start.dedup_key.digest",
                "supplied dedup digest does not match canonical derivation",
            ));
        }
        if let DeliveryOrigin::Poller { cursor } = &request.origin {
            self.advance_poller_cursor(cursor.clone())?;
        }
        if let Some(existing) = self.starts.get_mut(&canonical.digest) {
            if existing.candidate_id != request.candidate_id {
                return Err(Diagnostic::new(
                    "dedup_candidate_conflict",
                    "start.candidate_id",
                    "duplicate delivery for the same dedup key named a different candidate",
                ));
            }
            if !existing.origins.contains(&request.origin) {
                existing.origins.push(request.origin);
            }
            return Ok(StartAdmissionOutcome::Deduplicated {
                logical_start_id: existing.logical_start_id.clone(),
                observed_origins: existing.origins.len(),
            });
        }
        if self.starts.len() >= self.max_entries {
            return Err(Diagnostic::new(
                "start_ledger_capacity_exceeded",
                "ledger.starts",
                "logical start ledger reached its named bound",
            ));
        }
        let admitted = AdmittedLogicalStart {
            logical_start_id: canonical.digest.clone(),
            dedup_key: canonical.clone(),
            candidate_id: request.candidate_id,
            capability_tier: request.capability_tier,
            origins: vec![request.origin],
        };
        self.starts.insert(canonical.digest, admitted.clone());
        Ok(StartAdmissionOutcome::Admitted(admitted))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.starts.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.starts.is_empty()
    }
}

/// Explicit distinction between rebuilding an exact candidate vs resolving
/// a moving branch/ref head.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum ManualTriggerAction {
    /// Re-run the exact same immutable `CandidateId` under a brand-new `AttemptId`.
    Rebuild {
        existing_candidate_id: CandidateId,
        prior_attempt_id: AttemptId,
        next_attempt_id: AttemptId,
    },
    /// Resolve `ref_name` freshly; creates a new `CandidateId` whenever the head moved.
    BuildHead {
        ref_name: String,
        previous_candidate_id: Option<CandidateId>,
        resolved_head_revision: String,
        resolved_candidate_id: CandidateId,
        next_attempt_id: AttemptId,
    },
}

/// Admitted resolution of a [`ManualTriggerAction`].
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManualStartResolution {
    pub candidate_id: CandidateId,
    pub attempt_id: AttemptId,
    pub parent_attempt_id: Option<AttemptId>,
    pub reused_candidate: bool,
    pub created_new_candidate: bool,
    pub resolved_revision: Option<String>,
}

/// Enforce Rebuild vs BuildHead semantics deterministically.
pub fn resolve_manual_action(action: &ManualTriggerAction) -> CoreResult<ManualStartResolution> {
    match action {
        ManualTriggerAction::Rebuild {
            existing_candidate_id,
            prior_attempt_id,
            next_attempt_id,
        } => {
            if next_attempt_id == prior_attempt_id {
                return Err(Diagnostic::new(
                    "rebuild_reuses_attempt_id",
                    "rebuild.next_attempt_id",
                    "rebuild must allocate a fresh AttemptId on the existing CandidateId",
                ));
            }
            Ok(ManualStartResolution {
                candidate_id: existing_candidate_id.clone(),
                attempt_id: next_attempt_id.clone(),
                parent_attempt_id: Some(prior_attempt_id.clone()),
                reused_candidate: true,
                created_new_candidate: false,
                resolved_revision: None,
            })
        }
        ManualTriggerAction::BuildHead {
            ref_name,
            previous_candidate_id,
            resolved_head_revision,
            resolved_candidate_id,
            next_attempt_id,
        } => {
            if ref_name.is_empty() || ref_name.chars().any(char::is_control) {
                return Err(Diagnostic::new(
                    "invalid_build_head_ref",
                    "build_head.ref_name",
                    "build_head requires a valid non-empty reference name",
                ));
            }
            if resolved_head_revision.is_empty()
                || resolved_head_revision.chars().any(char::is_control)
            {
                return Err(Diagnostic::new(
                    "invalid_build_head_revision",
                    "build_head.resolved_head_revision",
                    "build_head requires a resolved head revision",
                ));
            }
            let same_candidate = previous_candidate_id
                .as_ref()
                .is_some_and(|prev| prev == resolved_candidate_id);
            Ok(ManualStartResolution {
                candidate_id: resolved_candidate_id.clone(),
                attempt_id: next_attempt_id.clone(),
                parent_attempt_id: None,
                reused_candidate: same_candidate,
                created_new_candidate: !same_candidate,
                resolved_revision: Some(resolved_head_revision.clone()),
            })
        }
    }
}
impl fmt::Display for CapabilityTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TrustedCanonical => f.write_str("trusted_canonical"),
            Self::UntrustedTryOrFork => f.write_str("untrusted_try_or_fork"),
        }
    }
}

#[cfg(test)]
mod tests;
