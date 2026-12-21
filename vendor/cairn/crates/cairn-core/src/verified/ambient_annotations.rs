//! Pure Metabox v1 / Qualifier v0.8.0 ambient code annotation admission,
//! line-span freshness, causal DAG reduction, declared close policy, and
//! compaction planning.
//!
//! No filesystem, environment, clock, process, or network access occurs here.
//! Declared annotations never authenticate issuers, prove correctness, replace
//! detached cryptographic source review, or discharge formal obligations.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use super::evidence::{blake3_hex, canonical_json};

pub const METABOX_VERSION: &str = "1";
pub const RECORD_TYPE_ANNOTATION: &str = "annotation";
pub const RECORD_TYPE_EPOCH: &str = "epoch";
pub const RECORD_TYPE_PACK: &str = "pack";

pub const REVIEW_PLAN_DOMAIN: &str = "cairn.annotation-review.v1";
pub const COMPACT_PLAN_DOMAIN: &str = "cairn.annotation-compact-plan.v1";

pub const MAX_LINE_BYTES_CEILING: usize = 262_144;
pub const MAX_LOG_BYTES_CEILING: usize = 16 * 1024 * 1024;
pub const MAX_RECORDS_CEILING: usize = 16_384;
pub const MAX_DEPTH_CEILING: usize = 64;
pub const DEFAULT_MAX_LINE_BYTES: usize = 65_536;
pub const DEFAULT_MAX_LOG_BYTES: usize = 1_048_576;
pub const DEFAULT_MAX_RECORDS: usize = 4_096;
pub const DEFAULT_MAX_DEPTH: usize = 32;

pub const NON_CLAIMS: [&str; 3] = [
    "Ambient annotations are declared local observations, not authenticated issuer assertions.",
    "Annotations do not prove code correctness, satisfy formal verification, or replace detached cryptographic source-review.",
    "A waiver or pass annotation grants no lifecycle permission or policy exception.",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmbientClosePolicy {
    pub self_session: bool,
    pub fixed_requires_ref: bool,
    pub decisions: String,
}

impl Default for AmbientClosePolicy {
    fn default() -> Self {
        Self {
            self_session: true,
            fixed_requires_ref: true,
            decisions: "declared-human".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AmbientAnnotationsPolicy {
    pub version: u64,
    pub close: AmbientClosePolicy,
    pub max_line_bytes: usize,
    pub max_log_bytes: usize,
    pub max_records: usize,
    pub max_depth: usize,
}

impl AmbientAnnotationsPolicy {
    pub fn default_local() -> Self {
        Self {
            version: 1,
            close: AmbientClosePolicy::default(),
            max_line_bytes: DEFAULT_MAX_LINE_BYTES,
            max_log_bytes: DEFAULT_MAX_LOG_BYTES,
            max_records: DEFAULT_MAX_RECORDS,
            max_depth: DEFAULT_MAX_DEPTH,
        }
    }

    pub fn from_policy_value(policy_raw: &Value) -> Result<Self, AnnotationError> {
        let Some(section) = policy_raw.get("ambient_annotations") else {
            return Ok(Self::default_local());
        };
        let policy: Self = serde_json::from_value(section.clone()).map_err(|error| {
            AnnotationError::new("annotation.policy.invalid", error.to_string())
        })?;
        policy.validate()?;
        Ok(policy)
    }

    pub fn validate(&self) -> Result<(), AnnotationError> {
        if self.version != 1 {
            return Err(AnnotationError::new(
                "annotation.policy.unsupported_version",
                format!(
                    "unsupported ambient_annotations policy version {}",
                    self.version
                ),
            ));
        }
        if self.close.decisions != "declared-human" {
            return Err(AnnotationError::new(
                "annotation.policy.invalid_decisions",
                format!(
                    "unsupported decisions mode `{}` (expected `declared-human`)",
                    self.close.decisions
                ),
            ));
        }
        if self.max_line_bytes == 0
            || self.max_line_bytes > MAX_LINE_BYTES_CEILING
            || self.max_log_bytes == 0
            || self.max_log_bytes > MAX_LOG_BYTES_CEILING
            || self.max_records == 0
            || self.max_records > MAX_RECORDS_CEILING
            || self.max_depth == 0
            || self.max_depth > MAX_DEPTH_CEILING
        {
            return Err(AnnotationError::new(
                "annotation.policy.bounds",
                "ambient_annotations policy budgets exceed compiled ceilings or are zero",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnnotationError {
    pub class: String,
    pub message: String,
}

impl AnnotationError {
    pub fn new(class: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            class: class.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for AnnotationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.class, self.message)
    }
}

impl std::error::Error for AnnotationError {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    Drifted,
    Missing,
    Unbound,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Span {
    pub start_line: usize,
    pub end_line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_col: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_col: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub content_hash: Option<String>,
}

impl Span {
    pub fn normalize(&mut self) -> Result<(), AnnotationError> {
        if self.start_line == 0 || self.end_line == 0 || self.end_line < self.start_line {
            return Err(AnnotationError::new(
                "annotation.span.invalid",
                "span lines must be positive integers with end_line >= start_line",
            ));
        }
        if self.start_col == Some(0) || self.end_col == Some(0) {
            return Err(AnnotationError::new(
                "annotation.span.invalid",
                "span columns must be positive integers",
            ));
        }
        if self.start_line == self.end_line {
            if let (Some(sc), Some(ec)) = (self.start_col, self.end_col) {
                if ec < sc {
                    return Err(AnnotationError::new(
                        "annotation.span.inverted_columns",
                        "end_col must be >= start_col on single-line span",
                    ));
                }
            }
        }
        if let Some(hash) = &self.content_hash {
            if !is_blake3_hex(hash) {
                return Err(AnnotationError::new(
                    "annotation.span.invalid_hash",
                    "span content_hash must be 64 lowercase hex characters",
                ));
            }
        }
        Ok(())
    }

    pub fn to_normalized_value(&self) -> Value {
        let mut map = Map::new();
        map.insert("end_line".to_string(), json!(self.end_line));
        map.insert("start_line".to_string(), json!(self.start_line));
        if let Some(col) = self.start_col {
            map.insert("start_col".to_string(), json!(col));
        }
        if let Some(col) = self.end_col {
            map.insert("end_col".to_string(), json!(col));
        }
        if let Some(hash) = &self.content_hash {
            map.insert("content_hash".to_string(), json!(hash));
        }
        Value::Object(map)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AnnotationKind {
    Concern,
    Blocker,
    Suggestion,
    Comment,
    Waiver,
    Resolve,
    Alternative,
    Praise,
    Pass,
    Fail,
    Custom(String),
}

impl AnnotationKind {
    pub fn parse(raw: &str) -> Result<Self, AnnotationError> {
        if raw.is_empty()
            || raw.len() > 64
            || !raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(AnnotationError::new(
                "annotation.kind.invalid",
                format!("invalid annotation kind `{raw}`"),
            ));
        }
        Ok(match raw {
            "concern" => Self::Concern,
            "blocker" => Self::Blocker,
            "suggestion" => Self::Suggestion,
            "comment" => Self::Comment,
            "waiver" => Self::Waiver,
            "resolve" => Self::Resolve,
            "alternative" => Self::Alternative,
            "praise" => Self::Praise,
            "pass" => Self::Pass,
            "fail" => Self::Fail,
            other => Self::Custom(other.to_string()),
        })
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Concern => "concern",
            Self::Blocker => "blocker",
            Self::Suggestion => "suggestion",
            Self::Comment => "comment",
            Self::Waiver => "waiver",
            Self::Resolve => "resolve",
            Self::Alternative => "alternative",
            Self::Praise => "praise",
            Self::Pass => "pass",
            Self::Fail => "fail",
            Self::Custom(s) => s.as_str(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionStatus {
    NeedsDecision,
    Decided,
    Deferred,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolveReason {
    Fixed,
    Wontfix,
    Duplicate,
    Invalid,
    Obsolete,
}

impl ResolveReason {
    pub fn parse(raw: &str) -> Result<Self, AnnotationError> {
        match raw {
            "fixed" => Ok(Self::Fixed),
            "wontfix" => Ok(Self::Wontfix),
            "duplicate" => Ok(Self::Duplicate),
            "invalid" => Ok(Self::Invalid),
            "obsolete" => Ok(Self::Obsolete),
            _ => Err(AnnotationError::new(
                "annotation.reason.invalid",
                format!("unknown resolve reason `{raw}`"),
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Fixed => "fixed",
            Self::Wontfix => "wontfix",
            Self::Duplicate => "duplicate",
            Self::Invalid => "invalid",
            Self::Obsolete => "obsolete",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ParsedTags {
    pub session: Option<String>,
    pub depends_on: Vec<String>,
    pub revisit: Vec<String>,
    pub decision_status: Option<DecisionStatus>,
    pub resolve_reason: Option<ResolveReason>,
    pub other_tags: Vec<String>,
}

pub fn parse_tags(tags: &[String]) -> Result<ParsedTags, AnnotationError> {
    let mut parsed = ParsedTags::default();
    for tag in tags {
        if tag.is_empty() || tag.len() > 256 {
            return Err(AnnotationError::new(
                "annotation.tag.invalid",
                "tag must be non-empty and <= 256 bytes",
            ));
        }
        if let Some(session) = tag.strip_prefix("session:") {
            if session.is_empty() {
                return Err(AnnotationError::new(
                    "annotation.tag.invalid",
                    "session tag requires non-empty value",
                ));
            }
            if let Some(prev) = &parsed.session {
                if prev != session {
                    return Err(AnnotationError::new(
                        "annotation.tag.conflict",
                        "multiple conflicting session tags",
                    ));
                }
            } else {
                parsed.session = Some(session.to_string());
            }
        } else if let Some(dep) = tag.strip_prefix("depends-on:") {
            if dep.is_empty() {
                return Err(AnnotationError::new(
                    "annotation.tag.invalid",
                    "depends-on tag requires non-empty value",
                ));
            }
            parsed.depends_on.push(dep.to_string());
        } else if let Some(cond) = tag.strip_prefix("revisit:") {
            if cond.is_empty() {
                return Err(AnnotationError::new(
                    "annotation.tag.invalid",
                    "revisit tag requires non-empty condition",
                ));
            }
            parsed.revisit.push(cond.to_string());
        } else if let Some(status_raw) = tag.strip_prefix("status:") {
            let status = match status_raw {
                "needs-decision" => DecisionStatus::NeedsDecision,
                "decided" => DecisionStatus::Decided,
                "deferred" => DecisionStatus::Deferred,
                _ => {
                    return Err(AnnotationError::new(
                        "annotation.tag.invalid_status",
                        format!("unknown status tag `{tag}`"),
                    ));
                }
            };
            if let Some(prev) = parsed.decision_status {
                if prev != status {
                    return Err(AnnotationError::new(
                        "annotation.tag.contradictory_status",
                        "contradictory status tags on single annotation",
                    ));
                }
            }
            parsed.decision_status = Some(status);
        } else if let Some(reason_raw) = tag.strip_prefix("reason:") {
            let reason = ResolveReason::parse(reason_raw)?;
            if let Some(prev) = parsed.resolve_reason {
                if prev != reason {
                    return Err(AnnotationError::new(
                        "annotation.tag.contradictory_reason",
                        "multiple conflicting reason tags on single annotation",
                    ));
                }
            }
            parsed.resolve_reason = Some(reason);
        } else {
            parsed.other_tags.push(tag.clone());
        }
    }
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmittedAnnotation {
    pub kind: AnnotationKind,
    pub message: String,
    pub span: Option<Span>,
    pub tags: Vec<String>,
    pub parsed_tags: ParsedTags,
    pub references: Option<String>,
    pub supersedes: Option<String>,
    pub git_ref: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaintenanceRecord {
    pub record_type: String,
    pub payload: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RecordDisposition {
    Annotation(Box<AdmittedAnnotation>),
    Maintenance(MaintenanceRecord),
    Opaque { reason: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaboxRecord {
    pub raw_line: String,
    pub metabox: String,
    pub record_type: String,
    pub subject: String,
    pub issuer: String,
    pub issuer_type: Option<String>,
    pub created_at: String,
    pub id: String,
    pub body: Value,
    pub mcf: String,
    pub disposition: RecordDisposition,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogLine {
    Blank(String),
    Comment(String),
    Record(Box<MetaboxRecord>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedLog {
    pub lines: Vec<LogLine>,
    pub raw_bytes_len: usize,
    pub stream_blake3: String,
}

impl ParsedLog {
    pub fn records(&self) -> impl Iterator<Item = &MetaboxRecord> {
        self.lines.iter().filter_map(|line| match line {
            LogLine::Record(record) => Some(record.as_ref()),
            LogLine::Blank(_) | LogLine::Comment(_) => None,
        })
    }
}

pub fn is_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

pub fn is_valid_rfc3339_basic(s: &str) -> bool {
    // Preserve exact timestamp spelling while ensuring basic RFC 3339 structure:
    // YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return false;
    }
    let digits = |idxs: &[usize]| idxs.iter().all(|&i| bytes[i].is_ascii_digit());
    if !digits(&[0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]) {
        return false;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return false;
    }
    let mut pos = 19;
    if pos < bytes.len() && bytes[pos] == b'.' {
        pos += 1;
        let frac_start = pos;
        while pos < bytes.len() && bytes[pos].is_ascii_digit() {
            pos += 1;
        }
        if pos == frac_start {
            return false;
        }
    }
    if pos >= bytes.len() {
        return false;
    }
    match bytes[pos] {
        b'Z' | b'z' => pos + 1 == bytes.len(),
        b'+' | b'-' => {
            pos + 6 == bytes.len()
                && bytes[pos + 1].is_ascii_digit()
                && bytes[pos + 2].is_ascii_digit()
                && bytes[pos + 3] == b':'
                && bytes[pos + 4].is_ascii_digit()
                && bytes[pos + 5].is_ascii_digit()
        }
        _ => false,
    }
}

/// Strict recursive-descent JSON structural validator rejecting duplicate keys
/// (at every nesting level) and excess nesting depth before deserializing.
pub fn parse_json_strict(input: &str, max_depth: usize) -> Result<Value, AnnotationError> {
    struct Scanner<'a> {
        bytes: &'a [u8],
        pos: usize,
        max_depth: usize,
    }

    impl<'a> Scanner<'a> {
        fn skip_ws(&mut self) {
            while self.pos < self.bytes.len()
                && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n')
            {
                self.pos += 1;
            }
        }

        fn scan_value(&mut self, depth: usize) -> Result<(), AnnotationError> {
            if depth > self.max_depth {
                return Err(AnnotationError::new(
                    "annotation.json.excess_depth",
                    format!("JSON nesting depth exceeds max_depth={}", self.max_depth),
                ));
            }
            self.skip_ws();
            if self.pos >= self.bytes.len() {
                return Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "unexpected end of JSON",
                ));
            }
            match self.bytes[self.pos] {
                b'{' => self.scan_object(depth + 1),
                b'[' => self.scan_array(depth + 1),
                b'"' => {
                    let _ = self.scan_string()?;
                    Ok(())
                }
                b't' => self.expect_literal(b"true"),
                b'f' => self.expect_literal(b"false"),
                b'n' => self.expect_literal(b"null"),
                b'-' | b'0'..=b'9' => self.scan_number(),
                _ => Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "unexpected token in JSON",
                )),
            }
        }

        fn expect_literal(&mut self, lit: &[u8]) -> Result<(), AnnotationError> {
            if self.bytes[self.pos..].starts_with(lit) {
                self.pos += lit.len();
                Ok(())
            } else {
                Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "invalid literal in JSON",
                ))
            }
        }

        fn scan_number(&mut self) -> Result<(), AnnotationError> {
            let start = self.pos;
            if self.bytes[self.pos] == b'-' {
                self.pos += 1;
            }
            if self.pos >= self.bytes.len() {
                return Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "invalid number in JSON",
                ));
            }
            if self.bytes[self.pos] == b'0' {
                self.pos += 1;
            } else if self.bytes[self.pos].is_ascii_digit() {
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
            } else {
                return Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "invalid number in JSON",
                ));
            }
            if self.pos < self.bytes.len() && self.bytes[self.pos] == b'.' {
                self.pos += 1;
                let frac_start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                if self.pos == frac_start {
                    return Err(AnnotationError::new(
                        "annotation.json.malformed",
                        "invalid fraction in JSON number",
                    ));
                }
            }
            if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'e' | b'E') {
                self.pos += 1;
                if self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b'+' | b'-') {
                    self.pos += 1;
                }
                let exp_start = self.pos;
                while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_digit() {
                    self.pos += 1;
                }
                if self.pos == exp_start {
                    return Err(AnnotationError::new(
                        "annotation.json.malformed",
                        "invalid exponent in JSON number",
                    ));
                }
            }
            if self.pos == start {
                return Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "empty number in JSON",
                ));
            }
            Ok(())
        }

        fn scan_string(&mut self) -> Result<String, AnnotationError> {
            if self.bytes.get(self.pos) != Some(&b'"') {
                return Err(AnnotationError::new(
                    "annotation.json.malformed",
                    "expected string",
                ));
            }
            let start = self.pos;
            self.pos += 1;
            while self.pos < self.bytes.len() {
                let b = self.bytes[self.pos];
                if b == b'"' {
                    self.pos += 1;
                    let slice =
                        std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|_| {
                            AnnotationError::new(
                                "annotation.json.malformed",
                                "invalid utf-8 string",
                            )
                        })?;
                    return serde_json::from_str::<String>(slice).map_err(|_| {
                        AnnotationError::new("annotation.json.malformed", "invalid JSON string")
                    });
                }
                if b == b'\\' {
                    self.pos += 1;
                    if self.pos >= self.bytes.len() {
                        return Err(AnnotationError::new(
                            "annotation.json.malformed",
                            "unterminated escape",
                        ));
                    }
                    if self.bytes[self.pos] == b'u' {
                        if self.pos + 4 >= self.bytes.len() {
                            return Err(AnnotationError::new(
                                "annotation.json.malformed",
                                "truncated unicode escape",
                            ));
                        }
                        self.pos += 5;
                    } else {
                        self.pos += 1;
                    }
                } else if b < 0x20 {
                    return Err(AnnotationError::new(
                        "annotation.json.malformed",
                        "unescaped control byte in JSON string",
                    ));
                } else {
                    self.pos += 1;
                }
            }
            Err(AnnotationError::new(
                "annotation.json.malformed",
                "unterminated JSON string",
            ))
        }

        fn scan_array(&mut self, next_depth: usize) -> Result<(), AnnotationError> {
            self.pos += 1; // '['
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b']') {
                self.pos += 1;
                return Ok(());
            }
            loop {
                self.scan_value(next_depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b']') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(AnnotationError::new(
                            "annotation.json.malformed",
                            "expected `,` or `]` in JSON array",
                        ));
                    }
                }
            }
        }

        fn scan_object(&mut self, next_depth: usize) -> Result<(), AnnotationError> {
            self.pos += 1; // '{'
            self.skip_ws();
            if self.bytes.get(self.pos) == Some(&b'}') {
                self.pos += 1;
                return Ok(());
            }
            let mut keys = BTreeSet::new();
            loop {
                self.skip_ws();
                let key = self.scan_string()?;
                if !keys.insert(key.clone()) {
                    return Err(AnnotationError::new(
                        "annotation.json.duplicate_key",
                        format!("duplicate JSON key `{key}`"),
                    ));
                }
                self.skip_ws();
                if self.bytes.get(self.pos) != Some(&b':') {
                    return Err(AnnotationError::new(
                        "annotation.json.malformed",
                        "expected `:` after JSON key",
                    ));
                }
                self.pos += 1;
                self.scan_value(next_depth)?;
                self.skip_ws();
                match self.bytes.get(self.pos) {
                    Some(b',') => self.pos += 1,
                    Some(b'}') => {
                        self.pos += 1;
                        return Ok(());
                    }
                    _ => {
                        return Err(AnnotationError::new(
                            "annotation.json.malformed",
                            "expected `,` or `}` in JSON object",
                        ));
                    }
                }
            }
        }
    }

    let mut scanner = Scanner {
        bytes: input.as_bytes(),
        pos: 0,
        max_depth,
    };
    scanner.scan_value(0)?;
    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(AnnotationError::new(
            "annotation.json.malformed",
            "trailing content after JSON value",
        ));
    }
    serde_json::from_str::<Value>(input)
        .map_err(|error| AnnotationError::new("annotation.json.malformed", error.to_string()))
}

/// Format Metabox Canonical Form (MCF) with fixed 8-slot envelope order,
/// `id:""`, optional `issuer_type` omitted when None, and recursively
/// lexicographically sorted `body` object keys (including inside arrays).
fn serialize_json_str(value: &str) -> Result<String, AnnotationError> {
    serde_json::to_string(value)
        .map_err(|err| AnnotationError::new("annotation.metabox.serialize", err.to_string()))
}

pub fn format_metabox_mcf(
    record_type: &str,
    subject: &str,
    issuer: &str,
    issuer_type: Option<&str>,
    created_at: &str,
    body: &Value,
) -> Result<String, AnnotationError> {
    if !body.is_object() {
        return Err(AnnotationError::new(
            "annotation.metabox.invalid_body",
            "Metabox body must be a JSON object",
        ));
    }
    let mut parts = Vec::with_capacity(8);
    parts.push(format!(
        "\"metabox\":{}",
        serialize_json_str(METABOX_VERSION)?
    ));
    parts.push(format!("\"type\":{}", serialize_json_str(record_type)?));
    parts.push(format!("\"subject\":{}", serialize_json_str(subject)?));
    parts.push(format!("\"issuer\":{}", serialize_json_str(issuer)?));
    if let Some(it) = issuer_type {
        parts.push(format!("\"issuer_type\":{}", serialize_json_str(it)?));
    }
    parts.push(format!(
        "\"created_at\":{}",
        serialize_json_str(created_at)?
    ));
    parts.push("\"id\":\"\"".to_string());
    parts.push(format!("\"body\":{}", canonical_json(body)));
    Ok(format!("{{{}}}", parts.join(",")))
}

pub fn serialize_metabox_record(
    record_type: &str,
    subject: &str,
    issuer: &str,
    issuer_type: Option<&str>,
    created_at: &str,
    id: &str,
    body: &Value,
) -> Result<String, AnnotationError> {
    if !body.is_object() {
        return Err(AnnotationError::new(
            "annotation.metabox.invalid_body",
            "Metabox body must be a JSON object",
        ));
    }
    let mut parts = Vec::with_capacity(8);
    parts.push(format!(
        "\"metabox\":{}",
        serialize_json_str(METABOX_VERSION)?
    ));
    parts.push(format!("\"type\":{}", serialize_json_str(record_type)?));
    parts.push(format!("\"subject\":{}", serialize_json_str(subject)?));
    parts.push(format!("\"issuer\":{}", serialize_json_str(issuer)?));
    if let Some(it) = issuer_type {
        parts.push(format!("\"issuer_type\":{}", serialize_json_str(it)?));
    }
    parts.push(format!(
        "\"created_at\":{}",
        serialize_json_str(created_at)?
    ));
    parts.push(format!("\"id\":{}", serialize_json_str(id)?));
    parts.push(format!("\"body\":{}", canonical_json(body)));
    Ok(format!("{{{}}}", parts.join(",")))
}

/// Normalize an annotation body per Qualifier v0.8.0 wire normalization:
/// - `span.end_line` defaults to `span.start_line`
/// - absent columns remain absent
/// - empty `tags` array is omitted
/// - absent optional fields remain omitted
/// - any additional unknown body keys are preserved losslessly
pub fn normalize_annotation_body(
    raw_body: &Map<String, Value>,
) -> Result<(AdmittedAnnotation, Value), AnnotationError> {
    let kind_raw = raw_body
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| AnnotationError::new("annotation.body.missing_kind", "missing body.kind"))?;
    let kind = AnnotationKind::parse(kind_raw)?;

    let message = raw_body
        .get("message")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            AnnotationError::new("annotation.body.missing_message", "missing body.message")
        })?
        .to_string();

    let mut normalized = raw_body.clone();

    let span = match raw_body.get("span") {
        None | Some(Value::Null) => {
            normalized.remove("span");
            None
        }
        Some(Value::Object(span_obj)) => {
            let start_line = positive_usize(span_obj.get("start_line"), "span.start_line")?;
            let end_line = match span_obj.get("end_line") {
                None | Some(Value::Null) => start_line,
                Some(v) => positive_usize(Some(v), "span.end_line")?,
            };
            let start_col = match span_obj.get("start_col") {
                None | Some(Value::Null) => None,
                Some(v) => Some(positive_usize(Some(v), "span.start_col")?),
            };
            let end_col = match span_obj.get("end_col") {
                None | Some(Value::Null) => None,
                Some(v) => Some(positive_usize(Some(v), "span.end_col")?),
            };
            let content_hash = match span_obj.get("content_hash") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => Some(s.clone()),
                Some(_) => {
                    return Err(AnnotationError::new(
                        "annotation.span.invalid_hash",
                        "span.content_hash must be a string",
                    ));
                }
            };
            let mut s = Span {
                start_line,
                end_line,
                start_col,
                end_col,
                content_hash,
            };
            s.normalize()?;
            // Rebuild span preserving any opaque extension keys in span_obj if present
            let mut norm_span = span_obj.clone();
            norm_span.insert("start_line".to_string(), json!(s.start_line));
            norm_span.insert("end_line".to_string(), json!(s.end_line));
            match s.start_col {
                Some(c) => {
                    norm_span.insert("start_col".to_string(), json!(c));
                }
                None => {
                    norm_span.remove("start_col");
                }
            }
            match s.end_col {
                Some(c) => {
                    norm_span.insert("end_col".to_string(), json!(c));
                }
                None => {
                    norm_span.remove("end_col");
                }
            }
            match &s.content_hash {
                Some(h) => {
                    norm_span.insert("content_hash".to_string(), json!(h));
                }
                None => {
                    norm_span.remove("content_hash");
                }
            }
            normalized.insert("span".to_string(), Value::Object(norm_span));
            Some(s)
        }
        Some(_) => {
            return Err(AnnotationError::new(
                "annotation.span.invalid",
                "body.span must be an object",
            ));
        }
    };

    let tags = match raw_body.get("tags") {
        None | Some(Value::Null) => {
            normalized.remove("tags");
            Vec::new()
        }
        Some(Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let s = item.as_str().ok_or_else(|| {
                    AnnotationError::new("annotation.tag.invalid", "tags must be strings")
                })?;
                out.push(s.to_string());
            }
            if out.is_empty() {
                normalized.remove("tags");
            } else {
                normalized.insert("tags".to_string(), json!(out));
            }
            out
        }
        Some(_) => {
            return Err(AnnotationError::new(
                "annotation.tag.invalid",
                "body.tags must be an array of strings",
            ));
        }
    };
    let parsed_tags = parse_tags(&tags)?;

    let references = optional_wire_id(raw_body.get("references"), "body.references")?;
    if references.is_none() {
        normalized.remove("references");
    }
    let supersedes = optional_wire_id(raw_body.get("supersedes"), "body.supersedes")?;
    if supersedes.is_none() {
        normalized.remove("supersedes");
    }
    let git_ref = match raw_body.get("ref") {
        None | Some(Value::Null) => {
            normalized.remove("ref");
            None
        }
        Some(Value::String(s)) => {
            validate_git_ref(s)?;
            Some(s.clone())
        }
        Some(_) => {
            return Err(AnnotationError::new(
                "annotation.ref.invalid",
                "body.ref must be a string",
            ));
        }
    };

    if kind == AnnotationKind::Resolve {
        if parsed_tags.resolve_reason.is_none() {
            return Err(AnnotationError::new(
                "annotation.resolve.missing_reason",
                "resolve annotation requires exactly one reason:<fixed|wontfix|duplicate|invalid|obsolete> tag",
            ));
        }
        if supersedes.is_none() && references.is_none() {
            return Err(AnnotationError::new(
                "annotation.resolve.missing_target",
                "resolve annotation requires supersedes or references target ID",
            ));
        }
    }

    Ok((
        AdmittedAnnotation {
            kind,
            message,
            span,
            tags,
            parsed_tags,
            references,
            supersedes,
            git_ref,
        },
        Value::Object(normalized),
    ))
}

fn positive_usize(val: Option<&Value>, field: &str) -> Result<usize, AnnotationError> {
    let Some(v) = val else {
        return Err(AnnotationError::new(
            "annotation.span.missing_field",
            format!("missing `{field}`"),
        ));
    };
    let Some(n) = v.as_u64() else {
        return Err(AnnotationError::new(
            "annotation.span.invalid_number",
            format!("`{field}` must be a positive integer"),
        ));
    };
    let n = usize::try_from(n).map_err(|_| {
        AnnotationError::new(
            "annotation.span.overflow",
            format!("`{field}` overflows usize"),
        )
    })?;
    if n == 0 {
        return Err(AnnotationError::new(
            "annotation.span.zero",
            format!("`{field}` must be >= 1"),
        ));
    }
    Ok(n)
}

fn optional_wire_id(val: Option<&Value>, field: &str) -> Result<Option<String>, AnnotationError> {
    match val {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => {
            if !is_blake3_hex(s) {
                return Err(AnnotationError::new(
                    "annotation.id.invalid",
                    format!("`{field}` must be a 64-char lowercase hex BLAKE3 ID"),
                ));
            }
            Ok(Some(s.clone()))
        }
        Some(_) => Err(AnnotationError::new(
            "annotation.id.invalid",
            format!("`{field}` must be a string"),
        )),
    }
}

pub fn validate_git_ref(git_ref: &str) -> Result<(), AnnotationError> {
    let Some(oid) = git_ref.strip_prefix("git:") else {
        return Err(AnnotationError::new(
            "annotation.ref.invalid",
            "body.ref must begin with `git:`",
        ));
    };
    if !((oid.len() == 40 || oid.len() == 64)
        && oid
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    {
        return Err(AnnotationError::new(
            "annotation.ref.invalid_oid",
            "body.ref git:<oid> requires 40 or 64 lowercase hex characters",
        ));
    }
    Ok(())
}

/// Normalize and admit a single JSONL record line (without trailing LF).
pub fn parse_record_line(
    raw_line: &str,
    policy: &AmbientAnnotationsPolicy,
) -> Result<MetaboxRecord, AnnotationError> {
    if raw_line.len() > policy.max_line_bytes {
        return Err(AnnotationError::new(
            "annotation.bounds.line_bytes",
            "record line exceeds max_line_bytes",
        ));
    }
    let value = parse_json_strict(raw_line, policy.max_depth)?;
    let obj = value.as_object().ok_or_else(|| {
        AnnotationError::new(
            "annotation.metabox.not_object",
            "record must be a JSON object",
        )
    })?;

    // Check Metabox version (accept explicit "1", or Qualifier annotation shorthand when omitted).
    let metabox = match obj.get("metabox") {
        Some(Value::String(v)) if v == METABOX_VERSION => v.clone(),
        Some(Value::String(other)) => {
            return Err(AnnotationError::new(
                "annotation.metabox.unsupported_version",
                format!("unsupported metabox version `{other}`"),
            ));
        }
        Some(_) => {
            return Err(AnnotationError::new(
                "annotation.metabox.unsupported_version",
                "metabox version must be string \"1\"",
            ));
        }
        None => {
            // Shorthand allowed only if it looks like an annotation object with required fields
            if !obj.contains_key("subject") || !obj.contains_key("id") {
                return Err(AnnotationError::new(
                    "annotation.metabox.missing_version",
                    "missing metabox version",
                ));
            }
            METABOX_VERSION.to_string()
        }
    };

    let record_type = match obj.get("type") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        None if !obj.contains_key("metabox") => RECORD_TYPE_ANNOTATION.to_string(),
        _ => {
            return Err(AnnotationError::new(
                "annotation.metabox.missing_type",
                "missing or invalid record type",
            ));
        }
    };

    let subject = obj
        .get("subject")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AnnotationError::new("annotation.metabox.missing_subject", "missing subject")
        })?
        .to_string();
    let issuer = obj
        .get("issuer")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AnnotationError::new("annotation.metabox.missing_issuer", "missing issuer"))?
        .to_string();
    let issuer_type = match obj.get("issuer_type") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => {
            return Err(AnnotationError::new(
                "annotation.metabox.invalid_issuer_type",
                "issuer_type must be a non-empty string if present",
            ));
        }
    };
    let created_at = obj
        .get("created_at")
        .and_then(Value::as_str)
        .filter(|s| is_valid_rfc3339_basic(s))
        .ok_or_else(|| {
            AnnotationError::new(
                "annotation.metabox.invalid_created_at",
                "created_at must be valid RFC 3339",
            )
        })?
        .to_string();
    let supplied_id = obj
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| AnnotationError::new("annotation.metabox.missing_id", "missing id"))?
        .to_string();
    if !is_blake3_hex(&supplied_id) {
        return Err(AnnotationError::new(
            "annotation.metabox.invalid_id",
            format!("invalid wire ID `{supplied_id}`: expected 64 lowercase hex chars"),
        ));
    }

    let raw_body = obj.get("body").and_then(Value::as_object).ok_or_else(|| {
        AnnotationError::new(
            "annotation.metabox.missing_body",
            "body must be a JSON object",
        )
    })?;

    // Check for unsupported float numbers in body -> opaque preservation if unknown type,
    // or verify digest over raw body vs normalized annotation body.
    if record_type == RECORD_TYPE_ANNOTATION {
        if contains_non_integer_number(&Value::Object(raw_body.clone())) {
            let raw_body_val = Value::Object(raw_body.clone());
            let mcf = format_metabox_mcf(
                &record_type,
                &subject,
                &issuer,
                issuer_type.as_deref(),
                &created_at,
                &raw_body_val,
            )?;
            let expected_id = blake3_hex(mcf.as_bytes());
            if expected_id != supplied_id {
                return Err(AnnotationError::new(
                    "annotation.metabox.id_mismatch",
                    format!("wire ID mismatch for record `{supplied_id}`"),
                ));
            }
            return Ok(MetaboxRecord {
                raw_line: raw_line.to_string(),
                metabox,
                record_type,
                subject,
                issuer,
                issuer_type,
                created_at,
                id: supplied_id,
                body: raw_body_val,
                mcf,
                disposition: RecordDisposition::Opaque {
                    reason: Some("unsupported non-integer numeric form".to_string()),
                },
            });
        }

        let (admitted, norm_body) = normalize_annotation_body(raw_body)?;
        let mcf = format_metabox_mcf(
            &record_type,
            &subject,
            &issuer,
            issuer_type.as_deref(),
            &created_at,
            &norm_body,
        )?;
        let expected_id = blake3_hex(mcf.as_bytes());
        if expected_id != supplied_id {
            return Err(AnnotationError::new(
                "annotation.metabox.id_mismatch",
                format!("wire ID mismatch: supplied `{supplied_id}`, expected `{expected_id}`"),
            ));
        }
        Ok(MetaboxRecord {
            raw_line: raw_line.to_string(),
            metabox,
            record_type,
            subject,
            issuer,
            issuer_type,
            created_at,
            id: supplied_id,
            body: norm_body,
            mcf,
            disposition: RecordDisposition::Annotation(Box::new(admitted)),
        })
    } else if record_type == RECORD_TYPE_EPOCH || record_type == RECORD_TYPE_PACK {
        let raw_body_val = Value::Object(raw_body.clone());
        let mcf = format_metabox_mcf(
            &record_type,
            &subject,
            &issuer,
            issuer_type.as_deref(),
            &created_at,
            &raw_body_val,
        )?;
        let expected_id = blake3_hex(mcf.as_bytes());
        if expected_id != supplied_id {
            return Err(AnnotationError::new(
                "annotation.metabox.id_mismatch",
                format!("wire ID mismatch for `{record_type}` record `{supplied_id}`"),
            ));
        }
        Ok(MetaboxRecord {
            raw_line: raw_line.to_string(),
            metabox,
            record_type: record_type.clone(),
            subject,
            issuer,
            issuer_type,
            created_at,
            id: supplied_id,
            body: raw_body_val.clone(),
            mcf,
            disposition: RecordDisposition::Maintenance(MaintenanceRecord {
                record_type,
                payload: raw_body_val,
            }),
        })
    } else {
        // Unknown record type: preserve losslessly as Opaque, verify digest without applying annotation defaults.
        let raw_body_val = Value::Object(raw_body.clone());
        let mcf = format_metabox_mcf(
            &record_type,
            &subject,
            &issuer,
            issuer_type.as_deref(),
            &created_at,
            &raw_body_val,
        )?;
        let expected_id = blake3_hex(mcf.as_bytes());
        if expected_id != supplied_id {
            return Err(AnnotationError::new(
                "annotation.metabox.id_mismatch",
                format!("wire ID mismatch for opaque record `{supplied_id}`"),
            ));
        }
        Ok(MetaboxRecord {
            raw_line: raw_line.to_string(),
            metabox,
            record_type,
            subject,
            issuer,
            issuer_type,
            created_at,
            id: supplied_id,
            body: raw_body_val,
            mcf,
            disposition: RecordDisposition::Opaque { reason: None },
        })
    }
}

fn contains_non_integer_number(value: &Value) -> bool {
    match value {
        Value::Number(n) => !n.is_u64() && !n.is_i64(),
        Value::Array(arr) => arr.iter().any(contains_non_integer_number),
        Value::Object(obj) => obj.values().any(contains_non_integer_number),
        _ => false,
    }
}

/// Build and sign (hash) a new Metabox v1 annotation record ready to append.
#[derive(Debug, Clone)]
pub struct NewAnnotationRequest {
    pub subject: String,
    pub issuer: String,
    pub issuer_type: Option<String>,
    pub created_at: String,
    pub kind: AnnotationKind,
    pub message: String,
    pub span: Option<Span>,
    pub tags: Vec<String>,
    pub references: Option<String>,
    pub supersedes: Option<String>,
    pub git_ref: Option<String>,
}

pub fn build_annotation_record(
    req: NewAnnotationRequest,
    policy: &AmbientAnnotationsPolicy,
) -> Result<MetaboxRecord, AnnotationError> {
    if req.subject.is_empty() || req.issuer.is_empty() {
        return Err(AnnotationError::new(
            "annotation.request.invalid",
            "subject and issuer must be non-empty",
        ));
    }
    if !is_valid_rfc3339_basic(&req.created_at) {
        return Err(AnnotationError::new(
            "annotation.request.invalid_created_at",
            "created_at must be valid RFC 3339",
        ));
    }
    if let Some(it) = &req.issuer_type {
        if it.is_empty() {
            return Err(AnnotationError::new(
                "annotation.request.invalid_issuer_type",
                "issuer_type must be non-empty if present",
            ));
        }
    }
    let mut raw_body = Map::new();
    raw_body.insert("kind".to_string(), json!(req.kind.as_str()));
    raw_body.insert("message".to_string(), json!(req.message));
    if let Some(mut span) = req.span {
        span.normalize()?;
        raw_body.insert("span".to_string(), span.to_normalized_value());
    }
    if !req.tags.is_empty() {
        raw_body.insert("tags".to_string(), json!(req.tags));
    }
    if let Some(r) = &req.references {
        raw_body.insert("references".to_string(), json!(r));
    }
    if let Some(s) = &req.supersedes {
        raw_body.insert("supersedes".to_string(), json!(s));
    }
    if let Some(g) = &req.git_ref {
        raw_body.insert("ref".to_string(), json!(g));
    }
    let (admitted, norm_body) = normalize_annotation_body(&raw_body)?;
    let mcf = format_metabox_mcf(
        RECORD_TYPE_ANNOTATION,
        &req.subject,
        &req.issuer,
        req.issuer_type.as_deref(),
        &req.created_at,
        &norm_body,
    )?;
    let id = blake3_hex(mcf.as_bytes());
    let serialized = serialize_metabox_record(
        RECORD_TYPE_ANNOTATION,
        &req.subject,
        &req.issuer,
        req.issuer_type.as_deref(),
        &req.created_at,
        &id,
        &norm_body,
    )?;
    if serialized.len() > policy.max_line_bytes {
        return Err(AnnotationError::new(
            "annotation.bounds.line_bytes",
            "serialized annotation exceeds max_line_bytes",
        ));
    }
    Ok(MetaboxRecord {
        raw_line: serialized,
        metabox: METABOX_VERSION.to_string(),
        record_type: RECORD_TYPE_ANNOTATION.to_string(),
        subject: req.subject,
        issuer: req.issuer,
        issuer_type: req.issuer_type,
        created_at: req.created_at,
        id,
        body: norm_body,
        mcf,
        disposition: RecordDisposition::Annotation(Box::new(admitted)),
    })
}

/// Parse a complete LF-terminated UTF-8 JSONL log under policy budgets.
pub fn parse_log(
    bytes: &[u8],
    policy: &AmbientAnnotationsPolicy,
) -> Result<ParsedLog, AnnotationError> {
    policy.validate()?;
    if bytes.len() > policy.max_log_bytes {
        return Err(AnnotationError::new(
            "annotation.bounds.log_bytes",
            format!(
                "log size {} exceeds max_log_bytes {}",
                bytes.len(),
                policy.max_log_bytes
            ),
        ));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| {
        AnnotationError::new(
            "annotation.log.invalid_utf8",
            "log bytes are not valid UTF-8",
        )
    })?;
    if !text.is_empty() && !text.ends_with('\n') {
        return Err(AnnotationError::new(
            "annotation.log.unterminated_line",
            "non-empty annotation log must be LF-terminated",
        ));
    }
    let mut lines = Vec::new();
    let mut record_count = 0usize;
    for raw_line in text.lines() {
        if raw_line.trim().is_empty() {
            lines.push(LogLine::Blank(raw_line.to_string()));
            continue;
        }
        if raw_line.starts_with('#') {
            if raw_line.len() > policy.max_line_bytes {
                return Err(AnnotationError::new(
                    "annotation.bounds.line_bytes",
                    "comment line exceeds max_line_bytes",
                ));
            }
            lines.push(LogLine::Comment(raw_line.to_string()));
            continue;
        }
        record_count += 1;
        if record_count > policy.max_records {
            return Err(AnnotationError::new(
                "annotation.bounds.max_records",
                format!("record count exceeds max_records {}", policy.max_records),
            ));
        }
        lines.push(LogLine::Record(Box::new(parse_record_line(
            raw_line, policy,
        )?)));
    }
    Ok(ParsedLog {
        lines,
        raw_bytes_len: bytes.len(),
        stream_blake3: blake3_hex(bytes),
    })
}

/// Normalize canonical repository-relative subject path (or pass opaque URI subjects through).
pub fn normalize_subject_path(raw: &str) -> Result<String, AnnotationError> {
    if raw.is_empty() || raw.len() > 4096 {
        return Err(AnnotationError::new(
            "annotation.subject.invalid",
            "subject must be non-empty and <= 4096 bytes",
        ));
    }
    if raw.contains("://") {
        return Ok(raw.to_string());
    }
    if raw.starts_with('/') || raw.starts_with('\\') || raw.contains('\\') || raw.contains('\0') {
        return Err(AnnotationError::new(
            "annotation.subject.unsafe_path",
            format!("subject path `{raw}` must be repository-relative with `/` separators"),
        ));
    }
    // Reject Windows drive prefixes like C:
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(AnnotationError::new(
            "annotation.subject.unsafe_path",
            format!("subject path `{raw}` cannot carry a drive prefix"),
        ));
    }
    let mut parts = Vec::new();
    for segment in raw.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(AnnotationError::new(
                "annotation.subject.unsafe_path",
                format!("subject path `{raw}` contains invalid segment `{segment}`"),
            ));
        }
        parts.push(segment);
    }
    Ok(parts.join("/"))
}

/// Extract exact inclusive 1-based lines joined with a single LF between lines.
/// Matches Rust `str::lines()` line splitting (LF/CRLF; no extra line after terminal LF).
pub fn extract_source_lines(source: &str, start_line: usize, end_line: usize) -> Option<String> {
    if start_line == 0 || end_line < start_line {
        return None;
    }
    let lines: Vec<&str> = source.lines().collect();
    if end_line > lines.len() {
        return None;
    }
    Some(lines[start_line - 1..end_line].join("\n"))
}

pub fn compute_span_content_hash(
    source: &str,
    start_line: usize,
    end_line: usize,
) -> Option<String> {
    extract_source_lines(source, start_line, end_line).map(|joined| blake3_hex(joined.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedSource {
    Missing,
    Available(String),
    Diagnostic(String),
}

pub fn classify_span_freshness(
    span: Option<&Span>,
    observed: &ObservedSource,
) -> Result<Freshness, AnnotationError> {
    let Some(span) = span else {
        return Ok(Freshness::Unbound);
    };
    let Some(recorded_hash) = &span.content_hash else {
        return Ok(Freshness::Unbound);
    };
    match observed {
        ObservedSource::Diagnostic(diag) => Err(AnnotationError::new(
            "annotation.review.source_unreadable",
            diag.clone(),
        )),
        ObservedSource::Missing => Ok(Freshness::Missing),
        ObservedSource::Available(source_text) => {
            match compute_span_content_hash(source_text, span.start_line, span.end_line) {
                None => Ok(Freshness::Missing),
                Some(current_hash) => {
                    if &current_hash == recorded_hash {
                        Ok(Freshness::Fresh)
                    } else {
                        Ok(Freshness::Drifted)
                    }
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClosureEligibility {
    Open,
    Closed {
        closing_id: String,
        basis: String,
        reason: Option<String>,
    },
    IneligibleClosure {
        attempt_id: String,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForkConflict {
    pub predecessor_id: String,
    pub tip_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSummary {
    pub root_id: String,
    pub tip_id: String,
    pub subject: String,
    pub kind: String,
    pub issuer: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub issuer_type: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    pub tags: Vec<String>,
    pub open: bool,
    pub needs_decision: bool,
    pub deferred: bool,
    pub closure: ClosureEligibility,
    pub reply_ids: Vec<String>,
    pub open_reply_tips: Vec<String>,
    pub ineligible_closures: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReducedNode {
    pub record: MetaboxRecord,
    pub annotation: AdmittedAnnotation,
    pub root_id: String,
    pub is_root: bool,
    pub is_reply: bool,
    pub tip_id: String,
    pub superseded_by: Vec<String>,
    pub direct_replies: Vec<String>,
    pub open: bool,
    pub needs_decision: bool,
    pub deferred: bool,
    pub closure: ClosureEligibility,
    pub in_fork_conflict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReducedGraph {
    pub nodes: BTreeMap<String, ReducedNode>,
    pub topo_order: Vec<String>,
    pub threads: Vec<ThreadSummary>,
    pub fork_conflicts: Vec<ForkConflict>,
    pub opaque_ids: Vec<String>,
    pub maintenance_ids: Vec<String>,
    pub open_tip_ids: Vec<String>,
    pub superseded_by_tip: BTreeMap<String, String>,
}

fn is_retirement_or_downgrade(pred: &AdmittedAnnotation, succ: &AdmittedAnnotation) -> bool {
    if succ.kind == AnnotationKind::Resolve {
        return true;
    }
    if pred.kind == AnnotationKind::Blocker && succ.kind != AnnotationKind::Blocker {
        return true;
    }
    if pred.parsed_tags.decision_status == Some(DecisionStatus::NeedsDecision)
        && succ.parsed_tags.decision_status != Some(DecisionStatus::NeedsDecision)
    {
        return true;
    }
    false
}

fn evaluate_closure_eligibility(
    target_record: &MetaboxRecord,
    target_ann: &AdmittedAnnotation,
    closer_record: &MetaboxRecord,
    closer_ann: &AdmittedAnnotation,
    policy: &AmbientAnnotationsPolicy,
    observed_commits: &BTreeMap<String, bool>,
) -> ClosureEligibility {
    let is_human = closer_record.issuer_type.as_deref() == Some("human");
    let target_needs_decision =
        target_ann.parsed_tags.decision_status == Some(DecisionStatus::NeedsDecision);

    if target_needs_decision {
        if !is_human {
            return ClosureEligibility::IneligibleClosure {
                attempt_id: closer_record.id.clone(),
                reason: "target has status:needs-decision and requires declared-human disposition"
                    .to_string(),
            };
        }
        match closer_ann.parsed_tags.decision_status {
            Some(DecisionStatus::Decided) => {
                return ClosureEligibility::Closed {
                    closing_id: closer_record.id.clone(),
                    basis: "declared-human-decision".to_string(),
                    reason: closer_ann
                        .parsed_tags
                        .resolve_reason
                        .map(|r| r.as_str().to_string()),
                };
            }
            Some(DecisionStatus::Deferred) => {
                // Deferred stays open!
                return ClosureEligibility::Open;
            }
            _ => {
                return ClosureEligibility::IneligibleClosure {
                    attempt_id: closer_record.id.clone(),
                    reason: "human disposition on needs-decision must set status:decided or status:deferred".to_string(),
                };
            }
        }
    }

    // If closer is a downgrade replacement (not `resolve`), apply predecessor policy:
    if closer_ann.kind != AnnotationKind::Resolve {
        if is_human {
            return ClosureEligibility::Closed {
                closing_id: closer_record.id.clone(),
                basis: "declared-human-disposition".to_string(),
                reason: None,
            };
        }
        return ClosureEligibility::IneligibleClosure {
            attempt_id: closer_record.id.clone(),
            reason: "replacement cannot downgrade or retire target without declared-human disposition or eligible resolve".to_string(),
        };
    }

    // `resolve` closure rules:
    let reason = closer_ann.parsed_tags.resolve_reason;
    if reason == Some(ResolveReason::Fixed) && policy.close.fixed_requires_ref {
        if let Some(git_ref) = &closer_ann.git_ref {
            if observed_commits.get(git_ref).copied() == Some(true) {
                return ClosureEligibility::Closed {
                    closing_id: closer_record.id.clone(),
                    basis: "observed-commit-ref".to_string(),
                    reason: Some("fixed".to_string()),
                };
            }
            if !is_human {
                return ClosureEligibility::IneligibleClosure {
                    attempt_id: closer_record.id.clone(),
                    reason: format!("commit reference `{git_ref}` was not observed locally"),
                };
            }
        } else if !is_human {
            return ClosureEligibility::IneligibleClosure {
                attempt_id: closer_record.id.clone(),
                reason: "reason:fixed requires observed body.ref git:<oid> or declared-human disposition".to_string(),
            };
        }
    }

    if policy.close.self_session
        && closer_record.issuer == target_record.issuer
        && target_ann.parsed_tags.session.is_some()
        && closer_ann.parsed_tags.session == target_ann.parsed_tags.session
    {
        return ClosureEligibility::Closed {
            closing_id: closer_record.id.clone(),
            basis: "declared-self-session".to_string(),
            reason: reason.map(|r| r.as_str().to_string()),
        };
    }

    if is_human {
        return ClosureEligibility::Closed {
            closing_id: closer_record.id.clone(),
            basis: "declared-human-disposition".to_string(),
            reason: reason.map(|r| r.as_str().to_string()),
        };
    }

    ClosureEligibility::IneligibleClosure {
        attempt_id: closer_record.id.clone(),
        reason: "closure lacks matching self-session, observed commit ref, or declared-human disposition".to_string(),
    }
}

/// Reduce a parsed log into a causal, order-independent annotation graph.
pub fn reduce_annotations(
    log: &ParsedLog,
    policy: &AmbientAnnotationsPolicy,
    observed_commits: &BTreeMap<String, bool>,
) -> Result<ReducedGraph, AnnotationError> {
    policy.validate()?;

    let mut unique_records: BTreeMap<String, MetaboxRecord> = BTreeMap::new();
    let mut opaque_ids = Vec::new();
    let mut maintenance_ids = Vec::new();

    for rec in log.records() {
        if let Some(existing) = unique_records.get(&rec.id) {
            if existing.mcf != rec.mcf {
                return Err(AnnotationError::new(
                    "annotation.graph.conflicting_preimage",
                    format!("conflicting preimages for wire ID `{}`", rec.id),
                ));
            }
            continue;
        }
        match &rec.disposition {
            RecordDisposition::Opaque { .. } => opaque_ids.push(rec.id.clone()),
            RecordDisposition::Maintenance(_) => maintenance_ids.push(rec.id.clone()),
            RecordDisposition::Annotation(_) => {}
        }
        unique_records.insert(rec.id.clone(), rec.clone());
    }
    opaque_ids.sort();
    maintenance_ids.sort();

    let mut ann_records: BTreeMap<String, (MetaboxRecord, AdmittedAnnotation)> = BTreeMap::new();
    for (id, rec) in &unique_records {
        if let RecordDisposition::Annotation(ann) = &rec.disposition {
            ann_records.insert(id.clone(), (rec.clone(), (**ann).clone()));
        }
    }

    // Validate edges: no dangling, no self, no cross-subject.
    let mut indegree: BTreeMap<String, usize> = BTreeMap::new();
    let mut dependents: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut superseded_children: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut reply_children: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for id in ann_records.keys() {
        indegree.insert(id.clone(), 0);
        dependents.insert(id.clone(), Vec::new());
    }

    for (id, (rec, ann)) in &ann_records {
        for (edge_kind, target_opt) in [
            ("references", &ann.references),
            ("supersedes", &ann.supersedes),
        ] {
            if let Some(target) = target_opt {
                if target == id {
                    return Err(AnnotationError::new(
                        "annotation.graph.self_edge",
                        format!("record `{id}` has self `{edge_kind}` edge"),
                    ));
                }
                let Some((target_rec, _)) = ann_records.get(target) else {
                    return Err(AnnotationError::new(
                        "annotation.graph.dangling_edge",
                        format!("record `{id}` `{edge_kind}` missing target `{target}`"),
                    ));
                };
                if target_rec.subject != rec.subject {
                    return Err(AnnotationError::new(
                        "annotation.graph.cross_subject_edge",
                        format!("record `{id}` `{edge_kind}` cross-subject target `{target}`"),
                    ));
                }
                *indegree.entry(id.clone()).or_insert(0) += 1;
                dependents
                    .entry(target.clone())
                    .or_default()
                    .push(id.clone());
                if edge_kind == "supersedes" {
                    superseded_children
                        .entry(target.clone())
                        .or_default()
                        .push(id.clone());
                } else {
                    reply_children
                        .entry(target.clone())
                        .or_default()
                        .push(id.clone());
                }
            }
        }
    }

    // Deterministic topological sort (Kahn with BTreeSet tie-breaking by ID).
    let mut ready: BTreeSet<String> = indegree
        .iter()
        .filter_map(|(id, &deg)| if deg == 0 { Some(id.clone()) } else { None })
        .collect();
    let mut topo_order = Vec::with_capacity(ann_records.len());
    while let Some(id) = ready.pop_first() {
        topo_order.push(id.clone());
        if let Some(deps) = dependents.get(&id) {
            for dep in deps {
                if let Some(d) = indegree.get_mut(dep) {
                    *d = d.saturating_sub(1);
                    if *d == 0 {
                        ready.insert(dep.clone());
                    }
                }
            }
        }
    }
    if topo_order.len() != ann_records.len() {
        return Err(AnnotationError::new(
            "annotation.graph.cycle",
            "cycle detected in annotation references/supersedes graph",
        ));
    }

    for children in superseded_children.values_mut() {
        children.sort();
    }
    for children in reply_children.values_mut() {
        children.sort();
    }

    // Identify fork predecessors (>= 2 superseding children).
    let mut fork_predecessors: BTreeSet<String> = BTreeSet::new();
    for (pred, children) in &superseded_children {
        if children.len() >= 2 {
            fork_predecessors.insert(pred.clone());
        }
    }

    // Compute root_id and fork membership in dependency-first topological order.
    let mut node_root: BTreeMap<String, String> = BTreeMap::new();
    let mut node_forked: BTreeMap<String, bool> = BTreeMap::new();

    for id in &topo_order {
        let (_, ann) = &ann_records[id];
        let root_id = if let Some(pred) = &ann.supersedes {
            node_root[pred].clone()
        } else if let Some(parent) = &ann.references {
            // Replies share thread root with parent's thread root (wait: a reply has its own chain for closure,
            // while belonging to root's thread! Let's track both `thread_root` and `supersession_head`!).
            node_root[parent].clone()
        } else {
            id.clone()
        };
        let parent_forked = ann
            .supersedes
            .as_ref()
            .is_some_and(|p| fork_predecessors.contains(p) || node_forked[p])
            || ann.references.as_ref().is_some_and(|p| node_forked[p]);
        node_root.insert(id.clone(), root_id);
        node_forked.insert(id.clone(), parent_forked || fork_predecessors.contains(id));
    }

    // Build fork conflicts with all reachable leaf tips per fork predecessor.
    let mut fork_conflicts = Vec::new();
    for pred in &fork_predecessors {
        let mut queue = superseded_children[pred].clone();
        let mut tips = BTreeSet::new();
        while let Some(curr) = queue.pop() {
            match superseded_children.get(&curr) {
                Some(next) if !next.is_empty() => queue.extend(next.iter().cloned()),
                _ => {
                    tips.insert(curr);
                }
            }
        }
        fork_conflicts.push(ForkConflict {
            predecessor_id: pred.clone(),
            tip_ids: tips.into_iter().collect(),
        });
    }

    // Walk supersession chains from each chain origin (nodes with `supersedes == None`).
    let mut nodes: BTreeMap<String, ReducedNode> = BTreeMap::new();
    let mut superseded_by_tip: BTreeMap<String, String> = BTreeMap::new();

    // First initialize every node.
    for id in &topo_order {
        let (rec, ann) = ann_records[id].clone();
        let is_root = ann.references.is_none() && ann.supersedes.is_none();
        let is_reply = ann.references.is_some()
            || ann
                .supersedes
                .as_ref()
                .is_some_and(|p| nodes.get(p).is_some_and(|pn| pn.is_reply));
        let in_fork_conflict = node_forked[id];
        let needs_decision = ann.parsed_tags.decision_status == Some(DecisionStatus::NeedsDecision);
        let deferred = ann.parsed_tags.decision_status == Some(DecisionStatus::Deferred);
        nodes.insert(
            id.clone(),
            ReducedNode {
                record: rec,
                annotation: ann,
                root_id: node_root[id].clone(),
                is_root,
                is_reply,
                tip_id: id.clone(),
                superseded_by: superseded_children.get(id).cloned().unwrap_or_default(),
                direct_replies: reply_children.get(id).cloned().unwrap_or_default(),
                open: !in_fork_conflict,
                needs_decision,
                deferred,
                closure: ClosureEligibility::Open,
                in_fork_conflict,
            },
        );
    }

    // Now reduce each non-forked supersession chain from origin (supersedes == None) forward.
    let chain_origins: Vec<String> = topo_order
        .iter()
        .filter(|id| ann_records[*id].1.supersedes.is_none())
        .cloned()
        .collect();

    for origin_id in &chain_origins {
        if nodes[origin_id].in_fork_conflict {
            continue;
        }
        let mut chain = vec![origin_id.clone()];
        let mut curr = origin_id.clone();
        while let Some(children) = superseded_children.get(&curr) {
            if children.len() != 1 {
                break;
            }
            let next = children[0].clone();
            if nodes[&next].in_fork_conflict {
                break;
            }
            chain.push(next.clone());
            curr = next;
        }

        // Evaluate replacements/closures along chain.
        let mut effective_tip = origin_id.clone();
        let mut chain_open = true;
        let mut chain_closure = ClosureEligibility::Open;
        let mut ineligible_attempts: Vec<ClosureEligibility> = Vec::new();
        let mut needs_decision = nodes[origin_id].needs_decision;
        let mut deferred = nodes[origin_id].deferred;

        for cand_id in chain.iter().skip(1) {
            let prev_id = &effective_tip;
            let (prev_rec, prev_ann) = &ann_records[prev_id];
            let (cand_rec, cand_ann) = &ann_records[cand_id];

            if !chain_open {
                // Already closed earlier in chain; later closures are ignored/ineligible.
                ineligible_attempts.push(ClosureEligibility::IneligibleClosure {
                    attempt_id: cand_id.clone(),
                    reason: "target chain already closed".to_string(),
                });
                continue;
            }

            if is_retirement_or_downgrade(prev_ann, cand_ann) {
                let outcome = evaluate_closure_eligibility(
                    prev_rec,
                    prev_ann,
                    cand_rec,
                    cand_ann,
                    policy,
                    observed_commits,
                );
                match &outcome {
                    ClosureEligibility::Closed { .. } => {
                        chain_open = false;
                        chain_closure = outcome;
                        needs_decision = false;
                        deferred = false;
                        // Keep `effective_tip` at the retired content or closing record?
                        // Design: "`resolve` terminates its target chain."
                        // Keep `effective_tip` as prev_id for display or cand_id? For closed threads, tip is prev_id or cand_id:
                        // Let's set tip_id on nodes to `effective_tip`, and closure carries `closing_id = cand_id`!
                    }
                    ClosureEligibility::Open => {
                        // e.g. human deferred! Deferral stays open and updates tip.
                        effective_tip = cand_id.clone();
                        deferred = true;
                        needs_decision = false;
                    }
                    ClosureEligibility::IneligibleClosure { .. } => {
                        // Ineligible closure stays visible, cannot retire target!
                        ineligible_attempts.push(outcome);
                    }
                }
            } else {
                // Non-downgrade replacement: updates live tip.
                effective_tip = cand_id.clone();
                needs_decision =
                    cand_ann.parsed_tags.decision_status == Some(DecisionStatus::NeedsDecision);
                deferred = cand_ann.parsed_tags.decision_status == Some(DecisionStatus::Deferred);
            }
        }

        // Propagate chain state to all members of chain.
        let final_closure = if matches!(chain_closure, ClosureEligibility::Closed { .. }) {
            chain_closure
        } else if let Some(first_ineligible) = ineligible_attempts.first() {
            first_ineligible.clone()
        } else {
            ClosureEligibility::Open
        };

        for member_id in &chain {
            if let Some(node) = nodes.get_mut(member_id) {
                node.tip_id = effective_tip.clone();
                node.open = chain_open && !node.in_fork_conflict;
                node.needs_decision = needs_decision;
                node.deferred = deferred;
                node.closure = final_closure.clone();
                if member_id != &effective_tip {
                    superseded_by_tip.insert(member_id.clone(), effective_tip.clone());
                }
            }
        }
    }

    // Root closure closes discussion below that root; reply closure does NOT close its parent.
    let closed_roots: BTreeMap<String, ClosureEligibility> = nodes
        .iter()
        .filter_map(|(id, node)| {
            if node.is_root
                && !node.open
                && matches!(node.closure, ClosureEligibility::Closed { .. })
            {
                Some((id.clone(), node.closure.clone()))
            } else {
                None
            }
        })
        .collect();

    for node in nodes.values_mut() {
        if !node.is_root {
            if let Some(root_closure) = closed_roots.get(&node.root_id) {
                if node.open {
                    node.open = false;
                    node.closure = root_closure.clone();
                }
            }
        }
    }

    // Build deterministic ThreadSummary per root.
    let mut roots: Vec<String> = nodes
        .values()
        .filter(|n| n.is_root)
        .map(|n| n.record.id.clone())
        .collect();
    roots.sort();

    let mut threads = Vec::with_capacity(roots.len());
    for root_id in roots {
        let root_node = &nodes[&root_id];
        let tip_node = &nodes[&root_node.tip_id];
        let mut reply_ids = Vec::new();
        let mut open_reply_tips = BTreeSet::new();
        let mut ineligible_closures = Vec::new();

        for (nid, n) in &nodes {
            if n.root_id == root_id && !n.is_root {
                if n.annotation.kind == AnnotationKind::Resolve {
                    if let ClosureEligibility::IneligibleClosure { .. } = &n.closure {
                        ineligible_closures.push(nid.clone());
                    }
                    continue;
                }
                reply_ids.push(nid.clone());
                if n.open && n.tip_id == *nid {
                    open_reply_tips.insert(nid.clone());
                }
            } else if n.root_id == root_id && n.is_root {
                if let ClosureEligibility::IneligibleClosure { attempt_id, .. } = &n.closure {
                    ineligible_closures.push(attempt_id.clone());
                }
            }
        }
        reply_ids.sort();
        ineligible_closures.sort();
        ineligible_closures.dedup();

        threads.push(ThreadSummary {
            root_id: root_id.clone(),
            tip_id: tip_node.record.id.clone(),
            subject: tip_node.record.subject.clone(),
            kind: tip_node.annotation.kind.as_str().to_string(),
            issuer: tip_node.record.issuer.clone(),
            issuer_type: tip_node.record.issuer_type.clone(),
            message: tip_node.annotation.message.clone(),
            span: tip_node.annotation.span.clone(),
            tags: tip_node.annotation.tags.clone(),
            open: root_node.open && !root_node.in_fork_conflict,
            needs_decision: root_node.needs_decision,
            deferred: root_node.deferred,
            closure: root_node.closure.clone(),
            reply_ids,
            open_reply_tips: open_reply_tips.into_iter().collect(),
            ineligible_closures,
        });
    }

    let open_tip_ids: Vec<String> = nodes
        .values()
        .filter(|n| {
            n.open
                && !n.in_fork_conflict
                && n.tip_id == n.record.id
                && n.annotation.kind != AnnotationKind::Resolve
        })
        .map(|n| n.record.id.clone())
        .collect();

    Ok(ReducedGraph {
        nodes,
        topo_order,
        threads,
        fork_conflicts,
        opaque_ids,
        maintenance_ids,
        open_tip_ids,
        superseded_by_tip,
    })
}

/// Resolve a target ID (or unique prefix >= 4 hex chars) against a locked pre-append graph
/// for `reply`, `replace`, or `resolve`.
pub fn resolve_writable_target(
    graph: &ReducedGraph,
    target_or_prefix: &str,
) -> Result<String, AnnotationError> {
    let matches: Vec<String> = if is_blake3_hex(target_or_prefix) {
        if graph.nodes.contains_key(target_or_prefix) {
            vec![target_or_prefix.to_string()]
        } else {
            Vec::new()
        }
    } else {
        if target_or_prefix.len() < 4
            || !target_or_prefix
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(AnnotationError::new(
                "annotation.target.invalid_id",
                format!("invalid target ID or prefix `{target_or_prefix}`"),
            ));
        }
        graph
            .nodes
            .keys()
            .filter(|id| id.starts_with(target_or_prefix))
            .cloned()
            .collect()
    };

    if matches.is_empty() {
        return Err(AnnotationError::new(
            "annotation.target.not_found",
            format!("target `{target_or_prefix}` not found in log"),
        ));
    }
    if matches.len() > 1 {
        return Err(AnnotationError::new(
            "annotation.target.ambiguous_prefix",
            format!(
                "ambiguous target prefix `{target_or_prefix}` matches {:?}",
                matches
            ),
        ));
    }
    let target_id = &matches[0];
    let node = &graph.nodes[target_id];

    if node.in_fork_conflict {
        let mut tips: Vec<String> = graph
            .fork_conflicts
            .iter()
            .flat_map(|fc| fc.tip_ids.iter().cloned())
            .collect();
        tips.sort();
        tips.dedup();
        return Err(AnnotationError::new(
            "annotation.target.fork_conflict",
            format!("target `{target_id}` is in fork conflict; tips: {:?}", tips),
        ));
    }

    if let ClosureEligibility::Closed { closing_id, .. } = &node.closure {
        return Err(AnnotationError::new(
            "annotation.target.closed",
            format!("target `{target_id}` is already closed by `{closing_id}`"),
        ));
    }

    if node.tip_id != *target_id {
        return Err(AnnotationError::new(
            "annotation.target.superseded",
            format!(
                "target `{target_id}` was superseded by live tip `{}`",
                node.tip_id
            ),
        ));
    }

    Ok(target_id.clone())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewRow {
    pub metabox_id: String,
    pub root_id: String,
    pub subject: String,
    pub kind: String,
    pub open: bool,
    pub freshness: Freshness,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<Span>,
    pub tags: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewReport {
    pub schema: String,
    pub policy_hash: String,
    pub rows: Vec<ReviewRow>,
    pub review_plan_hash: String,
    pub non_claims: Vec<String>,
}

pub fn build_review_report(
    graph: &ReducedGraph,
    sources: &BTreeMap<String, ObservedSource>,
    policy: &AmbientAnnotationsPolicy,
    open_only: bool,
) -> Result<ReviewReport, AnnotationError> {
    let policy_val = serde_json::to_value(policy)
        .map_err(|e| AnnotationError::new("annotation.review.serialize", e.to_string()))?;
    let policy_hash = blake3_hex(canonical_json(&policy_val).as_bytes());
    let mut rows = Vec::new();
    for id in &graph.open_tip_ids {
        let node = &graph.nodes[id];
        if open_only && !node.open {
            continue;
        }
        let observed = sources
            .get(&node.record.subject)
            .unwrap_or(&ObservedSource::Missing);
        let freshness = classify_span_freshness(node.annotation.span.as_ref(), observed)?;
        rows.push(ReviewRow {
            metabox_id: node.record.id.clone(),
            root_id: node.root_id.clone(),
            subject: node.record.subject.clone(),
            kind: node.annotation.kind.as_str().to_string(),
            open: node.open,
            freshness,
            span: node.annotation.span.clone(),
            tags: node.annotation.tags.clone(),
            message: node.annotation.message.clone(),
        });
    }
    rows.sort_by(|a, b| (&a.subject, &a.metabox_id).cmp(&(&b.subject, &b.metabox_id)));
    let hash_material = json!({
        "schema": REVIEW_PLAN_DOMAIN,
        "policy_hash": policy_hash,
        "open_only": open_only,
        "rows": rows,
    });
    let mut preimage = Vec::from(REVIEW_PLAN_DOMAIN.as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(canonical_json(&hash_material).as_bytes());
    let review_plan_hash = blake3_hex(&preimage);

    Ok(ReviewReport {
        schema: REVIEW_PLAN_DOMAIN.to_string(),
        policy_hash,
        rows,
        review_plan_hash,
        non_claims: NON_CLAIMS.iter().map(|s| (*s).to_string()).collect(),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompactionMode {
    Pack,
    PruneSuperseded,
    Epoch,
}

impl CompactionMode {
    pub fn parse(raw: &str) -> Result<Self, AnnotationError> {
        match raw {
            "pack" => Ok(Self::Pack),
            "prune-superseded" => Ok(Self::PruneSuperseded),
            "epoch" => Ok(Self::Epoch),
            _ => Err(AnnotationError::new(
                "annotation.compact.invalid_mode",
                format!("unknown compaction mode `{raw}`"),
            )),
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pack => "pack",
            Self::PruneSuperseded => "prune-superseded",
            Self::Epoch => "epoch",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionPlan {
    pub schema: String,
    pub mode: CompactionMode,
    pub policy_hash: String,
    pub before_stream_blake3: String,
    pub pack_blake3: String,
    pub after_stream_blake3: String,
    pub before_bytes: usize,
    pub after_bytes: usize,
    pub removed_ids: Vec<String>,
    pub retained_ids: Vec<String>,
    pub recoverable: bool,
    pub recovery_boundary: String,
    pub plan_hash: String,
    #[serde(skip)]
    pub after_bytes_vec: Vec<u8>,
}

pub fn plan_compaction(
    raw_bytes: &[u8],
    policy: &AmbientAnnotationsPolicy,
    mode: CompactionMode,
    observed_commits: &BTreeMap<String, bool>,
    epoch_meta: Option<(&str, &str, &str)>, // (issuer, created_at, subject)
) -> Result<CompactionPlan, AnnotationError> {
    let parsed = parse_log(raw_bytes, policy)?;
    let graph = reduce_annotations(&parsed, policy, observed_commits)?;
    if !graph.fork_conflicts.is_empty() {
        return Err(AnnotationError::new(
            "annotation.compact.fork_conflict",
            "cannot compact log with unresolved supersession fork conflicts",
        ));
    }

    let policy_hash = blake3_hex(
        canonical_json(
            &serde_json::to_value(policy)
                .map_err(|e| AnnotationError::new("annotation.compact.policy", e.to_string()))?,
        )
        .as_bytes(),
    );

    let before_stream_blake3 = parsed.stream_blake3.clone();
    let pack_blake3 = before_stream_blake3.clone();

    if mode == CompactionMode::Pack {
        let retained_ids: Vec<String> = parsed.records().map(|r| r.id.clone()).collect();
        let after_bytes_vec = raw_bytes.to_vec();
        return finalize_compaction_plan(CompactionPlanInputs {
            mode,
            policy_hash,
            before_stream_blake3,
            pack_blake3,
            before_bytes: raw_bytes.len(),
            after_bytes_vec,
            removed_ids: Vec::new(),
            retained_ids,
            recoverable: true,
            recovery_boundary:
                "lossless exact-byte pack preserves all records, comments, and framing".to_string(),
        });
    }

    // Identify whole closed root components (a root is retired iff root and all descendants in root_id are closed).
    let mut retired_roots: BTreeSet<String> = BTreeSet::new();
    for thread in &graph.threads {
        if !thread.open && matches!(thread.closure, ClosureEligibility::Closed { .. }) {
            let any_open_reply = graph
                .nodes
                .values()
                .any(|n| n.root_id == thread.root_id && n.open);
            if !any_open_reply {
                retired_roots.insert(thread.root_id.clone());
            }
        }
    }

    let mut candidate_removed: BTreeSet<String> = graph
        .nodes
        .iter()
        .filter(|(_, n)| retired_roots.contains(&n.root_id))
        .map(|(id, _)| id.clone())
        .collect();

    // Ensure full predecessor/reference closure of every surviving record is retained.
    let mut retained_ann: BTreeSet<String> = graph
        .nodes
        .keys()
        .filter(|id| !candidate_removed.contains(*id))
        .cloned()
        .collect();
    let mut queue: Vec<String> = retained_ann.iter().cloned().collect();
    while let Some(id) = queue.pop() {
        if let Some(node) = graph.nodes.get(&id) {
            for dep in [&node.annotation.references, &node.annotation.supersedes]
                .into_iter()
                .flatten()
            {
                if retained_ann.insert(dep.clone()) {
                    candidate_removed.remove(dep);
                    queue.push(dep.clone());
                }
            }
        }
    }

    // If any opaque record mentions a candidate-removed ID in its raw text, skip pruning that ID.
    if mode == CompactionMode::PruneSuperseded {
        for opaque_id in &graph.opaque_ids {
            let opaque_raw = parsed
                .records()
                .find(|r| &r.id == opaque_id)
                .map(|r| r.raw_line.as_str())
                .unwrap_or("");
            candidate_removed.retain(|id| !opaque_raw.contains(id.as_str()));
        }
    }

    let mut removed_ids: Vec<String> = candidate_removed.iter().cloned().collect();
    removed_ids.sort();

    let mut out_lines = Vec::new();
    let mut retained_ids = Vec::new();
    for line in &parsed.lines {
        match line {
            LogLine::Blank(s) | LogLine::Comment(s) => {
                out_lines.push(format!("{s}\n"));
            }
            LogLine::Record(rec) => {
                if candidate_removed.contains(&rec.id) {
                    continue;
                }
                retained_ids.push(rec.id.clone());
                out_lines.push(format!("{}\n", rec.raw_line));
            }
        }
    }

    if mode == CompactionMode::Epoch && !removed_ids.is_empty() {
        let (issuer, created_at, subject) =
            epoch_meta.unwrap_or(("cairn:compact", "1970-01-01T00:00:00Z", "."));
        if !is_valid_rfc3339_basic(created_at) {
            return Err(AnnotationError::new(
                "annotation.compact.invalid_timestamp",
                "epoch created_at must be valid RFC 3339",
            ));
        }
        let commitment = blake3_hex(canonical_json(&json!(removed_ids)).as_bytes());
        let epoch_body = json!({
            "previous_stream_blake3": before_stream_blake3,
            "pack_blake3": pack_blake3,
            "retired_count": removed_ids.len(),
            "retired_ids_blake3": commitment,
            "summary": format!("irreversible epoch checkpoint retiring {} closed annotation records", removed_ids.len()),
        });
        let mcf = format_metabox_mcf(
            RECORD_TYPE_EPOCH,
            subject,
            issuer,
            None,
            created_at,
            &epoch_body,
        )?;
        let epoch_id = blake3_hex(mcf.as_bytes());
        let line = serialize_metabox_record(
            RECORD_TYPE_EPOCH,
            subject,
            issuer,
            None,
            created_at,
            &epoch_id,
            &epoch_body,
        )?;
        retained_ids.push(epoch_id);
        out_lines.push(format!("{line}\n"));
    }

    let after_bytes_vec = out_lines.concat().into_bytes();
    let (recoverable, recovery_boundary) = match mode {
        CompactionMode::Pack => {
            return Err(AnnotationError::new(
                "annotation.compaction.invalid_mode",
                "pack compaction mode must return before destructive compaction",
            ));
        }
        CompactionMode::PruneSuperseded => (
            true,
            format!("retired components moved to verified pack `{pack_blake3}`; active ancestry and opaque rows retained"),
        ),
        CompactionMode::Epoch => (
            false,
            format!("irreversible epoch cut: original closed history is NOT recoverable from the active log alone (pack `{pack_blake3}` required for historical recovery)"),
        ),
    };

    finalize_compaction_plan(CompactionPlanInputs {
        mode,
        policy_hash,
        before_stream_blake3,
        pack_blake3,
        before_bytes: raw_bytes.len(),
        after_bytes_vec,
        removed_ids,
        retained_ids,
        recoverable,
        recovery_boundary,
    })
}

struct CompactionPlanInputs {
    mode: CompactionMode,
    policy_hash: String,
    before_stream_blake3: String,
    pack_blake3: String,
    before_bytes: usize,
    after_bytes_vec: Vec<u8>,
    removed_ids: Vec<String>,
    retained_ids: Vec<String>,
    recoverable: bool,
    recovery_boundary: String,
}

fn finalize_compaction_plan(
    inputs: CompactionPlanInputs,
) -> Result<CompactionPlan, AnnotationError> {
    let CompactionPlanInputs {
        mode,
        policy_hash,
        before_stream_blake3,
        pack_blake3,
        before_bytes,
        after_bytes_vec,
        removed_ids,
        retained_ids,
        recoverable,
        recovery_boundary,
    } = inputs;
    let after_stream_blake3 = blake3_hex(&after_bytes_vec);
    let after_bytes = after_bytes_vec.len();
    let plan_body = json!({
        "schema": COMPACT_PLAN_DOMAIN,
        "mode": mode.as_str(),
        "policy_hash": policy_hash,
        "before_stream_blake3": before_stream_blake3,
        "pack_blake3": pack_blake3,
        "after_stream_blake3": after_stream_blake3,
        "before_bytes": before_bytes,
        "after_bytes": after_bytes,
        "removed_ids": removed_ids,
        "retained_ids": retained_ids,
        "recoverable": recoverable,
        "recovery_boundary": recovery_boundary,
    });
    let mut preimage = Vec::from(COMPACT_PLAN_DOMAIN.as_bytes());
    preimage.push(0);
    preimage.extend_from_slice(canonical_json(&plan_body).as_bytes());
    let plan_hash = blake3_hex(&preimage);

    Ok(CompactionPlan {
        schema: COMPACT_PLAN_DOMAIN.to_string(),
        mode,
        policy_hash,
        before_stream_blake3,
        pack_blake3,
        after_stream_blake3,
        before_bytes,
        after_bytes,
        removed_ids,
        retained_ids,
        recoverable,
        recovery_boundary,
        plan_hash,
        after_bytes_vec,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct RecordFixture<'a> {
        subject: &'a str,
        issuer: &'a str,
        issuer_type: Option<&'a str>,
        created_at: &'a str,
        kind: AnnotationKind,
        message: &'a str,
        tags: Vec<&'a str>,
        references: Option<&'a str>,
        supersedes: Option<&'a str>,
        git_ref: Option<&'a str>,
    }

    fn mk_record(f: RecordFixture<'_>) -> MetaboxRecord {
        build_annotation_record(
            NewAnnotationRequest {
                subject: f.subject.to_string(),
                issuer: f.issuer.to_string(),
                issuer_type: f.issuer_type.map(ToString::to_string),
                created_at: f.created_at.to_string(),
                kind: f.kind,
                message: f.message.to_string(),
                span: None,
                tags: f.tags.into_iter().map(ToString::to_string).collect(),
                references: f.references.map(ToString::to_string),
                supersedes: f.supersedes.map(ToString::to_string),
                git_ref: f.git_ref.map(ToString::to_string),
            },
            &AmbientAnnotationsPolicy::default_local(),
        )
        .expect("build record")
    }

    #[test]
    fn metabox_v1_normalization_mcf_and_opaque_roundtrip() {
        let policy = AmbientAnnotationsPolicy::default_local();
        // Build an upstream-shaped JSONL with nested body extensions, absent issuer_type,
        // single-line span (end_line defaulted to start_line), and Unicode message.
        let body = json!({
            "kind": "concern",
            "message": "Last field is dropped — café",
            "span": { "start_line": 42, "end_line": 42 },
            "ext": { "z": 1, "a": [{ "d": 2, "c": 1 }] }
        });
        let mcf = format_metabox_mcf(
            "annotation",
            "src/parser.rs",
            "reviewer@example.org",
            None,
            "2026-12-01T10:00:00Z",
            &body,
        )
        .unwrap();
        // Fixed envelope slot order and absent issuer_type omitted:
        assert!(mcf.starts_with(r#"{"metabox":"1","type":"annotation","subject":"src/parser.rs","issuer":"reviewer@example.org","created_at":"2026-12-01T10:00:00Z","id":""#));
        assert!(!mcf.contains("issuer_type"));
        let id = blake3_hex(mcf.as_bytes());
        assert_eq!(id.len(), 64);

        // Input line uses unnormalized span (missing end_line) and empty tags + unsorted keys:
        let raw_line = format!(
            r#"{{"body":{{"ext":{{"z":1,"a":[{{"d":2,"c":1}}]}},"tags":[],"span":{{"start_line":42}},"message":"Last field is dropped — café","kind":"concern"}},"id":"{}","created_at":"2026-12-01T10:00:00Z","issuer":"reviewer@example.org","subject":"src/parser.rs","type":"annotation","metabox":"1"}}"#,
            id
        );
        let parsed = parse_record_line(&raw_line, &policy).unwrap();
        assert_eq!(parsed.id, id);
        assert_eq!(parsed.issuer_type, None);

        // Opaque unknown type round-trips cleanly without applying annotation defaults.
        let opaque_body = json!({"tags": [], "nested": {"b": 1, "a": 2}});
        let opaque_mcf = format_metabox_mcf(
            "x-custom-metric",
            "src/parser.rs",
            "bot",
            Some("agent"),
            "2026-12-01T10:01:00Z",
            &opaque_body,
        )
        .unwrap();
        let opaque_id = blake3_hex(opaque_mcf.as_bytes());
        let opaque_line = serialize_metabox_record(
            "x-custom-metric",
            "src/parser.rs",
            "bot",
            Some("agent"),
            "2026-12-01T10:01:00Z",
            &opaque_id,
            &opaque_body,
        )
        .unwrap();
        let log_bytes = format!("{raw_line}\n{opaque_line}\n").into_bytes();
        let log = parse_log(&log_bytes, &policy).unwrap();
        let graph = reduce_annotations(&log, &policy, &BTreeMap::new()).unwrap();
        assert_eq!(graph.opaque_ids, vec![opaque_id]);
        assert_eq!(graph.open_tip_ids, vec![id]);
    }

    #[test]
    fn rejects_duplicate_keys_bad_id_unsupported_version_and_excess_depth() {
        let policy = AmbientAnnotationsPolicy::default_local();
        let rec = mk_record(RecordFixture {
            subject: "src/a.rs",
            issuer: "u",
            issuer_type: None,
            created_at: "2026-12-01T00:00:00Z",
            kind: AnnotationKind::Concern,
            message: "hi",
            tags: vec![],
            references: None,
            supersedes: None,
            git_ref: None,
        });
        // Bad ID:
        let bad_id = rec.raw_line.replace(&rec.id, &"0".repeat(64));
        assert_eq!(
            parse_record_line(&bad_id, &policy).unwrap_err().class,
            "annotation.metabox.id_mismatch"
        );
        // Duplicate nested key:
        let dup_nested = r#"{"metabox":"1","type":"annotation","subject":"src/a.rs","issuer":"u","created_at":"2026-12-01T00:00:00Z","id":"0000000000000000000000000000000000000000000000000000000000000000","body":{"kind":"concern","message":"m","ext":{"k":1,"k":2}}}"#;
        assert_eq!(
            parse_record_line(dup_nested, &policy).unwrap_err().class,
            "annotation.json.duplicate_key"
        );
        // Unsupported version:
        let bad_ver = rec.raw_line.replace(r#""metabox":"1""#, r#""metabox":"2""#);
        assert_eq!(
            parse_record_line(&bad_ver, &policy).unwrap_err().class,
            "annotation.metabox.unsupported_version"
        );
        // Excess depth:
        let mut small_policy = policy.clone();
        small_policy.max_depth = 2;
        let deep = r#"{"metabox":"1","type":"annotation","subject":"src/a.rs","issuer":"u","created_at":"2026-12-01T00:00:00Z","id":"0000000000000000000000000000000000000000000000000000000000000000","body":{"kind":"concern","message":"m","a":{"b":{"c":1}}}}"#;
        assert_eq!(
            parse_record_line(deep, &small_policy).unwrap_err().class,
            "annotation.json.excess_depth"
        );
    }

    #[test]
    fn four_state_span_freshness_crlf_columns_and_diagnostics() {
        let src = "line one\r\nline two col8\r\nline three\r\n";
        let h2 = compute_span_content_hash(src, 2, 2).unwrap();
        let span_with_cols = Span {
            start_line: 2,
            end_line: 2,
            start_col: Some(2),
            end_col: Some(5),
            content_hash: Some(h2),
        };
        assert_eq!(
            classify_span_freshness(
                Some(&span_with_cols),
                &ObservedSource::Available(src.to_string())
            )
            .unwrap(),
            Freshness::Fresh
        );
        // Edit on following line leaves span Fresh:
        let src_other_line = "line one\r\nline two col8\r\nline THREE\r\n";
        assert_eq!(
            classify_span_freshness(
                Some(&span_with_cols),
                &ObservedSource::Available(src_other_line.to_string())
            )
            .unwrap(),
            Freshness::Fresh
        );
        // Edit at col 10 on same line causes Drifted (full-line hash!):
        let src_col_edit = "line one\r\nline two col9\r\nline three\r\n";
        assert_eq!(
            classify_span_freshness(
                Some(&span_with_cols),
                &ObservedSource::Available(src_col_edit.to_string())
            )
            .unwrap(),
            Freshness::Drifted
        );
        // EOF shorter or file missing -> Missing:
        assert_eq!(
            classify_span_freshness(
                Some(&span_with_cols),
                &ObservedSource::Available("only one\n".to_string())
            )
            .unwrap(),
            Freshness::Missing
        );
        assert_eq!(
            classify_span_freshness(Some(&span_with_cols), &ObservedSource::Missing).unwrap(),
            Freshness::Missing
        );
        // Unbound:
        assert_eq!(
            classify_span_freshness(None, &ObservedSource::Missing).unwrap(),
            Freshness::Unbound
        );
        // Diagnostic stays error, never Missing:
        assert!(classify_span_freshness(
            Some(&span_with_cols),
            &ObservedSource::Diagnostic("symlink rejected".to_string())
        )
        .is_err());
    }

    #[test]
    fn union_permutation_and_conflict_and_close_policy() {
        let policy = AmbientAnnotationsPolicy::default_local();
        let root = mk_record(RecordFixture {
            subject: "src/p.rs",
            issuer: "agent:a",
            issuer_type: Some("agent"),
            created_at: "2026-12-01T00:00:00Z",
            kind: AnnotationKind::Concern,
            message: "root",
            tags: vec!["session:s1"],
            references: None,
            supersedes: None,
            git_ref: None,
        });
        let reply = mk_record(RecordFixture {
            subject: "src/p.rs",
            issuer: "agent:b",
            issuer_type: Some("agent"),
            created_at: "2026-12-01T00:01:00Z",
            kind: AnnotationKind::Comment,
            message: "reply",
            tags: vec![],
            references: Some(&root.id),
            supersedes: None,
            git_ref: None,
        });
        let resolve = mk_record(RecordFixture {
            subject: "src/p.rs",
            issuer: "agent:a",
            issuer_type: Some("agent"),
            created_at: "2026-12-01T00:02:00Z",
            kind: AnnotationKind::Resolve,
            message: "obsolete now",
            tags: vec!["session:s1", "reason:obsolete"],
            references: None,
            supersedes: Some(&root.id),
            git_ref: None,
        });
        let forward = format!(
            "{}\n{}\n{}\n{}\n",
            root.raw_line, reply.raw_line, resolve.raw_line, root.raw_line
        );
        let reverse = format!(
            "{}\n{}\n{}\n",
            resolve.raw_line, reply.raw_line, root.raw_line
        );
        let g1 = reduce_annotations(
            &parse_log(forward.as_bytes(), &policy).unwrap(),
            &policy,
            &BTreeMap::new(),
        )
        .unwrap();
        let g2 = reduce_annotations(
            &parse_log(reverse.as_bytes(), &policy).unwrap(),
            &policy,
            &BTreeMap::new(),
        )
        .unwrap();
        assert_eq!(g1.threads, g2.threads);
        assert!(!g1.threads[0].open);
        assert!(matches!(
            &g1.threads[0].closure,
            ClosureEligibility::Closed { closing_id, basis, .. } if closing_id == &resolve.id && basis == "declared-self-session"
        ));
        // Replying to closed root is rejected naming closing_id:
        let err = resolve_writable_target(&g1, &root.id).unwrap_err();
        assert_eq!(err.class, "annotation.target.closed");
        assert!(err.message.contains(&resolve.id));

        // Needs-decision cannot be closed by agent self-session or commit ref or downgrade:
        let blocker = mk_record(RecordFixture {
            subject: "src/p.rs",
            issuer: "agent:a",
            issuer_type: Some("agent"),
            created_at: "2026-12-01T01:00:00Z",
            kind: AnnotationKind::Blocker,
            message: "needs decision",
            tags: vec!["session:s1", "status:needs-decision"],
            references: None,
            supersedes: None,
            git_ref: None,
        });
        let oid = format!("git:{}", "a".repeat(40));
        let agent_close = mk_record(RecordFixture {
            subject: "src/p.rs",
            issuer: "agent:a",
            issuer_type: Some("agent"),
            created_at: "2026-12-01T01:01:00Z",
            kind: AnnotationKind::Resolve,
            message: "fixed",
            tags: vec!["session:s1", "reason:fixed", "status:decided"],
            references: None,
            supersedes: Some(&blocker.id),
            git_ref: Some(&oid),
        });
        let mut commits = BTreeMap::new();
        commits.insert(oid, true);
        let g_dec = reduce_annotations(
            &parse_log(
                format!("{}\n{}\n", blocker.raw_line, agent_close.raw_line).as_bytes(),
                &policy,
            )
            .unwrap(),
            &policy,
            &commits,
        )
        .unwrap();
        assert!(g_dec.threads[0].open);
        assert!(matches!(
            g_dec.threads[0].closure,
            ClosureEligibility::IneligibleClosure { .. }
        ));
    }

    #[test]
    fn compaction_prune_and_epoch_preserve_live_ancestry() {
        let policy = AmbientAnnotationsPolicy::default_local();
        let closed_root = mk_record(RecordFixture {
            subject: "src/a.rs",
            issuer: "u",
            issuer_type: Some("human"),
            created_at: "2026-12-01T00:00:00Z",
            kind: AnnotationKind::Concern,
            message: "old",
            tags: vec![],
            references: None,
            supersedes: None,
            git_ref: None,
        });
        let closer = mk_record(RecordFixture {
            subject: "src/a.rs",
            issuer: "u",
            issuer_type: Some("human"),
            created_at: "2026-12-01T00:01:00Z",
            kind: AnnotationKind::Resolve,
            message: "done",
            tags: vec!["reason:wontfix"],
            references: None,
            supersedes: Some(&closed_root.id),
            git_ref: None,
        });
        let live_root = mk_record(RecordFixture {
            subject: "src/a.rs",
            issuer: "u",
            issuer_type: Some("human"),
            created_at: "2026-12-01T00:02:00Z",
            kind: AnnotationKind::Concern,
            message: "live",
            tags: vec![],
            references: None,
            supersedes: None,
            git_ref: None,
        });
        let live_reply = mk_record(RecordFixture {
            subject: "src/a.rs",
            issuer: "u",
            issuer_type: Some("human"),
            created_at: "2026-12-01T00:03:00Z",
            kind: AnnotationKind::Comment,
            message: "reply",
            tags: vec![],
            references: Some(&live_root.id),
            supersedes: None,
            git_ref: None,
        });
        let raw = format!(
            "{}\n{}\n{}\n{}\n",
            closed_root.raw_line, closer.raw_line, live_root.raw_line, live_reply.raw_line
        )
        .into_bytes();

        let prune = plan_compaction(
            &raw,
            &policy,
            CompactionMode::PruneSuperseded,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        assert!(prune.recoverable);
        assert_eq!(prune.removed_ids.len(), 2);
        assert_eq!(prune.retained_ids.len(), 2);
        let reparsed = parse_log(&prune.after_bytes_vec, &policy).unwrap();
        let g = reduce_annotations(&reparsed, &policy, &BTreeMap::new()).unwrap();
        assert_eq!(g.threads.len(), 1);
        assert_eq!(g.threads[0].root_id, live_root.id);

        let epoch = plan_compaction(
            &raw,
            &policy,
            CompactionMode::Epoch,
            &BTreeMap::new(),
            Some(("u", "2026-12-01T00:05:00Z", "src/a.rs")),
        )
        .unwrap();
        assert!(!epoch.recoverable);
        assert_eq!(epoch.removed_ids.len(), 2);
        let epoch_log = parse_log(&epoch.after_bytes_vec, &policy).unwrap();
        assert_eq!(epoch_log.records().count(), 3); // live_root, live_reply, epoch
    }
}
