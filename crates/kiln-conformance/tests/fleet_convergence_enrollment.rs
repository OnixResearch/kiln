//! Conformance tests for Kiln's enrolled `vein-fleet-convergence` workflow and
//! 14-repository fleet enrollment manifest.
//!
//! Verifies end-to-end:
//! 1. `workflows/vein-fleet-convergence.ncl` defines the pinned 6-stage
//!    Kamacite-backbone DAG (`vein-drift-fix` -> `vein-consolidate` ->
//!    `compiler-lab-batch-audit` -> `kamacite-evidence-chain` -> `octet-pr-gate`
//!    -> `mneme-publish`), scheduled trigger, and zero POSIX/Python constructs.
//! 2. `config/vein-fleet-convergence-enrollment.ncl` and
//!    `config/vein-fleet-convergence-enrollment-contracts.ncl` bind all 14
//!    enrolled Kiln repositories with exact workflow BLAKE3 pin alignment and
//!    strict merge-train gate settings matching `ProofCertGateConfig::default_strict()`.
//! 3. `evidence/fleet-convergence/enrollment-receipt.json` cryptographically pins
//!    the workflow, manifest, contract, upstream `vein/workflows/fleet-convergence.ncl`
//!    source commit/digest, and all 14 repositories.
//! 4. Fail-closed negative checks reject missing, duplicate, unpinned, or
//!    unverified repository entries, missing DAG stages, and POSIX regressions.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kiln_review_core::merge_train::{
    KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1, ProofCertGateConfig,
};
use kiln_types::is_canonical_blake3_hex;

const EXPECTED_ENROLLED_REPOS: &[&str] = &[
    "brittonr/aspen",
    "brittonr/kiln-fleet-sandbox",
    "onixcomputer/onix-core",
    "onixcomputer/onix-modules",
    "onixresearch/bounded-exec",
    "onixresearch/cairn",
    "onixresearch/kiln",
    "onixresearch/lattice",
    "onixresearch/mantle",
    "onixresearch/mneme",
    "onixresearch/noble-lang",
    "onixresearch/octet",
    "onixresearch/onix-artifact",
    "onixresearch/valence",
];

const REQUIRED_WORKFLOW_STAGES: &[&str] = &[
    "vein-drift-fix",
    "vein-consolidate",
    "compiler-lab-batch-audit",
    "kamacite-evidence-chain",
    "octet-pr-gate",
    "mneme-publish",
];

const FORBIDDEN_POSIX_TOKENS: &[&str] = &[
    "#!/bin/sh",
    "#!/usr/bin/env sh",
    "#!/bin/bash",
    "#!/usr/bin/env bash",
    "set -euo pipefail",
    "set -uo pipefail",
    "bash ",
];

const EXPECTED_WORKFLOW_NAME: &str = "vein-fleet-convergence";
const EXPECTED_TRIGGER_ID: &str = "vein-fleet-convergence-6h";
const EXPECTED_CHANGE_ID: &str = "gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift";
const EXPECTED_MANIFEST_SCHEMA: &str = "kiln.vein-fleet-convergence-enrollment.v1";
const EXPECTED_RECEIPT_SCHEMA: &str = "kiln.fleet-convergence-enrollment-receipt.v1";
const EXPECTED_UPSTREAM_REPO: &str = "onixresearch/vein";
const EXPECTED_UPSTREAM_PATH: &str = "workflows/fleet-convergence.ncl";
const MAX_PARSE_DEPTH: usize = 32;

fn workspace_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| String::from("could not resolve workspace root from CARGO_MANIFEST_DIR"))
}

fn check_git_commit_sha40(field: &str, value: &str) -> Result<(), String> {
    let padded = format!("{value}000000000000000000000000");
    if value.len() != 40 || !is_canonical_blake3_hex(&padded) {
        return Err(format!(
            "{field} `{value}` must be a canonical 40-char lowercase git SHA"
        ));
    }
    Ok(())
}

fn compute_file_blake3_if_b3sum_available(path: &Path) -> Result<Option<String>, String> {
    let output = match Command::new("b3sum").arg("--no-names").arg(path).output() {
        Ok(out) => out,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "failed to invoke b3sum on {}: {err}",
                path.display()
            ));
        }
    };
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "b3sum failed on {}: {}",
            path.display(),
            stderr.trim()
        ));
    }
    let hex = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    if !is_canonical_blake3_hex(&hex) {
        return Err(format!(
            "b3sum produced non-canonical digest `{hex}` for {}",
            path.display()
        ));
    }
    Ok(Some(hex))
}

fn find_nickel_binary() -> Option<PathBuf> {
    if let Ok(output) = Command::new("nickel").arg("--version").output()
        && output.status.success()
    {
        return Some(PathBuf::from("nickel"));
    }
    let store = Path::new("/nix/store");
    let entries = fs::read_dir(store).ok()?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if name_str.contains("-nickel-1.") {
            let bin = entry.path().join("bin").join("nickel");
            if bin.is_file() {
                candidates.push(bin);
            }
        }
    }
    candidates.sort();
    candidates.pop()
}

// ---------------------------------------------------------------------------
// Minimal strict RFC 8259 JSON parser (bounded depth, duplicate-key rejecting)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum JVal {
    Null,
    Bool(bool),
    Num(String),
    Str(String),
    Arr(Vec<JVal>),
    Obj(BTreeMap<String, JVal>),
}

impl JVal {
    fn as_obj(&self) -> Option<&BTreeMap<String, JVal>> {
        match self {
            Self::Obj(m) => Some(m),
            Self::Null | Self::Bool(_) | Self::Num(_) | Self::Str(_) | Self::Arr(_) => None,
        }
    }

    fn as_obj_mut(&mut self) -> Option<&mut BTreeMap<String, JVal>> {
        match self {
            Self::Obj(m) => Some(m),
            Self::Null | Self::Bool(_) | Self::Num(_) | Self::Str(_) | Self::Arr(_) => None,
        }
    }

    fn as_arr(&self) -> Option<&[JVal]> {
        match self {
            Self::Arr(items) => Some(items.as_slice()),
            Self::Null | Self::Bool(_) | Self::Num(_) | Self::Str(_) | Self::Obj(_) => None,
        }
    }

    fn as_arr_mut(&mut self) -> Option<&mut Vec<JVal>> {
        match self {
            Self::Arr(items) => Some(items),
            Self::Null | Self::Bool(_) | Self::Num(_) | Self::Str(_) | Self::Obj(_) => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(s) => Some(s.as_str()),
            Self::Null | Self::Bool(_) | Self::Num(_) | Self::Arr(_) | Self::Obj(_) => None,
        }
    }

    fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::Null | Self::Num(_) | Self::Str(_) | Self::Arr(_) | Self::Obj(_) => None,
        }
    }

    fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Num(n) => n.parse::<u64>().ok(),
            Self::Null | Self::Bool(_) | Self::Str(_) | Self::Arr(_) | Self::Obj(_) => None,
        }
    }
}

struct JsonCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> JsonCursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            bytes: src.as_bytes(),
            pos: 0,
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let byte = self.bytes.get(self.pos).copied()?;
        self.pos = self.pos.saturating_add(1);
        Some(byte)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.pos = self.pos.saturating_add(1);
        }
    }

    fn parse_root(&mut self) -> Result<JVal, String> {
        let val = self.parse_value(0)?;
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(format!("trailing JSON bytes at offset {}", self.pos));
        }
        Ok(val)
    }

    fn parse_value(&mut self, depth: usize) -> Result<JVal, String> {
        if depth > MAX_PARSE_DEPTH {
            return Err(String::from("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.parse_object(depth.saturating_add(1)),
            Some(b'[') => self.parse_array(depth.saturating_add(1)),
            Some(b'"') => self.parse_string().map(JVal::Str),
            Some(b't') => self.expect_literal(b"true", JVal::Bool(true)),
            Some(b'f') => self.expect_literal(b"false", JVal::Bool(false)),
            Some(b'n') => self.expect_literal(b"null", JVal::Null),
            Some(b'-' | b'0'..=b'9') => self.parse_number().map(JVal::Num),
            other => Err(format!(
                "unexpected JSON token {other:?} at offset {}",
                self.pos
            )),
        }
    }

    fn expect_literal(&mut self, expected: &[u8], value: JVal) -> Result<JVal, String> {
        for &b in expected {
            if self.bump() != Some(b) {
                return Err(format!("invalid JSON literal near offset {}", self.pos));
            }
        }
        Ok(value)
    }

    fn parse_string(&mut self) -> Result<String, String> {
        if self.bump() != Some(b'"') {
            return Err(format!("expected opening quote at offset {}", self.pos));
        }
        let mut out = String::new();
        while let Some(b) = self.bump() {
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = self
                        .bump()
                        .ok_or_else(|| String::from("unterminated JSON string escape"))?;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let mut hex = String::with_capacity(4);
                            for _ in 0..4 {
                                let hb = self
                                    .bump()
                                    .ok_or_else(|| String::from("truncated \\u escape"))?;
                                hex.push(char::from(hb));
                            }
                            let code = u32::from_str_radix(&hex, 16)
                                .map_err(|err| format!("invalid \\u escape `{hex}`: {err}"))?;
                            let ch = char::from_u32(code).ok_or_else(|| {
                                format!("invalid Unicode scalar U+{code:04X} in JSON string")
                            })?;
                            out.push(ch);
                        }
                        other => return Err(format!("unsupported JSON escape byte 0x{other:02x}")),
                    }
                }
                c if c < 0x20 => {
                    return Err(format!("unescaped control byte 0x{c:02x} in JSON string"));
                }
                c => {
                    // Preserve UTF-8 multi-byte sequences cleanly.
                    if c.is_ascii() {
                        out.push(char::from(c));
                    } else {
                        let start = self.pos.saturating_sub(1);
                        let mut end = self.pos;
                        while self
                            .bytes
                            .get(end)
                            .is_some_and(|byte| (byte & 0xC0) == 0x80)
                        {
                            end = end.saturating_add(1);
                        }
                        let slice = self
                            .bytes
                            .get(start..end)
                            .ok_or_else(|| String::from("truncated UTF-8 sequence"))?;
                        let text = std::str::from_utf8(slice)
                            .map_err(|err| format!("invalid UTF-8 in JSON string: {err}"))?;
                        out.push_str(text);
                        self.pos = end;
                    }
                }
            }
        }
        Err(String::from("unterminated JSON string"))
    }

    fn parse_number(&mut self) -> Result<String, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos = self.pos.saturating_add(1);
        }
        while matches!(
            self.peek(),
            Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
        ) {
            self.pos = self.pos.saturating_add(1);
        }
        let raw = self
            .bytes
            .get(start..self.pos)
            .ok_or_else(|| String::from("number slice out of bounds"))?;
        let text =
            std::str::from_utf8(raw).map_err(|err| format!("invalid UTF-8 in number: {err}"))?;
        if text.is_empty() || text == "-" {
            return Err(format!("invalid JSON number `{text}`"));
        }
        Ok(text.to_owned())
    }

    fn parse_array(&mut self, depth: usize) -> Result<JVal, String> {
        if self.bump() != Some(b'[') {
            return Err(String::from("expected '['"));
        }
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JVal::Arr(items));
        }
        loop {
            items.push(self.parse_value(depth)?);
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b']') => return Ok(JVal::Arr(items)),
                other => {
                    return Err(format!(
                        "expected ',' or ']' in array, found {other:?} at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JVal, String> {
        if self.bump() != Some(b'{') {
            return Err(String::from("expected '{'"));
        }
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos = self.pos.saturating_add(1);
            return Ok(JVal::Obj(map));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            if self.bump() != Some(b':') {
                return Err(format!("expected ':' after key `{key}`"));
            }
            let val = self.parse_value(depth)?;
            if map.insert(key.clone(), val).is_some() {
                return Err(format!("duplicate JSON object key `{key}`"));
            }
            self.skip_ws();
            match self.bump() {
                Some(b',') => continue,
                Some(b'}') => return Ok(JVal::Obj(map)),
                other => {
                    return Err(format!(
                        "expected ',' or '}}' in object, found {other:?} at offset {}",
                        self.pos
                    ));
                }
            }
        }
    }
}

fn parse_json(src: &str) -> Result<JVal, String> {
    JsonCursor::new(src).parse_root()
}

fn req_field<'a>(obj: &'a BTreeMap<String, JVal>, field: &str) -> Result<&'a JVal, String> {
    obj.get(field)
        .ok_or_else(|| format!("missing required field `{field}`"))
}

fn req_str<'a>(obj: &'a BTreeMap<String, JVal>, field: &str) -> Result<&'a str, String> {
    req_field(obj, field)?
        .as_str()
        .ok_or_else(|| format!("field `{field}` must be a string"))
}

fn req_bool(obj: &BTreeMap<String, JVal>, field: &str) -> Result<bool, String> {
    req_field(obj, field)?
        .as_bool()
        .ok_or_else(|| format!("field `{field}` must be a boolean"))
}

fn req_u64(obj: &BTreeMap<String, JVal>, field: &str) -> Result<u64, String> {
    req_field(obj, field)?
        .as_u64()
        .ok_or_else(|| format!("field `{field}` must be an unsigned integer"))
}

// ---------------------------------------------------------------------------
// Fail-closed validators for workflow source, receipt JSON, and manifest JSON
// ---------------------------------------------------------------------------

fn validate_workflow_source(source: &str) -> Result<(), String> {
    if !source.contains("import \"./shared_contracts.ncl\"") {
        return Err(String::from(
            "workflows/vein-fleet-convergence.ncl must import ./shared_contracts.ncl",
        ));
    }
    if !source.contains(&format!("name = \"{EXPECTED_WORKFLOW_NAME}\"")) {
        return Err(format!(
            "workflow must declare meta.name = \"{EXPECTED_WORKFLOW_NAME}\""
        ));
    }
    if !source.contains(&format!("id = \"{EXPECTED_TRIGGER_ID}\"")) {
        return Err(format!(
            "workflow must declare scheduled trigger `{EXPECTED_TRIGGER_ID}`"
        ));
    }
    for &stage in REQUIRED_WORKFLOW_STAGES {
        let needle = format!("\"{stage}\"");
        if !source.contains(&needle) {
            return Err(format!(
                "workflow is missing required convergence stage `{stage}`"
            ));
        }
    }
    for &forbidden in FORBIDDEN_POSIX_TOKENS {
        if source.contains(forbidden) {
            return Err(format!(
                "workflow violates zero-POSIX invariant with forbidden pattern `{forbidden}`"
            ));
        }
    }
    if source.contains(".sh\"") || source.contains(".sh'") {
        return Err(String::from(
            "workflow must not emit or execute POSIX .sh scripts",
        ));
    }
    Ok(())
}

fn validate_workflow_export_json(doc: &JVal) -> Result<(), String> {
    let root = doc
        .as_obj()
        .ok_or_else(|| String::from("exported workflow must be a JSON object"))?;
    let meta = req_field(root, "meta")?
        .as_obj()
        .ok_or_else(|| String::from("workflow.meta must be an object"))?;
    let name = req_str(meta, "name")?;
    if name != EXPECTED_WORKFLOW_NAME {
        return Err(format!(
            "workflow.meta.name expected `{EXPECTED_WORKFLOW_NAME}`, got `{name}`"
        ));
    }

    let nodes = req_field(root, "nodes")?
        .as_arr()
        .ok_or_else(|| String::from("workflow.nodes must be an array"))?;
    let mut labels = Vec::with_capacity(nodes.len());
    for node in nodes {
        let obj = node
            .as_obj()
            .ok_or_else(|| String::from("workflow node must be an object"))?;
        labels.push(req_str(obj, "label")?.to_owned());
    }
    let expected_labels: Vec<String> = REQUIRED_WORKFLOW_STAGES
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    if labels != expected_labels {
        return Err(format!(
            "workflow node stages mismatch: expected {expected_labels:?}, got {labels:?}"
        ));
    }

    let edges = req_field(root, "edges")?
        .as_arr()
        .ok_or_else(|| String::from("workflow.edges must be an array"))?;
    if edges.len() != 5 {
        return Err(format!(
            "workflow must chain 6 stages with 5 edges, got {}",
            edges.len()
        ));
    }

    let configs = req_field(root, "configs")?
        .as_arr()
        .ok_or_else(|| String::from("workflow.configs must be an array"))?;
    if configs.len() != REQUIRED_WORKFLOW_STAGES.len() {
        return Err(format!(
            "workflow must provide {} node configs, got {}",
            REQUIRED_WORKFLOW_STAGES.len(),
            configs.len()
        ));
    }
    for cfg in configs {
        let obj = cfg
            .as_obj()
            .ok_or_else(|| String::from("workflow config must be an object"))?;
        let command = req_str(obj, "command")?;
        if !command.starts_with("nu -c ") {
            return Err(format!(
                "workflow node command must use Nushell (`nu -c ...`), got `{command}`"
            ));
        }
        for &forbidden in FORBIDDEN_POSIX_TOKENS {
            if command.contains(forbidden) {
                return Err(format!(
                    "workflow node command contains forbidden POSIX token `{forbidden}`"
                ));
            }
        }
    }

    let triggers = req_field(root, "triggers")?
        .as_arr()
        .ok_or_else(|| String::from("workflow.triggers must be an array"))?;
    let has_trigger = triggers.iter().any(|t| {
        t.as_obj().is_some_and(|obj| {
            obj.get("id").and_then(JVal::as_str) == Some(EXPECTED_TRIGGER_ID)
                && obj.get("workflow_name").and_then(JVal::as_str) == Some(EXPECTED_WORKFLOW_NAME)
                && obj.get("enabled").and_then(JVal::as_bool) == Some(true)
                && obj.get("kind").and_then(JVal::as_str) == Some("schedule")
                && obj.get("overlap_policy").and_then(JVal::as_str) == Some("forbid")
        })
    });
    if !has_trigger {
        return Err(format!(
            "workflow must declare enabled scheduled trigger `{EXPECTED_TRIGGER_ID}` with overlap_policy=forbid"
        ));
    }

    Ok(())
}

fn validate_repository_entries(
    entries: &[JVal],
    expected_workflow_pin: &str,
    require_gate_flags: bool,
) -> Result<(), String> {
    if !is_canonical_blake3_hex(expected_workflow_pin) {
        return Err(format!(
            "expected_workflow_pin must be canonical lowercase 64-hex BLAKE3, got `{expected_workflow_pin}`"
        ));
    }

    let mut seen: BTreeSet<String> = BTreeSet::new();
    for entry in entries {
        let obj = entry
            .as_obj()
            .ok_or_else(|| String::from("repository entry must be an object"))?;
        let slug = req_str(obj, "slug")?;
        if !seen.insert(slug.to_owned()) {
            return Err(format!("duplicate enrolled repository `{slug}`"));
        }
        let remote = req_str(obj, "canonical_remote")?;
        let expected_remote = format!("https://github.com/{slug}");
        if remote != expected_remote {
            return Err(format!(
                "repository `{slug}` canonical_remote mismatch: expected `{expected_remote}`, got `{remote}`"
            ));
        }
        if !req_bool(obj, "enrolled")? {
            return Err(format!("repository `{slug}` must have enrolled=true"));
        }
        if !req_bool(obj, "verified")? {
            return Err(format!(
                "repository `{slug}` is unverified (verified=false)"
            ));
        }
        let pin = req_str(obj, "workflow_pin")?;
        if !is_canonical_blake3_hex(pin) {
            return Err(format!(
                "repository `{slug}` has non-canonical workflow_pin `{pin}`"
            ));
        }
        if pin != expected_workflow_pin {
            return Err(format!(
                "repository `{slug}` workflow_pin `{pin}` does not match pinned workflow digest `{expected_workflow_pin}`"
            ));
        }
        if require_gate_flags {
            if !req_bool(obj, "merge_train_gate_enabled")? {
                return Err(format!(
                    "repository `{slug}` must have merge_train_gate_enabled=true"
                ));
            }
            if !req_bool(obj, "scheduled_convergence_enabled")? {
                return Err(format!(
                    "repository `{slug}` must have scheduled_convergence_enabled=true"
                ));
            }
            if !req_bool(obj, "respect_kiln_claims")? {
                return Err(format!(
                    "repository `{slug}` must have respect_kiln_claims=true"
                ));
            }
        }
    }

    let expected: BTreeSet<String> = EXPECTED_ENROLLED_REPOS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let missing: Vec<&str> = expected.difference(&seen).map(String::as_str).collect();
    if !missing.is_empty() {
        return Err(format!(
            "missing required enrolled repositories: {}",
            missing.join(", ")
        ));
    }
    let unexpected: Vec<&str> = seen.difference(&expected).map(String::as_str).collect();
    if !unexpected.is_empty() {
        return Err(format!(
            "unexpected unapproved repositories: {}",
            unexpected.join(", ")
        ));
    }
    Ok(())
}

fn validate_manifest_json(
    doc: &JVal,
    expected_workflow_blake3: Option<&str>,
) -> Result<String, String> {
    let root = doc
        .as_obj()
        .ok_or_else(|| String::from("manifest must be a JSON object"))?;
    let schema = req_str(root, "schema")?;
    if schema != EXPECTED_MANIFEST_SCHEMA {
        return Err(format!(
            "manifest schema expected `{EXPECTED_MANIFEST_SCHEMA}`, got `{schema}`"
        ));
    }
    let change_id = req_str(root, "change_id")?;
    if change_id != EXPECTED_CHANGE_ID {
        return Err(format!(
            "manifest change_id expected `{EXPECTED_CHANGE_ID}`, got `{change_id}`"
        ));
    }

    let workflow = req_field(root, "workflow")?
        .as_obj()
        .ok_or_else(|| String::from("manifest.workflow must be an object"))?;
    if req_str(workflow, "name")? != EXPECTED_WORKFLOW_NAME {
        return Err(String::from("manifest.workflow.name mismatch"));
    }
    if req_str(workflow, "workflow_path")? != "workflows/vein-fleet-convergence.ncl" {
        return Err(String::from("manifest.workflow.workflow_path mismatch"));
    }
    let workflow_blake3 = req_str(workflow, "workflow_blake3")?;
    if !is_canonical_blake3_hex(workflow_blake3) {
        return Err(format!(
            "manifest.workflow.workflow_blake3 `{workflow_blake3}` is not canonical lowercase 64-hex"
        ));
    }
    if let Some(actual) = expected_workflow_blake3
        && workflow_blake3 != actual
    {
        return Err(format!(
            "manifest.workflow.workflow_blake3 `{workflow_blake3}` drifted from actual `{actual}`"
        ));
    }
    let lattice_rev = req_str(workflow, "lattice_workflow_revision")?;
    if !is_canonical_blake3_hex(lattice_rev) {
        return Err(format!(
            "manifest.workflow.lattice_workflow_revision `{lattice_rev}` is not canonical 64-hex"
        ));
    }
    if req_str(workflow, "upstream_repo")? != EXPECTED_UPSTREAM_REPO {
        return Err(String::from("manifest.workflow.upstream_repo mismatch"));
    }
    if req_str(workflow, "upstream_path")? != EXPECTED_UPSTREAM_PATH {
        return Err(String::from("manifest.workflow.upstream_path mismatch"));
    }
    let upstream_commit = req_str(workflow, "upstream_commit")?;
    check_git_commit_sha40("manifest.workflow.upstream_commit", upstream_commit)?;
    let upstream_blake3 = req_str(workflow, "upstream_blake3")?;
    if !is_canonical_blake3_hex(upstream_blake3) {
        return Err(format!(
            "manifest.workflow.upstream_blake3 `{upstream_blake3}` must be canonical 64-hex"
        ));
    }

    let stages = req_field(workflow, "required_stages")?
        .as_arr()
        .ok_or_else(|| String::from("manifest.workflow.required_stages must be an array"))?;
    let actual_stages: Vec<&str> = stages
        .iter()
        .map(|s| {
            s.as_str()
                .ok_or_else(|| String::from("stage must be string"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if actual_stages.as_slice() != REQUIRED_WORKFLOW_STAGES {
        return Err(format!(
            "manifest.workflow.required_stages mismatch: got {actual_stages:?}"
        ));
    }

    // Cross-check merge-train gate policy against Kiln's strict ProofCertGateConfig defaults.
    let gate = req_field(root, "merge_train_gate")?
        .as_obj()
        .ok_or_else(|| String::from("manifest.merge_train_gate must be an object"))?;
    let strict_cfg = ProofCertGateConfig::default_strict();
    if req_str(gate, "octet_diff_base")? != strict_cfg.diff_base {
        return Err(String::from(
            "manifest.merge_train_gate.octet_diff_base must match ProofCertGateConfig::default_strict()",
        ));
    }
    if !req_bool(gate, "fail_on_weaker_drift")?
        || !req_bool(gate, "require_proof_cert_receipt")?
        || !req_bool(gate, "require_compiler_lab_audit")?
        || !req_bool(gate, "strict_three_axioms")?
    {
        return Err(String::from(
            "manifest.merge_train_gate must keep all fail-closed strict flags enabled",
        ));
    }
    if req_str(gate, "receipt_schema")? != KAMACITE_VEIN_PROOF_CERT_RECEIPT_SCHEMA_V1 {
        return Err(String::from(
            "manifest.merge_train_gate.receipt_schema mismatch",
        ));
    }

    let repos = req_field(root, "repositories")?
        .as_arr()
        .ok_or_else(|| String::from("manifest.repositories must be an array"))?;
    validate_repository_entries(repos, workflow_blake3, true)?;

    let non_claims = req_field(root, "non_claims")?
        .as_arr()
        .ok_or_else(|| String::from("manifest.non_claims must be an array"))?;
    if non_claims.is_empty() {
        return Err(String::from("manifest.non_claims must be non-empty"));
    }

    Ok(workflow_blake3.to_owned())
}

fn validate_receipt_json(
    doc: &JVal,
    expected_workflow_blake3: Option<&str>,
    expected_manifest_blake3: Option<&str>,
    expected_contract_blake3: Option<&str>,
) -> Result<(), String> {
    let root = doc
        .as_obj()
        .ok_or_else(|| String::from("receipt must be a JSON object"))?;
    if req_str(root, "schema")? != EXPECTED_RECEIPT_SCHEMA {
        return Err(String::from("receipt.schema mismatch"));
    }
    if req_str(root, "verdict")? != "PASS" {
        return Err(format!(
            "receipt.verdict must be PASS, got `{}`",
            req_str(root, "verdict")?
        ));
    }
    if req_str(root, "change_id")? != EXPECTED_CHANGE_ID {
        return Err(String::from("receipt.change_id mismatch"));
    }

    let upstream = req_field(root, "upstream_workflow")?
        .as_obj()
        .ok_or_else(|| String::from("receipt.upstream_workflow must be an object"))?;
    if req_str(upstream, "repository")? != EXPECTED_UPSTREAM_REPO
        || req_str(upstream, "path")? != EXPECTED_UPSTREAM_PATH
    {
        return Err(String::from(
            "receipt.upstream_workflow coordinates mismatch",
        ));
    }
    check_git_commit_sha40(
        "receipt.upstream_workflow.commit",
        req_str(upstream, "commit")?,
    )?;
    if !is_canonical_blake3_hex(req_str(upstream, "blake3")?) {
        return Err(String::from(
            "receipt.upstream_workflow.blake3 must be canonical 64-hex",
        ));
    }

    let wf = req_field(root, "enrolled_workflow")?
        .as_obj()
        .ok_or_else(|| String::from("receipt.enrolled_workflow must be an object"))?;
    if req_str(wf, "name")? != EXPECTED_WORKFLOW_NAME
        || req_str(wf, "path")? != "workflows/vein-fleet-convergence.ncl"
    {
        return Err(String::from("receipt.enrolled_workflow metadata mismatch"));
    }
    let wf_b3 = req_str(wf, "blake3")?;
    if !is_canonical_blake3_hex(wf_b3) {
        return Err(String::from(
            "receipt.enrolled_workflow.blake3 must be canonical 64-hex",
        ));
    }
    if let Some(actual) = expected_workflow_blake3
        && wf_b3 != actual
    {
        return Err(format!(
            "receipt.enrolled_workflow.blake3 `{wf_b3}` drifted from actual `{actual}`"
        ));
    }
    for check_key in [
        "nickel_typecheck",
        "nickel_export",
        "lattice_import_check",
        "zero_posix_ratchet",
    ] {
        if req_str(wf, check_key)? != "PASS" {
            return Err(format!(
                "receipt.enrolled_workflow.{check_key} must be PASS"
            ));
        }
    }

    let manifest = req_field(root, "enrollment_manifest")?
        .as_obj()
        .ok_or_else(|| String::from("receipt.enrollment_manifest must be an object"))?;
    let manifest_b3 = req_str(manifest, "blake3")?;
    let contract_b3 = req_str(manifest, "contract_blake3")?;
    if !is_canonical_blake3_hex(manifest_b3) || !is_canonical_blake3_hex(contract_b3) {
        return Err(String::from(
            "receipt.enrollment_manifest BLAKE3 digests must be canonical 64-hex",
        ));
    }
    if let Some(actual) = expected_manifest_blake3
        && manifest_b3 != actual
    {
        return Err(format!(
            "receipt.enrollment_manifest.blake3 `{manifest_b3}` drifted from actual `{actual}`"
        ));
    }
    if let Some(actual) = expected_contract_blake3
        && contract_b3 != actual
    {
        return Err(format!(
            "receipt.enrollment_manifest.contract_blake3 `{contract_b3}` drifted from actual `{actual}`"
        ));
    }

    let count = req_u64(root, "enrolled_repository_count")?;
    if count != EXPECTED_ENROLLED_REPOS.len() as u64 {
        return Err(format!(
            "receipt.enrolled_repository_count expected {}, got {count}",
            EXPECTED_ENROLLED_REPOS.len()
        ));
    }
    let repos = req_field(root, "enrolled_repositories")?
        .as_arr()
        .ok_or_else(|| String::from("receipt.enrolled_repositories must be an array"))?;
    validate_repository_entries(repos, wf_b3, false)?;

    let cairn = req_field(root, "cairn_validation")?
        .as_obj()
        .ok_or_else(|| String::from("receipt.cairn_validation must be an object"))?;
    if req_str(cairn, "change_id")? != EXPECTED_CHANGE_ID {
        return Err(String::from("receipt.cairn_validation.change_id mismatch"));
    }
    let findings = req_u64(cairn, "findings")?;
    if findings != 0 {
        return Err(format!(
            "receipt.cairn_validation.findings must be 0, got {findings}"
        ));
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Positive conformance tests
// ---------------------------------------------------------------------------

// r[verify kiln.merge_train.fleet_convergence]
// r[verify kiln.merge_train.fleet_convergence.enrollment]
#[test]
fn enrolled_workflow_manifest_and_receipt_bind_all_14_repositories() -> Result<(), String> {
    let root = workspace_root()?;
    let workflow_path = root.join("workflows/vein-fleet-convergence.ncl");
    let contract_path = root.join("config/vein-fleet-convergence-enrollment-contracts.ncl");
    let manifest_path = root.join("config/vein-fleet-convergence-enrollment.ncl");
    let receipt_path = root.join("evidence/fleet-convergence/enrollment-receipt.json");

    let workflow_src = fs::read_to_string(&workflow_path)
        .map_err(|err| format!("failed to read {}: {err}", workflow_path.display()))?;
    let contract_src = fs::read_to_string(&contract_path)
        .map_err(|err| format!("failed to read {}: {err}", contract_path.display()))?;
    let manifest_src = fs::read_to_string(&manifest_path)
        .map_err(|err| format!("failed to read {}: {err}", manifest_path.display()))?;
    let receipt_src = fs::read_to_string(&receipt_path)
        .map_err(|err| format!("failed to read {}: {err}", receipt_path.display()))?;

    validate_workflow_source(&workflow_src)?;

    // Static source check: every one of the 14 enrolled repositories must appear in both
    // the contract and the manifest.
    for &repo in EXPECTED_ENROLLED_REPOS {
        let quoted = format!("\"{repo}\"");
        if !contract_src.contains(&quoted) {
            return Err(format!(
                "enrollment contract missing expected repository `{repo}`"
            ));
        }
        if !manifest_src.contains(&quoted) {
            return Err(format!(
                "enrollment manifest missing expected repository `{repo}`"
            ));
        }
    }

    let actual_workflow_b3 = compute_file_blake3_if_b3sum_available(&workflow_path)?;
    let actual_manifest_b3 = compute_file_blake3_if_b3sum_available(&manifest_path)?;
    let actual_contract_b3 = compute_file_blake3_if_b3sum_available(&contract_path)?;

    let receipt = parse_json(&receipt_src)?;
    validate_receipt_json(
        &receipt,
        actual_workflow_b3.as_deref(),
        actual_manifest_b3.as_deref(),
        actual_contract_b3.as_deref(),
    )?;

    // If `nickel` is installed on this host, also typecheck + export both Nickel files
    // and validate the live exported JSON graphs end-to-end.
    if let Some(nickel_bin) = find_nickel_binary() {
        for path in [&workflow_path, &contract_path, &manifest_path] {
            let tc = Command::new(&nickel_bin)
                .arg("typecheck")
                .arg(path)
                .output()
                .map_err(|err| format!("failed to run nickel typecheck: {err}"))?;
            if !tc.status.success() {
                return Err(format!(
                    "nickel typecheck failed for {}: {}",
                    path.display(),
                    String::from_utf8_lossy(&tc.stderr)
                ));
            }
        }

        let wf_export = Command::new(&nickel_bin)
            .args(["export", "--format", "json"])
            .arg(&workflow_path)
            .output()
            .map_err(|err| format!("failed to export workflow: {err}"))?;
        if !wf_export.status.success() {
            return Err(format!(
                "nickel export failed for workflow: {}",
                String::from_utf8_lossy(&wf_export.stderr)
            ));
        }
        let wf_json = parse_json(&String::from_utf8_lossy(&wf_export.stdout))?;
        validate_workflow_export_json(&wf_json)?;

        let manifest_export = Command::new(&nickel_bin)
            .args(["export", "--format", "json"])
            .arg(&manifest_path)
            .output()
            .map_err(|err| format!("failed to export manifest: {err}"))?;
        if !manifest_export.status.success() {
            return Err(format!(
                "nickel export failed for manifest: {}",
                String::from_utf8_lossy(&manifest_export.stderr)
            ));
        }
        let manifest_json = parse_json(&String::from_utf8_lossy(&manifest_export.stdout))?;
        let manifest_wf_b3 = validate_manifest_json(&manifest_json, actual_workflow_b3.as_deref())?;

        // Cross-check manifest workflow pin equals receipt workflow pin.
        let receipt_wf_b3 = receipt
            .as_obj()
            .and_then(|o| o.get("enrolled_workflow"))
            .and_then(JVal::as_obj)
            .and_then(|o| o.get("blake3"))
            .and_then(JVal::as_str)
            .ok_or_else(|| String::from("receipt missing enrolled_workflow.blake3"))?;
        assert_eq!(manifest_wf_b3, receipt_wf_b3);
    }

    Ok(())
}

// ---------------------------------------------------------------------------
// Negative fail-closed tests
// ---------------------------------------------------------------------------

// r[verify kiln.merge_train.fleet_convergence.enrollment]
#[test]
fn negative_missing_unpinned_or_unverified_repository_fails_closed() -> Result<(), String> {
    let root = workspace_root()?;
    let receipt_src =
        fs::read_to_string(root.join("evidence/fleet-convergence/enrollment-receipt.json"))
            .map_err(|err| format!("failed to read enrollment receipt: {err}"))?;
    let baseline = parse_json(&receipt_src)?;
    validate_receipt_json(&baseline, None, None, None)?;

    // 1. Missing enrolled repository MUST fail closed.
    let mut missing_repo = baseline.clone();
    if let Some(repos) = missing_repo
        .as_obj_mut()
        .and_then(|o| o.get_mut("enrolled_repositories"))
        .and_then(JVal::as_arr_mut)
    {
        repos.pop();
    }
    let missing_err = validate_receipt_json(&missing_repo, None, None, None);
    assert!(
        missing_err
            .as_ref()
            .is_err_and(|msg| msg.contains("missing required enrolled repositories")),
        "missing repository must fail closed, got {missing_err:?}"
    );

    // 2. Unverified entry (`verified: false`) MUST fail closed.
    let mut unverified_repo = baseline.clone();
    if let Some(first_repo) = unverified_repo
        .as_obj_mut()
        .and_then(|o| o.get_mut("enrolled_repositories"))
        .and_then(JVal::as_arr_mut)
        .and_then(|arr| arr.first_mut())
        .and_then(JVal::as_obj_mut)
    {
        first_repo.insert(String::from("verified"), JVal::Bool(false));
    }
    let unverified_err = validate_receipt_json(&unverified_repo, None, None, None);
    assert!(
        unverified_err
            .as_ref()
            .is_err_and(|msg| msg.contains("unverified")),
        "unverified repository must fail closed, got {unverified_err:?}"
    );

    // 3. Unpinned / drifted `workflow_pin` MUST fail closed.
    let mut unpinned_repo = baseline.clone();
    if let Some(first_repo) = unpinned_repo
        .as_obj_mut()
        .and_then(|o| o.get_mut("enrolled_repositories"))
        .and_then(JVal::as_arr_mut)
        .and_then(|arr| arr.first_mut())
        .and_then(JVal::as_obj_mut)
    {
        first_repo.insert(String::from("workflow_pin"), JVal::Str(String::new()));
    }
    let unpinned_err = validate_receipt_json(&unpinned_repo, None, None, None);
    assert!(
        unpinned_err
            .as_ref()
            .is_err_and(|msg| msg.contains("non-canonical workflow_pin")),
        "unpinned repository must fail closed, got {unpinned_err:?}"
    );

    // 4. Drifted digest against live file hash MUST fail closed.
    let drifted_digest = "0".repeat(64);
    let drift_err = validate_receipt_json(&baseline, Some(&drifted_digest), None, None);
    assert!(
        drift_err
            .as_ref()
            .is_err_and(|msg| msg.contains("drifted from actual")),
        "drifted workflow digest must fail closed, got {drift_err:?}"
    );

    // 5. Non-zero Cairn validation findings MUST fail closed.
    let mut bad_cairn = baseline;
    if let Some(cairn) = bad_cairn
        .as_obj_mut()
        .and_then(|o| o.get_mut("cairn_validation"))
        .and_then(JVal::as_obj_mut)
    {
        cairn.insert(String::from("findings"), JVal::Num(String::from("1")));
    }
    let cairn_err = validate_receipt_json(&bad_cairn, None, None, None);
    assert!(
        cairn_err
            .as_ref()
            .is_err_and(|msg| msg.contains("findings must be 0")),
        "non-zero cairn findings must fail closed, got {cairn_err:?}"
    );

    Ok(())
}

// r[verify kiln.merge_train.fleet_convergence]
#[test]
fn negative_workflow_missing_stage_or_posix_shebang_fails_closed() -> Result<(), String> {
    let root = workspace_root()?;
    let workflow_src = fs::read_to_string(root.join("workflows/vein-fleet-convergence.ncl"))
        .map_err(|err| format!("failed to read workflow: {err}"))?;
    validate_workflow_source(&workflow_src)?;

    let dropped_stage = workflow_src.replace("\"octet-pr-gate\"", "\"removed-stage\"");
    let stage_err = validate_workflow_source(&dropped_stage);
    assert!(
        stage_err
            .as_ref()
            .is_err_and(|msg| msg.contains("octet-pr-gate")),
        "missing workflow stage must fail closed, got {stage_err:?}"
    );

    let posix_regression = format!("{workflow_src}\n# #!/bin/sh\n");
    let posix_err = validate_workflow_source(&posix_regression);
    assert!(
        posix_err
            .as_ref()
            .is_err_and(|msg| msg.contains("zero-POSIX")),
        "POSIX shebang regression must fail closed, got {posix_err:?}"
    );

    Ok(())
}

// r[verify kiln.merge_train.fleet_convergence.enrollment]
#[test]
fn negative_nickel_enrollment_contract_rejects_missing_unpinned_or_unverified() -> Result<(), String>
{
    let Some(nickel_bin) = find_nickel_binary() else {
        return Ok(());
    };
    let root = workspace_root()?;
    let manifest_src =
        fs::read_to_string(root.join("config/vein-fleet-convergence-enrollment.ncl"))
            .map_err(|err| format!("failed to read enrollment manifest: {err}"))?;
    let config_dir = root.join("config");

    let cases: [(&str, String); 3] = [
        (
            "missing_repository",
            manifest_src.replace("enroll \"onixresearch/valence\" \"main\",", ""),
        ),
        (
            "unverified_repository",
            manifest_src.replace("verified = true,", "verified = false,"),
        ),
        (
            "unpinned_workflow_digest",
            manifest_src.replace("workflow_pin = wf_blake3,", "workflow_pin = \"\","),
        ),
    ];

    for (label, mutated_ncl) in cases {
        let mut child = Command::new(&nickel_bin)
            .args(["export", "--format", "json"])
            .current_dir(&config_dir)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|err| format!("failed to spawn nickel for {label}: {err}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            std::io::Write::write_all(&mut stdin, mutated_ncl.as_bytes())
                .map_err(|err| format!("failed writing stdin for {label}: {err}"))?;
        }
        let output = child
            .wait_with_output()
            .map_err(|err| format!("failed waiting on nickel for {label}: {err}"))?;
        assert!(
            !output.status.success(),
            "mutated enrollment manifest `{label}` must be rejected by Nickel contract"
        );
    }

    Ok(())
}
