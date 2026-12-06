//! Cairn policy schema drift and active lifecycle change conformance suite.
//!
//! # Dogfooding Root-Cause Diagnosis (Finding #4)
//!
//! Running the host user-profile binary `/etc/profiles/per-user/brittonr/bin/cairn`
//! (`cairn-0.1.0`) against this repository failed with:
//!
//! `error: failed to parse policy cairn-policy/generated/cairn-policy.json: policy has invalid field generated_agent_workflow_policy`
//!
//! Root cause:
//! - Kiln's repository (`flake.nix`, `vendor/cairn.source.json`,
//!   `vendor/cairn-verifier.source.json`, `cairn-policy/PROVENANCE.md`, and
//!   `cairn-policy/generated/cairn-policy.json`) is uniformly pinned to Cairn
//!   revision `317d3ff648f01a5ea1572e6126f4dd71bc7afa99` (`cairn-0.2.1`).
//! - Cairn `317d3ff6` (`cairn-0.2.1`) added required fields `command_catalog`
//!   and `entry` to `GeneratedAgentWorkflowPolicy`, which uses
//!   `#[serde(deny_unknown_fields)]`.
//! - The older host binary (`cairn-0.1.0`) does not know `command_catalog` or
//!   `entry`, so `serde_json::from_value` rejects them and maps the error to
//!   `PolicyError::InvalidField("generated_agent_workflow_policy")`.
//! - Running Kiln's pinned `cairn-0.2.1` (`nix run .#cairn -- validate --root .`
//!   and `policy export --check`) validates `cairn-policy/generated/cairn-policy.json`
//!   as fresh and all active `.cairn/changes/` packages with zero findings.
//!
//! This test suite enforces:
//! 1. Exact Cairn commit pin alignment across `flake.nix`, `vendor/`,
//!    `cairn-policy/PROVENANCE.md`, and `scripts/import-cairn-policy.sh`.
//! 2. Schema and `#[serde(deny_unknown_fields)]` parity between
//!    `cairn-policy/generated/cairn-policy.json` and the live vendored
//!    `vendor/cairn-verifier/crates/cairn-core` contract definitions, with
//!    fail-closed negative tests for unknown, missing, and drifted fields.
//! 3. Structural and DAG acyclicity validation across every active lifecycle
//!    package under `.cairn/changes/`, plus fail-closed negative tests.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_JSON_DEPTH: usize = 64;
const BLAKE3_HEX_LEN: usize = 64;
const ARCHIVE_DATE_PREFIX_LEN: usize = 11;
const REQUIRED_INITIAL_WORKFLOW_PROFILE: &str = "outcome-machine";
const EXPECTED_KILN_POLICY_NAME: &str = "kiln-default";
const NO_SPEC_DELTA_PROFILE: &str = "no-spec-delta";

const TRACKED_PHASE_1_TO_4_AND_DOGFOOD_CHANGES: &[&str] = &[
    "stream-exact-build-discovery",
    "qualify-distributed-nix-realization",
    "retain-terminal-attribute-roots",
    "extend-ci-triggers-and-step-plans",
    "stream-indexed-step-logs",
    "qualify-forge-ci-projections",
    "fence-trusted-workflow-effects",
    "shadow-buildbot-parity",
    "cut-over-onix-core-ci",
    "retire-legacy-ci-services",
    "dogfood-kiln-on-kiln",
];

// ---------------------------------------------------------------------------
// Strict RFC 8259 JSON parser (pure, bounded depth, duplicate-key rejecting)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum JsonValue {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<JsonValue>),
    Object(BTreeMap<String, JsonValue>),
}

impl JsonValue {
    fn as_object(&self) -> Option<&BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    fn as_object_mut(&mut self) -> Option<&mut BTreeMap<String, JsonValue>> {
        match self {
            Self::Object(map) => Some(map),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Array(_) => None,
        }
    }

    fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items.as_slice()),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }

    fn as_array_mut(&mut self) -> Option<&mut Vec<JsonValue>> {
        match self {
            Self::Array(items) => Some(items),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::String(_) | Self::Object(_) => {
                None
            }
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(text) => Some(text.as_str()),
            Self::Null | Self::Bool(_) | Self::Number(_) | Self::Array(_) | Self::Object(_) => None,
        }
    }
}

#[derive(Debug)]
struct JsonParser<'a> {
    input: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonParser<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            input,
            bytes: input.as_bytes(),
            pos: 0,
        }
    }

    fn parse(mut self) -> Result<JsonValue, String> {
        let value = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(format!("trailing JSON bytes at offset {}", self.pos));
        }
        Ok(value)
    }

    fn peek_byte(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump_byte(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek_byte(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, String> {
        if depth > MAX_JSON_DEPTH {
            return Err(String::from("JSON nesting exceeded maximum depth"));
        }
        self.skip_ws();
        let next_depth = depth.saturating_add(1);
        match self.peek_byte() {
            Some(b'{') => self.parse_object(next_depth),
            Some(b'[') => self.parse_array(next_depth),
            Some(b'"') => self.parse_string().map(JsonValue::String),
            Some(b't') => self
                .consume_literal(b"true")
                .map(|()| JsonValue::Bool(true)),
            Some(b'f') => self
                .consume_literal(b"false")
                .map(|()| JsonValue::Bool(false)),
            Some(b'n') => self.consume_literal(b"null").map(|()| JsonValue::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JsonValue::Number),
            Some(byte) => Err(format!(
                "unexpected byte 0x{byte:02x} in JSON at offset {}",
                self.pos
            )),
            None => Err(String::from("unexpected end of JSON input")),
        }
    }

    fn consume_literal(&mut self, expected: &[u8]) -> Result<(), String> {
        let end = self.pos.saturating_add(expected.len());
        if self.bytes.get(self.pos..end) == Some(expected) {
            self.pos = end;
            Ok(())
        } else {
            Err(format!("invalid JSON literal at offset {}", self.pos))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, String> {
        let _ = self.bump_byte();
        self.skip_ws();
        let mut map = BTreeMap::new();
        if self.peek_byte() == Some(b'}') {
            let _ = self.bump_byte();
            return Ok(JsonValue::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump_byte() != Some(b':') {
                return Err(format!(
                    "expected `:` in JSON object at offset {}",
                    self.pos
                ));
            }
            let value = self.parse_value(depth)?;
            if map.insert(key.clone(), value).is_some() {
                return Err(format!("duplicate JSON object key `{key}`"));
            }
            self.skip_ws();
            match self.bump_byte() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JsonValue::Object(map)),
                _ => {
                    return Err(format!(
                        "expected `,` or `}}` in JSON object at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, String> {
        let _ = self.bump_byte();
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek_byte() == Some(b']') {
            let _ = self.bump_byte();
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value(depth)?;
            items.push(value);
            self.skip_ws();
            match self.bump_byte() {
                Some(b',') => continue,
                Some(b']') => return Ok(JsonValue::Array(items)),
                _ => {
                    return Err(format!(
                        "expected `,` or `]` in JSON array at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, String> {
        let mut value: u16 = 0;
        for _ in 0..4 {
            let Some(byte) = self.bump_byte() else {
                return Err(String::from("truncated \\uXXXX escape in JSON string"));
            };
            let digit = match byte {
                b'0'..=b'9' => u16::from(byte - b'0'),
                b'a'..=b'f' => u16::from(byte - b'a' + 10),
                b'A'..=b'F' => u16::from(byte - b'A' + 10),
                _ => {
                    return Err(format!(
                        "invalid hex digit in \\uXXXX escape at offset {}",
                        self.pos
                    ));
                }
            };
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump_byte() != Some(b'"') {
            return Err(format!("expected `\"` at offset {}", self.pos));
        }
        let mut out = String::new();
        loop {
            let Some(rest) = self.input.get(self.pos..) else {
                return Err(String::from("unterminated JSON string"));
            };
            let Some(ch) = rest.chars().next() else {
                return Err(String::from("unterminated JSON string"));
            };
            self.pos = self.pos.saturating_add(ch.len_utf8());
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(escaped) = self.bump_byte() else {
                        return Err(String::from("truncated JSON string escape"));
                    };
                    match escaped {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.bump_byte() != Some(b'\\') || self.bump_byte() != Some(b'u')
                                {
                                    return Err(String::from(
                                        "missing low surrogate in JSON \\u escape",
                                    ));
                                }
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(String::from(
                                        "invalid low surrogate in JSON \\u escape",
                                    ));
                                }
                                let combined = 0x10000_u32
                                    + ((u32::from(code - 0xD800) << 10) | u32::from(low - 0xDC00));
                                let scalar = char::from_u32(combined).ok_or_else(|| {
                                    String::from("invalid Unicode scalar in surrogate pair")
                                })?;
                                out.push(scalar);
                            } else {
                                let scalar = char::from_u32(u32::from(code)).ok_or_else(|| {
                                    String::from("invalid Unicode scalar in \\u escape")
                                })?;
                                out.push(scalar);
                            }
                        }
                        other => {
                            return Err(format!(
                                "invalid JSON escape `\\x{other:02x}` at offset {}",
                                self.pos
                            ));
                        }
                    }
                }
                c if c.is_control() => {
                    return Err(format!(
                        "unescaped control character in JSON string at offset {}",
                        self.pos
                    ));
                }
                c => out.push(c),
            }
        }
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek_byte() == Some(b'-') {
            let _ = self.bump_byte();
        }
        let mut saw_digit = false;
        while let Some(b'0'..=b'9') = self.peek_byte() {
            saw_digit = true;
            let _ = self.bump_byte();
        }
        if !saw_digit {
            return Err(format!("invalid JSON number at offset {}", self.pos));
        }
        if self.peek_byte() == Some(b'.') {
            let _ = self.bump_byte();
            let mut saw_frac = false;
            while let Some(b'0'..=b'9') = self.peek_byte() {
                saw_frac = true;
                let _ = self.bump_byte();
            }
            if !saw_frac {
                return Err(format!(
                    "invalid JSON fractional number at offset {}",
                    self.pos
                ));
            }
        }
        if matches!(self.peek_byte(), Some(b'e' | b'E')) {
            let _ = self.bump_byte();
            if matches!(self.peek_byte(), Some(b'+' | b'-')) {
                let _ = self.bump_byte();
            }
            let mut saw_exp = false;
            while let Some(b'0'..=b'9') = self.peek_byte() {
                saw_exp = true;
                let _ = self.bump_byte();
            }
            if !saw_exp {
                return Err(format!("invalid JSON exponent at offset {}", self.pos));
            }
        }
        self.input
            .get(start..self.pos)
            .map(str::to_string)
            .ok_or_else(|| String::from("invalid slice while reading JSON number"))
    }
}

fn parse_json(text: &str) -> Result<JsonValue, String> {
    JsonParser::new(text).parse()
}

// ---------------------------------------------------------------------------
// Pure schema extraction from vendored `cairn-core` sources
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct VendoredPolicySchema {
    schema_version: String,
    field_set_digest: String,
    refresh_required_fields: BTreeSet<String>,
    workflow_policy_schema_v1: String,
    workflow_generator_version: String,
    workflow_struct_fields: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PolicyDriftError {
    NotAnObject {
        path: String,
    },
    MissingField {
        path: String,
        field: String,
    },
    UnknownField {
        path: String,
        field: String,
    },
    TypeMismatch {
        path: String,
        expected: &'static str,
    },
    ValueMismatch {
        path: String,
        expected: String,
        found: String,
    },
    UpstreamDivergence {
        field: String,
    },
}

fn extract_const_str(source: &str, const_name: &str) -> Result<String, String> {
    let needle = format!("pub const {const_name}: &str =");
    let (_, after) = source
        .split_once(&needle)
        .ok_or_else(|| format!("missing constant `{const_name}` in vendored cairn-core"))?;
    let (_, after_quote) = after
        .split_once('"')
        .ok_or_else(|| format!("missing opening quote for `{const_name}`"))?;
    let (value, _) = after_quote
        .split_once('"')
        .ok_or_else(|| format!("missing closing quote for `{const_name}`"))?;
    Ok(value.to_string())
}

fn extract_const_str_slice(source: &str, const_name: &str) -> Result<BTreeSet<String>, String> {
    let needle = format!("const {const_name}: &[&str] = &[");
    let (_, after) = source
        .split_once(&needle)
        .ok_or_else(|| format!("missing slice constant `{const_name}` in vendored cairn-core"))?;
    let (body, _) = after
        .split_once("];")
        .ok_or_else(|| format!("unterminated slice constant `{const_name}`"))?;
    let mut fields = BTreeSet::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(after_open) = trimmed.strip_prefix('"')
            && let Some((name, _)) = after_open.split_once('"')
        {
            fields.insert(name.to_string());
        }
    }
    if fields.is_empty() {
        return Err(format!(
            "slice constant `{const_name}` contained zero entries"
        ));
    }
    Ok(fields)
}

fn extract_pub_struct_fields(source: &str, struct_name: &str) -> Result<BTreeSet<String>, String> {
    let needle = format!("pub struct {struct_name} {{");
    let (_, after) = source
        .split_once(&needle)
        .ok_or_else(|| format!("missing struct `{struct_name}` in vendored cairn-core"))?;
    let (body, _) = after
        .split_once('}')
        .ok_or_else(|| format!("unterminated struct `{struct_name}`"))?;
    let mut fields = BTreeSet::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("pub ")
            && let Some((field, _)) = rest.split_once(':')
        {
            let name = field.trim();
            if !name.is_empty() {
                fields.insert(name.to_string());
            }
        }
    }
    if fields.is_empty() {
        return Err(format!("struct `{struct_name}` contained zero pub fields"));
    }
    Ok(fields)
}

fn parse_vendored_schema(
    schema_compat_rs: &str,
    workflow_model_rs: &str,
) -> Result<VendoredPolicySchema, String> {
    let schema_version = extract_const_str(schema_compat_rs, "CURRENT_POLICY_SCHEMA_VERSION")?;
    let field_set_digest = extract_const_str(schema_compat_rs, "CURRENT_POLICY_FIELD_SET_DIGEST")?;
    let refresh_required_fields =
        extract_const_str_slice(schema_compat_rs, "REFRESH_REQUIRED_FIELDS")?;
    let workflow_policy_schema_v1 = extract_const_str(
        workflow_model_rs,
        "GENERATED_AGENT_WORKFLOW_POLICY_SCHEMA_V1",
    )?;
    let workflow_generator_version = extract_const_str(
        workflow_model_rs,
        "GENERATED_AGENT_WORKFLOW_GENERATOR_VERSION",
    )?;

    let mut workflow_struct_fields = BTreeMap::new();
    for struct_name in [
        "GeneratedAgentWorkflowPolicy",
        "GeneratedWorkflowBounds",
        "GeneratedWorkflowCommandClass",
        "GeneratedWorkflowCommand",
        "GeneratedWorkflowEntryGuide",
        "GeneratedWorkflowDescriptor",
        "GeneratedWorkflowAdapter",
    ] {
        let fields = extract_pub_struct_fields(workflow_model_rs, struct_name)?;
        workflow_struct_fields.insert(struct_name.to_string(), fields);
    }

    Ok(VendoredPolicySchema {
        schema_version,
        field_set_digest,
        refresh_required_fields,
        workflow_policy_schema_v1,
        workflow_generator_version,
        workflow_struct_fields,
    })
}

fn check_exact_object_fields<'a>(
    value: &'a JsonValue,
    path: &str,
    expected_fields: &BTreeSet<String>,
) -> Result<&'a BTreeMap<String, JsonValue>, PolicyDriftError> {
    let obj = value
        .as_object()
        .ok_or_else(|| PolicyDriftError::NotAnObject {
            path: path.to_string(),
        })?;
    for expected in expected_fields {
        if !obj.contains_key(expected) {
            return Err(PolicyDriftError::MissingField {
                path: path.to_string(),
                field: expected.clone(),
            });
        }
    }
    for actual in obj.keys() {
        if !expected_fields.contains(actual) {
            return Err(PolicyDriftError::UnknownField {
                path: path.to_string(),
                field: actual.clone(),
            });
        }
    }
    Ok(obj)
}

fn require_non_empty_str<'a>(
    obj: &'a BTreeMap<String, JsonValue>,
    parent_path: &str,
    field: &str,
) -> Result<&'a str, PolicyDriftError> {
    let value = obj
        .get(field)
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: parent_path.to_string(),
            field: field.to_string(),
        })?;
    let text = value
        .as_str()
        .ok_or_else(|| PolicyDriftError::TypeMismatch {
            path: format!("{parent_path}.{field}"),
            expected: "string",
        })?;
    if text.is_empty() {
        return Err(PolicyDriftError::ValueMismatch {
            path: format!("{parent_path}.{field}"),
            expected: String::from("<non-empty string>"),
            found: String::new(),
        });
    }
    Ok(text)
}

fn require_array<'a>(
    obj: &'a BTreeMap<String, JsonValue>,
    parent_path: &str,
    field: &str,
) -> Result<&'a [JsonValue], PolicyDriftError> {
    let value = obj
        .get(field)
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: parent_path.to_string(),
            field: field.to_string(),
        })?;
    value
        .as_array()
        .ok_or_else(|| PolicyDriftError::TypeMismatch {
            path: format!("{parent_path}.{field}"),
            expected: "array",
        })
}

fn struct_fields<'a>(
    schema: &'a VendoredPolicySchema,
    name: &str,
) -> Result<&'a BTreeSet<String>, PolicyDriftError> {
    schema
        .workflow_struct_fields
        .get(name)
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: String::from("vendored_cairn_core"),
            field: name.to_string(),
        })
}

fn validate_policy_against_vendored_schema(
    policy: &JsonValue,
    vendored_policy: &JsonValue,
    schema: &VendoredPolicySchema,
) -> Result<(), PolicyDriftError> {
    let vendored_obj =
        vendored_policy
            .as_object()
            .ok_or_else(|| PolicyDriftError::NotAnObject {
                path: String::from("vendored_policy"),
            })?;
    let vendored_keys: BTreeSet<String> = vendored_obj.keys().cloned().collect();

    // Top-level key set must match the vendored cairn-core policy shape with no
    // missing or unknown top-level keys.
    let policy_obj = check_exact_object_fields(policy, "$", &vendored_keys)?;

    for required_top in &schema.refresh_required_fields {
        if !policy_obj.contains_key(required_top) {
            return Err(PolicyDriftError::MissingField {
                path: String::from("$"),
                field: required_top.clone(),
            });
        }
    }

    let name = require_non_empty_str(policy_obj, "$", "name")?;
    if name != EXPECTED_KILN_POLICY_NAME {
        return Err(PolicyDriftError::ValueMismatch {
            path: String::from("$.name"),
            expected: EXPECTED_KILN_POLICY_NAME.to_string(),
            found: name.to_string(),
        });
    }

    // Validate `policy_schema_compatibility` against vendored constants.
    let compat_value = policy_obj
        .get("policy_schema_compatibility")
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: String::from("$"),
            field: String::from("policy_schema_compatibility"),
        })?;
    let compat_expected = BTreeSet::from([
        String::from("schema_version"),
        String::from("producer"),
        String::from("field_set_digest"),
        String::from("refresh_command"),
    ]);
    let compat_obj = check_exact_object_fields(
        compat_value,
        "policy_schema_compatibility",
        &compat_expected,
    )?;
    let found_version =
        require_non_empty_str(compat_obj, "policy_schema_compatibility", "schema_version")?;
    if found_version != schema.schema_version {
        return Err(PolicyDriftError::ValueMismatch {
            path: String::from("policy_schema_compatibility.schema_version"),
            expected: schema.schema_version.clone(),
            found: found_version.to_string(),
        });
    }
    let found_digest = require_non_empty_str(
        compat_obj,
        "policy_schema_compatibility",
        "field_set_digest",
    )?;
    if found_digest.len() != BLAKE3_HEX_LEN
        || !found_digest.bytes().all(|b| b.is_ascii_hexdigit())
        || found_digest != schema.field_set_digest
    {
        return Err(PolicyDriftError::ValueMismatch {
            path: String::from("policy_schema_compatibility.field_set_digest"),
            expected: schema.field_set_digest.clone(),
            found: found_digest.to_string(),
        });
    }
    let _ = require_non_empty_str(compat_obj, "policy_schema_compatibility", "producer")?;
    let _ = require_non_empty_str(compat_obj, "policy_schema_compatibility", "refresh_command")?;

    // Validate `generated_agent_workflow_policy` recursively against every
    // `#[serde(deny_unknown_fields)]` struct in vendored `cairn-core`.
    let gawp_value = policy_obj
        .get("generated_agent_workflow_policy")
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: String::from("$"),
            field: String::from("generated_agent_workflow_policy"),
        })?;
    let gawp_obj = check_exact_object_fields(
        gawp_value,
        "generated_agent_workflow_policy",
        struct_fields(schema, "GeneratedAgentWorkflowPolicy")?,
    )?;

    let wf_schema = require_non_empty_str(gawp_obj, "generated_agent_workflow_policy", "schema")?;
    if wf_schema != schema.workflow_policy_schema_v1 {
        return Err(PolicyDriftError::ValueMismatch {
            path: String::from("generated_agent_workflow_policy.schema"),
            expected: schema.workflow_policy_schema_v1.clone(),
            found: wf_schema.to_string(),
        });
    }
    let wf_gen = require_non_empty_str(
        gawp_obj,
        "generated_agent_workflow_policy",
        "generator_version",
    )?;
    if wf_gen != schema.workflow_generator_version {
        return Err(PolicyDriftError::ValueMismatch {
            path: String::from("generated_agent_workflow_policy.generator_version"),
            expected: schema.workflow_generator_version.clone(),
            found: wf_gen.to_string(),
        });
    }

    if let Some(bounds) = gawp_obj.get("bounds") {
        let _ = check_exact_object_fields(
            bounds,
            "generated_agent_workflow_policy.bounds",
            struct_fields(schema, "GeneratedWorkflowBounds")?,
        )?;
    }
    if let Some(entry) = gawp_obj.get("entry") {
        let _ = check_exact_object_fields(
            entry,
            "generated_agent_workflow_policy.entry",
            struct_fields(schema, "GeneratedWorkflowEntryGuide")?,
        )?;
    }
    for (array_field, struct_name) in [
        ("command_classes", "GeneratedWorkflowCommandClass"),
        ("command_catalog", "GeneratedWorkflowCommand"),
        ("descriptors", "GeneratedWorkflowDescriptor"),
        ("adapters", "GeneratedWorkflowAdapter"),
    ] {
        let expected = struct_fields(schema, struct_name)?;
        let items = require_array(gawp_obj, "generated_agent_workflow_policy", array_field)?;
        if items.is_empty() {
            return Err(PolicyDriftError::ValueMismatch {
                path: format!("generated_agent_workflow_policy.{array_field}"),
                expected: String::from("<non-empty array>"),
                found: String::from("[]"),
            });
        }
        for (index, item) in items.iter().enumerate() {
            let item_path = format!("generated_agent_workflow_policy.{array_field}[{index}]");
            let _ = check_exact_object_fields(item, &item_path, expected)?;
        }
    }

    // Kiln overlays only name, refresh_command, and traceability roots;
    // `generated_agent_workflow_policy` must match the vendored upstream export verbatim.
    let vendored_gawp = vendored_obj
        .get("generated_agent_workflow_policy")
        .ok_or_else(|| PolicyDriftError::MissingField {
            path: String::from("vendored_policy"),
            field: String::from("generated_agent_workflow_policy"),
        })?;
    if gawp_value != vendored_gawp {
        return Err(PolicyDriftError::UpstreamDivergence {
            field: String::from("generated_agent_workflow_policy"),
        });
    }

    // Required initial workflow profile (`outcome-machine`) must remain present.
    let wf_policy_obj = policy_obj
        .get("workflow_profile_policy")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| PolicyDriftError::NotAnObject {
            path: String::from("workflow_profile_policy"),
        })?;
    let allowed_profiles =
        require_array(wf_policy_obj, "workflow_profile_policy", "allowed_profiles")?;
    let has_outcome_machine = allowed_profiles
        .iter()
        .any(|entry| entry.as_str() == Some(REQUIRED_INITIAL_WORKFLOW_PROFILE));
    if !has_outcome_machine {
        return Err(PolicyDriftError::MissingField {
            path: String::from("workflow_profile_policy.allowed_profiles"),
            field: REQUIRED_INITIAL_WORKFLOW_PROFILE.to_string(),
        });
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Pure structural + DAG validation for `.cairn/changes/`
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct ChangePolicyRules {
    default_profile: String,
    allowed_profiles: BTreeSet<String>,
    forbidden_selection_sources: BTreeSet<String>,
    allowed_groups: BTreeSet<String>,
    group_prefixes: Vec<String>,
    allowed_statuses: BTreeSet<String>,
}

#[derive(Debug, Clone)]
struct SpecDocSnapshot {
    relative_path: String,
    contents: String,
}

#[derive(Debug, Clone)]
struct ChangePackageSnapshot {
    name: String,
    proposal_md: Option<String>,
    design_md: Option<String>,
    tasks_md: Option<String>,
    metadata_json: Option<String>,
    dependencies_json: Option<String>,
    specs: Vec<SpecDocSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ChangeValidationError {
    MissingRequiredFile {
        change: String,
        file: &'static str,
    },
    EmptyRequiredFile {
        change: String,
        file: &'static str,
    },
    MissingHeading {
        change: String,
        file: &'static str,
        heading: &'static str,
    },
    MissingTaskCheckbox {
        change: String,
    },
    MalformedJson {
        change: String,
        file: &'static str,
        detail: String,
    },
    InvalidWorkflowProfile {
        change: String,
        profile: String,
    },
    ForbiddenSelectionSource {
        change: String,
        source: String,
    },
    InvalidStatus {
        change: String,
        status: String,
    },
    InvalidGroup {
        change: String,
        group: String,
    },
    MissingSpecDelta {
        change: String,
    },
    InsufficientSpecSubstance {
        change: String,
        path: String,
    },
    SelfDependency {
        change: String,
    },
    UnknownDependency {
        change: String,
        target: String,
    },
    DependencyCycle {
        cycle: Vec<String>,
    },
}

fn extract_change_policy_rules(policy: &JsonValue) -> Result<ChangePolicyRules, String> {
    let root = policy
        .as_object()
        .ok_or_else(|| String::from("policy root must be an object"))?;
    let wf = root
        .get("workflow_profile_policy")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| String::from("missing workflow_profile_policy object"))?;
    let default_profile = wf
        .get("default_profile")
        .and_then(JsonValue::as_str)
        .ok_or_else(|| String::from("missing workflow_profile_policy.default_profile"))?
        .to_string();
    let collect_strings =
        |obj: &BTreeMap<String, JsonValue>, key: &str| -> Result<Vec<String>, String> {
            let items = obj
                .get(key)
                .and_then(JsonValue::as_array)
                .ok_or_else(|| format!("missing string array `{key}`"))?;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let text = item
                    .as_str()
                    .ok_or_else(|| format!("non-string element in `{key}`"))?;
                out.push(text.to_string());
            }
            Ok(out)
        };
    let allowed_profiles = collect_strings(wf, "allowed_profiles")?
        .into_iter()
        .collect();
    let forbidden_selection_sources = collect_strings(wf, "forbidden_selection_sources")?
        .into_iter()
        .collect();

    let meta = root
        .get("change_metadata_policy")
        .and_then(JsonValue::as_object)
        .ok_or_else(|| String::from("missing change_metadata_policy object"))?;
    let allowed_groups = collect_strings(meta, "allowed_groups")?
        .into_iter()
        .collect();
    let group_prefixes = collect_strings(meta, "group_prefixes")?;
    let allowed_statuses = collect_strings(meta, "statuses")?.into_iter().collect();

    Ok(ChangePolicyRules {
        default_profile,
        allowed_profiles,
        forbidden_selection_sources,
        allowed_groups,
        group_prefixes,
        allowed_statuses,
    })
}

fn has_markdown_heading(doc: &str, heading: &str) -> bool {
    doc.lines().any(|line| line.trim() == heading)
}

fn has_task_checkbox(doc: &str) -> bool {
    doc.lines().any(|line| {
        let trimmed = line.trim_start();
        trimmed.starts_with("- [ ]")
            || trimmed.starts_with("- [x]")
            || trimmed.starts_with("- [X]")
            || trimmed.starts_with("- [~]")
    })
}

fn parse_depends_on_list(
    obj: &BTreeMap<String, JsonValue>,
    change: &str,
    file: &'static str,
) -> Result<Vec<String>, ChangeValidationError> {
    let Some(raw) = obj.get("depends_on") else {
        return Ok(Vec::new());
    };
    let items = raw
        .as_array()
        .ok_or_else(|| ChangeValidationError::MalformedJson {
            change: change.to_string(),
            file,
            detail: String::from("`depends_on` must be an array"),
        })?;
    let mut deps = Vec::with_capacity(items.len());
    for item in items {
        let dep = item.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
            ChangeValidationError::MalformedJson {
                change: change.to_string(),
                file,
                detail: String::from("`depends_on` entries must be non-empty strings"),
            }
        })?;
        deps.push(dep.to_string());
    }
    Ok(deps)
}

fn validate_changes_snapshots(
    packages: &[ChangePackageSnapshot],
    archived_names: &BTreeSet<String>,
    rules: &ChangePolicyRules,
) -> Result<(), ChangeValidationError> {
    let active_names: BTreeSet<String> = packages.iter().map(|pkg| pkg.name.clone()).collect();
    let mut edges: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();

    for pkg in packages {
        let proposal = pkg.proposal_md.as_deref().ok_or_else(|| {
            ChangeValidationError::MissingRequiredFile {
                change: pkg.name.clone(),
                file: "proposal.md",
            }
        })?;
        if proposal.trim().is_empty() {
            return Err(ChangeValidationError::EmptyRequiredFile {
                change: pkg.name.clone(),
                file: "proposal.md",
            });
        }
        let design =
            pkg.design_md
                .as_deref()
                .ok_or_else(|| ChangeValidationError::MissingRequiredFile {
                    change: pkg.name.clone(),
                    file: "design.md",
                })?;
        if design.trim().is_empty() {
            return Err(ChangeValidationError::EmptyRequiredFile {
                change: pkg.name.clone(),
                file: "design.md",
            });
        }
        let tasks =
            pkg.tasks_md
                .as_deref()
                .ok_or_else(|| ChangeValidationError::MissingRequiredFile {
                    change: pkg.name.clone(),
                    file: "tasks.md",
                })?;
        if tasks.trim().is_empty() {
            return Err(ChangeValidationError::EmptyRequiredFile {
                change: pkg.name.clone(),
                file: "tasks.md",
            });
        }
        if !has_task_checkbox(tasks) {
            return Err(ChangeValidationError::MissingTaskCheckbox {
                change: pkg.name.clone(),
            });
        }

        let mut profile_id = rules.default_profile.clone();
        let mut change_deps: BTreeSet<String> = BTreeSet::new();

        if let Some(meta_text) = pkg.metadata_json.as_deref() {
            let meta_val =
                parse_json(meta_text).map_err(|detail| ChangeValidationError::MalformedJson {
                    change: pkg.name.clone(),
                    file: "metadata.json",
                    detail,
                })?;
            let meta_obj =
                meta_val
                    .as_object()
                    .ok_or_else(|| ChangeValidationError::MalformedJson {
                        change: pkg.name.clone(),
                        file: "metadata.json",
                        detail: String::from("metadata.json root must be an object"),
                    })?;

            if let Some(wp) = meta_obj.get("workflow_profile") {
                let wp_obj =
                    wp.as_object()
                        .ok_or_else(|| ChangeValidationError::MalformedJson {
                            change: pkg.name.clone(),
                            file: "metadata.json",
                            detail: String::from("workflow_profile must be an object"),
                        })?;
                let id = wp_obj
                    .get("id")
                    .and_then(JsonValue::as_str)
                    .ok_or_else(|| ChangeValidationError::MalformedJson {
                        change: pkg.name.clone(),
                        file: "metadata.json",
                        detail: String::from("workflow_profile.id must be a string"),
                    })?;
                if !rules.allowed_profiles.contains(id) {
                    return Err(ChangeValidationError::InvalidWorkflowProfile {
                        change: pkg.name.clone(),
                        profile: id.to_string(),
                    });
                }
                profile_id = id.to_string();

                let source = wp_obj
                    .get("source")
                    .and_then(JsonValue::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| ChangeValidationError::MalformedJson {
                        change: pkg.name.clone(),
                        file: "metadata.json",
                        detail: String::from("workflow_profile.source must be a non-empty string"),
                    })?;
                if rules.forbidden_selection_sources.contains(source) {
                    return Err(ChangeValidationError::ForbiddenSelectionSource {
                        change: pkg.name.clone(),
                        source: source.to_string(),
                    });
                }
            }

            if let Some(status_val) = meta_obj.get("status")
                && !matches!(status_val, JsonValue::Null)
            {
                let status =
                    status_val
                        .as_str()
                        .ok_or_else(|| ChangeValidationError::MalformedJson {
                            change: pkg.name.clone(),
                            file: "metadata.json",
                            detail: String::from("status must be a string or null"),
                        })?;
                if !rules.allowed_statuses.contains(status) {
                    return Err(ChangeValidationError::InvalidStatus {
                        change: pkg.name.clone(),
                        status: status.to_string(),
                    });
                }
            }

            if let Some(groups_val) = meta_obj.get("groups") {
                let groups =
                    groups_val
                        .as_array()
                        .ok_or_else(|| ChangeValidationError::MalformedJson {
                            change: pkg.name.clone(),
                            file: "metadata.json",
                            detail: String::from("groups must be an array"),
                        })?;
                for group_val in groups {
                    let group =
                        group_val
                            .as_str()
                            .ok_or_else(|| ChangeValidationError::MalformedJson {
                                change: pkg.name.clone(),
                                file: "metadata.json",
                                detail: String::from("groups entries must be strings"),
                            })?;
                    let permitted = rules.allowed_groups.contains(group)
                        || rules
                            .group_prefixes
                            .iter()
                            .any(|prefix| group.starts_with(prefix));
                    if !permitted {
                        return Err(ChangeValidationError::InvalidGroup {
                            change: pkg.name.clone(),
                            group: group.to_string(),
                        });
                    }
                }
            }

            for dep in parse_depends_on_list(meta_obj, &pkg.name, "metadata.json")? {
                change_deps.insert(dep);
            }
        }

        if let Some(deps_text) = pkg.dependencies_json.as_deref() {
            let deps_val =
                parse_json(deps_text).map_err(|detail| ChangeValidationError::MalformedJson {
                    change: pkg.name.clone(),
                    file: "dependencies.json",
                    detail,
                })?;
            let deps_obj =
                deps_val
                    .as_object()
                    .ok_or_else(|| ChangeValidationError::MalformedJson {
                        change: pkg.name.clone(),
                        file: "dependencies.json",
                        detail: String::from("dependencies.json root must be an object"),
                    })?;
            for dep in parse_depends_on_list(deps_obj, &pkg.name, "dependencies.json")? {
                change_deps.insert(dep);
            }
        }

        for heading in ["## Why", "## What Changes"] {
            if !has_markdown_heading(proposal, heading) {
                return Err(ChangeValidationError::MissingHeading {
                    change: pkg.name.clone(),
                    file: "proposal.md",
                    heading,
                });
            }
        }
        if profile_id != NO_SPEC_DELTA_PROFILE && !has_markdown_heading(proposal, "## Impact") {
            return Err(ChangeValidationError::MissingHeading {
                change: pkg.name.clone(),
                file: "proposal.md",
                heading: "## Impact",
            });
        }

        if profile_id != NO_SPEC_DELTA_PROFILE && pkg.specs.is_empty() {
            return Err(ChangeValidationError::MissingSpecDelta {
                change: pkg.name.clone(),
            });
        }
        for spec in &pkg.specs {
            let has_req = spec
                .contents
                .lines()
                .any(|line| line.trim_start().starts_with("### Requirement:"));
            let has_scenario = spec
                .contents
                .lines()
                .any(|line| line.trim_start().starts_with("#### Scenario:"));
            if !has_req || !has_scenario {
                return Err(ChangeValidationError::InsufficientSpecSubstance {
                    change: pkg.name.clone(),
                    path: spec.relative_path.clone(),
                });
            }
        }

        for dep in &change_deps {
            if dep == &pkg.name {
                return Err(ChangeValidationError::SelfDependency {
                    change: pkg.name.clone(),
                });
            }
            if !active_names.contains(dep) && !archived_names.contains(dep) {
                return Err(ChangeValidationError::UnknownDependency {
                    change: pkg.name.clone(),
                    target: dep.clone(),
                });
            }
        }

        edges.insert(pkg.name.clone(), change_deps);
    }

    // Verify dependency DAG acyclicity via deterministic 3-color DFS.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum VisitState {
        Visiting,
        Visited,
    }

    fn dfs(
        node: &str,
        edges: &BTreeMap<String, BTreeSet<String>>,
        state: &mut BTreeMap<String, VisitState>,
        stack: &mut Vec<String>,
    ) -> Result<(), ChangeValidationError> {
        state.insert(node.to_string(), VisitState::Visiting);
        stack.push(node.to_string());
        if let Some(neighbors) = edges.get(node) {
            for next in neighbors {
                if !edges.contains_key(next) {
                    continue;
                }
                match state.get(next).copied() {
                    Some(VisitState::Visiting) => {
                        let mut cycle = stack.clone();
                        cycle.push(next.clone());
                        return Err(ChangeValidationError::DependencyCycle { cycle });
                    }
                    Some(VisitState::Visited) => {}
                    None => dfs(next, edges, state, stack)?,
                }
            }
        }
        let _ = stack.pop();
        state.insert(node.to_string(), VisitState::Visited);
        Ok(())
    }

    let mut state = BTreeMap::new();
    let mut stack = Vec::new();
    for node in edges.keys() {
        if !state.contains_key(node) {
            dfs(node, &edges, &mut state, &mut stack)?;
        }
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Imperative shell loaders (repository filesystem I/O)
// ---------------------------------------------------------------------------

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read_repo_file(relative: &str) -> Result<String, String> {
    let path = repo_root().join(relative);
    fs::read_to_string(&path).map_err(|err| format!("failed to read {}: {err}", path.display()))
}

fn load_live_policy_and_schema() -> Result<(JsonValue, JsonValue, VendoredPolicySchema), String> {
    let kiln_policy_text = read_repo_file("cairn-policy/generated/cairn-policy.json")?;
    let vendored_policy_text =
        read_repo_file("vendor/cairn-verifier/cairn-policy/generated/cairn-policy.json")?;
    let schema_compat_rs = read_repo_file(
        "vendor/cairn-verifier/crates/cairn-core/src/verified/policy/schema_compatibility.rs",
    )?;
    let workflow_model_rs = read_repo_file(
        "vendor/cairn-verifier/crates/cairn-core/src/verified/generated_agent_workflow/model.rs",
    )?;

    let kiln_policy = parse_json(&kiln_policy_text)?;
    let vendored_policy = parse_json(&vendored_policy_text)?;
    let schema = parse_vendored_schema(&schema_compat_rs, &workflow_model_rs)?;
    Ok((kiln_policy, vendored_policy, schema))
}

fn strip_archive_date_prefix(dir_name: &str) -> &str {
    let bytes = dir_name.as_bytes();
    if bytes.len() > ARCHIVE_DATE_PREFIX_LEN {
        let is_date_prefix = bytes
            .get(0..4)
            .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
            && bytes.get(4) == Some(&b'-')
            && bytes
                .get(5..7)
                .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
            && bytes.get(7) == Some(&b'-')
            && bytes
                .get(8..10)
                .is_some_and(|s| s.iter().all(u8::is_ascii_digit))
            && bytes.get(10) == Some(&b'-');
        if is_date_prefix {
            return dir_name.get(ARCHIVE_DATE_PREFIX_LEN..).unwrap_or(dir_name);
        }
    }
    dir_name
}

fn collect_spec_docs(change_dir: &Path) -> Result<Vec<SpecDocSnapshot>, String> {
    let specs_dir = change_dir.join("specs");
    if !specs_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut specs = Vec::new();
    let entries = fs::read_dir(&specs_dir)
        .map_err(|err| format!("failed to read {}: {err}", specs_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read_dir entry error: {err}"))?;
        let path = entry.path();
        if path.is_dir() {
            let spec_file = path.join("spec.md");
            if spec_file.is_file() {
                let contents = fs::read_to_string(&spec_file)
                    .map_err(|err| format!("failed to read {}: {err}", spec_file.display()))?;
                let topic = entry.file_name().to_string_lossy().into_owned();
                specs.push(SpecDocSnapshot {
                    relative_path: format!("specs/{topic}/spec.md"),
                    contents,
                });
            }
        }
    }
    specs.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(specs)
}

fn read_optional_file(path: &Path) -> Result<Option<String>, String> {
    if !path.is_file() {
        return Ok(None);
    }
    fs::read_to_string(path)
        .map(Some)
        .map_err(|err| format!("failed to read {}: {err}", path.display()))
}

fn load_repo_changes() -> Result<(Vec<ChangePackageSnapshot>, BTreeSet<String>), String> {
    let changes_root = repo_root().join(".cairn/changes");
    let mut packages = Vec::new();
    let entries = fs::read_dir(&changes_root)
        .map_err(|err| format!("failed to read {}: {err}", changes_root.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| format!("read_dir entry error: {err}"))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        packages.push(ChangePackageSnapshot {
            name,
            proposal_md: read_optional_file(&path.join("proposal.md"))?,
            design_md: read_optional_file(&path.join("design.md"))?,
            tasks_md: read_optional_file(&path.join("tasks.md"))?,
            metadata_json: read_optional_file(&path.join("metadata.json"))?,
            dependencies_json: read_optional_file(&path.join("dependencies.json"))?,
            specs: collect_spec_docs(&path)?,
        });
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name));

    let mut archived = BTreeSet::new();
    let archive_root = repo_root().join(".cairn/archive");
    if archive_root.is_dir() {
        let entries = fs::read_dir(&archive_root)
            .map_err(|err| format!("failed to read {}: {err}", archive_root.display()))?;
        for entry in entries {
            let entry = entry.map_err(|err| format!("read_dir entry error: {err}"))?;
            if entry.path().is_dir() {
                let raw = entry.file_name().to_string_lossy().into_owned();
                archived.insert(strip_archive_date_prefix(&raw).to_string());
                archived.insert(raw);
            }
        }
    }

    Ok((packages, archived))
}

// ---------------------------------------------------------------------------
// Conformance regression tests
// ---------------------------------------------------------------------------

#[test]
fn cairn_pin_revisions_are_aligned_across_repo() -> Result<(), String> {
    let cairn_source = parse_json(&read_repo_file("vendor/cairn.source.json")?)?;
    let verifier_source = parse_json(&read_repo_file("vendor/cairn-verifier.source.json")?)?;
    let provenance = read_repo_file("cairn-policy/PROVENANCE.md")?;
    let import_script = read_repo_file("scripts/import-cairn-policy.nu")?;
    let flake_nix = read_repo_file("flake.nix")?;

    let cairn_commit = cairn_source
        .as_object()
        .and_then(|obj| obj.get("source_commit"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| String::from("vendor/cairn.source.json missing source_commit"))?;
    let verifier_commit = verifier_source
        .as_object()
        .and_then(|obj| obj.get("source_commit"))
        .and_then(JsonValue::as_str)
        .ok_or_else(|| String::from("vendor/cairn-verifier.source.json missing source_commit"))?;

    if cairn_commit != verifier_commit {
        return Err(format!(
            "vendor pin drift: vendor/cairn.source.json={cairn_commit} != vendor/cairn-verifier.source.json={verifier_commit}"
        ));
    }
    if !provenance.contains(cairn_commit) {
        return Err(format!(
            "cairn-policy/PROVENANCE.md does not record pinned revision {cairn_commit}"
        ));
    }
    let expected_script_pin = format!("const REVISION = \"{cairn_commit}\"");
    if !import_script.contains(&expected_script_pin) {
        return Err(format!(
            "scripts/import-cairn-policy.nu missing `{expected_script_pin}`"
        ));
    }
    let expected_flake_url = format!("github:OnixResearch/cairn/{cairn_commit}");
    if !flake_nix.contains(&expected_flake_url) {
        return Err(format!(
            "flake.nix does not pin cairn input to `{expected_flake_url}`"
        ));
    }
    Ok(())
}

#[test]
fn kiln_cairn_policy_matches_vendored_cairn_core_schema() -> Result<(), String> {
    let (kiln_policy, vendored_policy, schema) = load_live_policy_and_schema()?;
    validate_policy_against_vendored_schema(&kiln_policy, &vendored_policy, &schema)
        .map_err(|err| format!("kiln cairn-policy drifted from vendored cairn-core: {err:?}"))
}

#[test]
fn unknown_or_invalid_policy_fields_fail_closed() -> Result<(), String> {
    let (kiln_policy, vendored_policy, schema) = load_live_policy_and_schema()?;

    // 1. Unknown top-level field must fail closed.
    let mut unknown_top = kiln_policy.clone();
    unknown_top
        .as_object_mut()
        .ok_or_else(|| String::from("policy root must be object"))?
        .insert(String::from("rogue_unknown_field"), JsonValue::Bool(true));
    assert_eq!(
        validate_policy_against_vendored_schema(&unknown_top, &vendored_policy, &schema),
        Err(PolicyDriftError::UnknownField {
            path: String::from("$"),
            field: String::from("rogue_unknown_field"),
        })
    );

    // 2. Missing required top-level `generated_agent_workflow_policy` must fail closed.
    let mut missing_gawp = kiln_policy.clone();
    let _ = missing_gawp
        .as_object_mut()
        .ok_or_else(|| String::from("policy root must be object"))?
        .remove("generated_agent_workflow_policy");
    assert_eq!(
        validate_policy_against_vendored_schema(&missing_gawp, &vendored_policy, &schema),
        Err(PolicyDriftError::MissingField {
            path: String::from("$"),
            field: String::from("generated_agent_workflow_policy"),
        })
    );

    // 3. Unknown field inside `generated_agent_workflow_policy` must fail closed
    //    (matching `#[serde(deny_unknown_fields)]` in vendored `cairn-core`).
    let mut unknown_gawp = kiln_policy.clone();
    unknown_gawp
        .as_object_mut()
        .and_then(|obj| obj.get_mut("generated_agent_workflow_policy"))
        .and_then(JsonValue::as_object_mut)
        .ok_or_else(|| String::from("missing generated_agent_workflow_policy object"))?
        .insert(
            String::from("unexpected_workflow_field"),
            JsonValue::String(String::from("stale")),
        );
    assert_eq!(
        validate_policy_against_vendored_schema(&unknown_gawp, &vendored_policy, &schema),
        Err(PolicyDriftError::UnknownField {
            path: String::from("generated_agent_workflow_policy"),
            field: String::from("unexpected_workflow_field"),
        })
    );

    // 4. Removing `command_catalog` or `entry` (the exact cairn-0.1.0 vs cairn-0.2.1
    //    schema drift boundary) must fail closed.
    for required_field in ["command_catalog", "entry"] {
        let mut drifted = kiln_policy.clone();
        let _ = drifted
            .as_object_mut()
            .and_then(|obj| obj.get_mut("generated_agent_workflow_policy"))
            .and_then(JsonValue::as_object_mut)
            .ok_or_else(|| String::from("missing generated_agent_workflow_policy object"))?
            .remove(required_field);
        assert_eq!(
            validate_policy_against_vendored_schema(&drifted, &vendored_policy, &schema),
            Err(PolicyDriftError::MissingField {
                path: String::from("generated_agent_workflow_policy"),
                field: required_field.to_string(),
            })
        );
    }

    // 5. Unknown field inside nested `generated_agent_workflow_policy.entry` and
    //    `generated_agent_workflow_policy.command_catalog[0]` must fail closed.
    let mut unknown_entry = kiln_policy.clone();
    unknown_entry
        .as_object_mut()
        .and_then(|obj| obj.get_mut("generated_agent_workflow_policy"))
        .and_then(JsonValue::as_object_mut)
        .and_then(|gawp| gawp.get_mut("entry"))
        .and_then(JsonValue::as_object_mut)
        .ok_or_else(|| String::from("missing generated_agent_workflow_policy.entry"))?
        .insert(String::from("legacy_extra"), JsonValue::Null);
    assert_eq!(
        validate_policy_against_vendored_schema(&unknown_entry, &vendored_policy, &schema),
        Err(PolicyDriftError::UnknownField {
            path: String::from("generated_agent_workflow_policy.entry"),
            field: String::from("legacy_extra"),
        })
    );

    let mut unknown_cmd = kiln_policy.clone();
    unknown_cmd
        .as_object_mut()
        .and_then(|obj| obj.get_mut("generated_agent_workflow_policy"))
        .and_then(JsonValue::as_object_mut)
        .and_then(|gawp| gawp.get_mut("command_catalog"))
        .and_then(JsonValue::as_array_mut)
        .and_then(|items| items.first_mut())
        .and_then(JsonValue::as_object_mut)
        .ok_or_else(|| String::from("missing generated_agent_workflow_policy.command_catalog[0]"))?
        .insert(String::from("extra_route_field"), JsonValue::Bool(false));
    assert_eq!(
        validate_policy_against_vendored_schema(&unknown_cmd, &vendored_policy, &schema),
        Err(PolicyDriftError::UnknownField {
            path: String::from("generated_agent_workflow_policy.command_catalog[0]"),
            field: String::from("extra_route_field"),
        })
    );

    // 6. Unsupported `policy_schema_compatibility.schema_version` must fail closed.
    let mut wrong_version = kiln_policy.clone();
    wrong_version
        .as_object_mut()
        .and_then(|obj| obj.get_mut("policy_schema_compatibility"))
        .and_then(JsonValue::as_object_mut)
        .ok_or_else(|| String::from("missing policy_schema_compatibility"))?
        .insert(
            String::from("schema_version"),
            JsonValue::String(String::from("cairn.policy-schema.v999")),
        );
    assert_eq!(
        validate_policy_against_vendored_schema(&wrong_version, &vendored_policy, &schema),
        Err(PolicyDriftError::ValueMismatch {
            path: String::from("policy_schema_compatibility.schema_version"),
            expected: schema.schema_version.clone(),
            found: String::from("cairn.policy-schema.v999"),
        })
    );

    // 7. Divergent `generated_agent_workflow_policy` value vs vendored export must fail closed.
    let mut diverged = kiln_policy;
    diverged
        .as_object_mut()
        .and_then(|obj| obj.get_mut("generated_agent_workflow_policy"))
        .and_then(JsonValue::as_object_mut)
        .and_then(|gawp| gawp.get_mut("entry"))
        .and_then(JsonValue::as_object_mut)
        .ok_or_else(|| String::from("missing generated_agent_workflow_policy.entry"))?
        .insert(
            String::from("goal"),
            JsonValue::String(String::from("tampered-goal")),
        );
    assert_eq!(
        validate_policy_against_vendored_schema(&diverged, &vendored_policy, &schema),
        Err(PolicyDriftError::UpstreamDivergence {
            field: String::from("generated_agent_workflow_policy"),
        })
    );

    Ok(())
}

#[test]
fn active_cairn_changes_pass_structural_and_dag_validation() -> Result<(), String> {
    let (kiln_policy, _, _) = load_live_policy_and_schema()?;
    let rules = extract_change_policy_rules(&kiln_policy)?;
    let (packages, archived) = load_repo_changes()?;

    if packages.is_empty() {
        return Err(String::from(
            "expected active changes under .cairn/changes/",
        ));
    }

    let active_names: BTreeSet<&str> = packages.iter().map(|pkg| pkg.name.as_str()).collect();
    for expected_change in TRACKED_PHASE_1_TO_4_AND_DOGFOOD_CHANGES {
        if !active_names.contains(expected_change) && !archived.contains(*expected_change) {
            return Err(format!(
                "tracked Phase 1-4 / dogfood Cairn change `{expected_change}` missing from .cairn/changes/ and .cairn/archive/"
            ));
        }
    }

    validate_changes_snapshots(&packages, &archived, &rules)
        .map_err(|err| format!("active .cairn/changes/ validation failed: {err:?}"))
}

#[test]
fn malformed_cairn_changes_fail_structural_validation_closed() -> Result<(), String> {
    let (kiln_policy, _, _) = load_live_policy_and_schema()?;
    let rules = extract_change_policy_rules(&kiln_policy)?;
    let archived = BTreeSet::new();

    let valid_pkg = |name: &str| ChangePackageSnapshot {
        name: name.to_string(),
        proposal_md: Some(String::from(
            "# Fixture\n\n## Why\n\nReason.\n\n## What Changes\n\n- Item.\n\n## Impact\n\n- Scoped.\n",
        )),
        design_md: Some(String::from("# Design\n\nDetails.\n")),
        tasks_md: Some(String::from("# Tasks\n\n- [ ] Task one\n")),
        metadata_json: Some(String::from(
            r#"{"workflow_profile":{"id":"spec-driven","source":"change_create","version":1}}"#,
        )),
        dependencies_json: None,
        specs: vec![SpecDocSnapshot {
            relative_path: String::from("specs/sample/spec.md"),
            contents: String::from(
                "### Requirement: Sample\n\nMUST hold.\n\n#### Scenario: Positive\n\n- GIVEN x\n",
            ),
        }],
    };

    // Baseline fixture passes.
    assert_eq!(
        validate_changes_snapshots(&[valid_pkg("sample-change")], &archived, &rules),
        Ok(())
    );

    // 1. Missing proposal.md fails closed.
    let mut missing_proposal = valid_pkg("missing-proposal");
    missing_proposal.proposal_md = None;
    assert_eq!(
        validate_changes_snapshots(&[missing_proposal], &archived, &rules),
        Err(ChangeValidationError::MissingRequiredFile {
            change: String::from("missing-proposal"),
            file: "proposal.md",
        })
    );

    // 2. Unknown workflow profile fails closed.
    let mut bad_profile = valid_pkg("bad-profile");
    bad_profile.metadata_json = Some(String::from(
        r#"{"workflow_profile":{"id":"invented-profile","source":"change_create","version":1}}"#,
    ));
    assert_eq!(
        validate_changes_snapshots(&[bad_profile], &archived, &rules),
        Err(ChangeValidationError::InvalidWorkflowProfile {
            change: String::from("bad-profile"),
            profile: String::from("invented-profile"),
        })
    );

    // 3. Forbidden selection source fails closed.
    let mut forbidden_source = valid_pkg("forbidden-source");
    forbidden_source.metadata_json = Some(String::from(
        r#"{"workflow_profile":{"id":"spec-driven","source":"agent-prompt","version":1}}"#,
    ));
    assert_eq!(
        validate_changes_snapshots(&[forbidden_source], &archived, &rules),
        Err(ChangeValidationError::ForbiddenSelectionSource {
            change: String::from("forbidden-source"),
            source: String::from("agent-prompt"),
        })
    );

    // 4. Dangling depends_on target fails closed.
    let mut dangling_dep = valid_pkg("dangling-dep");
    dangling_dep.dependencies_json = Some(String::from(r#"{"depends_on":["nonexistent-change"]}"#));
    assert_eq!(
        validate_changes_snapshots(&[dangling_dep], &archived, &rules),
        Err(ChangeValidationError::UnknownDependency {
            change: String::from("dangling-dep"),
            target: String::from("nonexistent-change"),
        })
    );

    // 5. Cyclic dependency graph fails closed.
    let mut cyc_a = valid_pkg("cycle-a");
    cyc_a.dependencies_json = Some(String::from(r#"{"depends_on":["cycle-b"]}"#));
    let mut cyc_b = valid_pkg("cycle-b");
    cyc_b.dependencies_json = Some(String::from(r#"{"depends_on":["cycle-a"]}"#));
    assert!(matches!(
        validate_changes_snapshots(&[cyc_a, cyc_b], &archived, &rules),
        Err(ChangeValidationError::DependencyCycle { .. })
    ));

    // 6. Spec without Requirement / Scenario fails closed.
    let mut weak_spec = valid_pkg("weak-spec");
    weak_spec.specs = vec![SpecDocSnapshot {
        relative_path: String::from("specs/empty/spec.md"),
        contents: String::from("# Placeholder only\n"),
    }];
    assert_eq!(
        validate_changes_snapshots(&[weak_spec], &archived, &rules),
        Err(ChangeValidationError::InsufficientSpecSubstance {
            change: String::from("weak-spec"),
            path: String::from("specs/empty/spec.md"),
        })
    );

    Ok(())
}
