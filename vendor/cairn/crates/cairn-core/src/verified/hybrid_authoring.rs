use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::verified::{
    evidence::canonical_json_hash,
    structured_lifecycle::{validate_structured_lifecycle_bundle, STRUCTURED_LIFECYCLE_SCHEMA_V1},
};

pub const HYBRID_CHANGE_SCHEMA_V1: &str = "cairn.hybrid-change.v1";
pub const HYBRID_SPEC_SCHEMA_V1: &str = "cairn.hybrid-spec.v1";

const CHANGE_FIELDS: &[&str] = &[
    "schema",
    "id",
    "summary",
    "profile",
    "prose_doc",
    "depends_on",
    "footprint",
    "tasks",
    "requirements",
    "probes",
    "lattice_checks",
];

const SPEC_FIELDS: &[&str] = &["schema", "id", "purpose", "prose_doc", "requirements"];
const FOOTPRINT_FIELDS: &[&str] = &["units", "paths", "crates", "interfaces"];
const REQUIREMENT_FIELDS: &[&str] = &["id", "strength", "statement", "scenarios"];
const SCENARIO_FIELDS: &[&str] = &["id", "given", "when", "then"];
const TASK_FIELDS: &[&str] = &["id", "summary", "status", "covers"];
const PROBE_FIELDS: &[&str] = &["id", "requirements", "coverage_class", "evidence_role"];
const LATTICE_CHECK_FIELDS: &[&str] = &["id", "target", "command", "required"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProseFormat {
    Adoc,
    Md,
}

impl ProseFormat {
    #[must_use]
    pub const fn extension(self) -> &'static str {
        match self {
            Self::Adoc => "adoc",
            Self::Md => "md",
        }
    }

    #[must_use]
    pub const fn default_design_filename(self) -> &'static str {
        match self {
            Self::Adoc => "design.adoc",
            Self::Md => "design.md",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HybridAuthoringIssue {
    pub code: String,
    pub message: String,
    pub field_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HybridAuthoringReport {
    pub valid: bool,
    pub issues: Vec<HybridAuthoringIssue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridScenario {
    pub id: String,
    pub given: Vec<String>,
    pub when: Vec<String>,
    pub then: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridRequirement {
    pub id: String,
    pub strength: String,
    pub statement: String,
    pub scenarios: Vec<HybridScenario>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridTask {
    pub id: String,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default = "default_task_status")]
    pub status: String,
    pub covers: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridProbe {
    pub id: String,
    pub requirements: Vec<String>,
    pub coverage_class: String,
    pub evidence_role: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridFootprint {
    #[serde(default)]
    pub units: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default)]
    pub crates: Vec<String>,
    #[serde(default)]
    pub interfaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridLatticeCheck {
    pub id: String,
    pub target: String,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default = "default_required")]
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridChangeDocument {
    pub schema: String,
    pub id: String,
    pub summary: String,
    #[serde(default = "default_profile")]
    pub profile: String,
    #[serde(default)]
    pub prose_doc: Option<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub footprint: HybridFootprint,
    #[serde(default)]
    pub tasks: Vec<HybridTask>,
    #[serde(default)]
    pub requirements: Vec<HybridRequirement>,
    #[serde(default)]
    pub probes: Vec<HybridProbe>,
    #[serde(default)]
    pub lattice_checks: Vec<HybridLatticeCheck>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HybridSpecDocument {
    pub schema: String,
    pub id: String,
    pub purpose: String,
    #[serde(default)]
    pub prose_doc: Option<String>,
    pub requirements: Vec<HybridRequirement>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderedAdocArtifact {
    pub path: String,
    pub content: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdocLintDiagnostic {
    pub code: String,
    pub line: usize,
    pub column: usize,
    pub snippet: String,
    pub message: String,
    pub suggestion: String,
}

fn default_task_status() -> String {
    "todo".to_string()
}

fn default_profile() -> String {
    "spec-driven".to_string()
}

const fn default_required() -> bool {
    true
}

#[must_use]
pub fn hybrid_document_hash(value: &Value) -> String {
    canonical_json_hash(value)
}

#[must_use]
pub fn hybrid_issue_json(issue: &HybridAuthoringIssue) -> Value {
    json!({
        "code": issue.code,
        "message": issue.message,
        "field_path": issue.field_path,
    })
}

pub fn parse_hybrid_change_document(
    value: &Value,
) -> Result<HybridChangeDocument, Vec<HybridAuthoringIssue>> {
    let mut issues = Vec::new();
    check_change_unknown_fields(value, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let doc: HybridChangeDocument = serde_json::from_value(value.clone()).map_err(|err| {
        vec![issue(
            "hybrid_authoring.schema.invalid",
            format!("invalid hybrid change document: {err}"),
            "change",
        )]
    })?;
    let report = validate_hybrid_change_document(&doc, &BTreeSet::new());
    if report.valid {
        Ok(doc)
    } else {
        Err(report.issues)
    }
}

pub fn parse_hybrid_change_document_with_external(
    value: &Value,
    external_requirement_ids: &BTreeSet<String>,
) -> Result<HybridChangeDocument, Vec<HybridAuthoringIssue>> {
    let mut issues = Vec::new();
    check_change_unknown_fields(value, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let doc: HybridChangeDocument = serde_json::from_value(value.clone()).map_err(|err| {
        vec![issue(
            "hybrid_authoring.schema.invalid",
            format!("invalid hybrid change document: {err}"),
            "change",
        )]
    })?;
    let report = validate_hybrid_change_document(&doc, external_requirement_ids);
    if report.valid {
        Ok(doc)
    } else {
        Err(report.issues)
    }
}

pub fn parse_hybrid_spec_document(
    value: &Value,
) -> Result<HybridSpecDocument, Vec<HybridAuthoringIssue>> {
    let mut issues = Vec::new();
    check_spec_unknown_fields(value, &mut issues);
    if !issues.is_empty() {
        return Err(issues);
    }
    let doc: HybridSpecDocument = serde_json::from_value(value.clone()).map_err(|err| {
        vec![issue(
            "hybrid_authoring.schema.invalid",
            format!("invalid hybrid spec document: {err}"),
            "spec",
        )]
    })?;
    let report = validate_hybrid_spec_document(&doc);
    if report.valid {
        Ok(doc)
    } else {
        Err(report.issues)
    }
}

#[must_use]
pub fn validate_hybrid_change_document(
    doc: &HybridChangeDocument,
    external_requirement_ids: &BTreeSet<String>,
) -> HybridAuthoringReport {
    let mut issues = Vec::new();
    if doc.schema != HYBRID_CHANGE_SCHEMA_V1 {
        issues.push(issue(
            "hybrid_authoring.schema.unsupported",
            format!("schema must be {HYBRID_CHANGE_SCHEMA_V1}"),
            "schema",
        ));
    }
    validate_stable_id(&doc.id, "id", &mut issues);
    validate_non_empty(&doc.summary, "summary", &mut issues);
    validate_stable_id(&doc.profile, "profile", &mut issues);

    if let Some(prose_doc) = doc.prose_doc.as_deref() {
        validate_prose_doc_path(prose_doc, "prose_doc", &mut issues);
    }
    for (index, dep) in doc.depends_on.iter().enumerate() {
        validate_stable_id(dep, &format!("depends_on[{index}]"), &mut issues);
    }
    validate_string_list(&doc.footprint.units, "footprint.units", &mut issues);
    validate_string_list(&doc.footprint.paths, "footprint.paths", &mut issues);
    validate_string_list(&doc.footprint.crates, "footprint.crates", &mut issues);
    validate_string_list(
        &doc.footprint.interfaces,
        "footprint.interfaces",
        &mut issues,
    );

    let mut seen_ids = BTreeSet::new();
    record_unique_id(&doc.id, "id", &mut seen_ids, &mut issues);

    let mut known_requirements = external_requirement_ids.clone();
    for (index, req) in doc.requirements.iter().enumerate() {
        let path = format!("requirements[{index}]");
        validate_requirement(req, &path, &mut seen_ids, &mut issues);
        known_requirements.insert(req.id.clone());
    }

    for (index, task) in doc.tasks.iter().enumerate() {
        let path = format!("tasks[{index}]");
        validate_task(task, &path, &known_requirements, &mut seen_ids, &mut issues);
    }

    for (index, probe) in doc.probes.iter().enumerate() {
        let path = format!("probes[{index}]");
        validate_probe(
            probe,
            &path,
            &known_requirements,
            &mut seen_ids,
            &mut issues,
        );
    }

    for (index, check) in doc.lattice_checks.iter().enumerate() {
        let path = format!("lattice_checks[{index}]");
        validate_lattice_check(check, &path, &mut seen_ids, &mut issues);
    }

    HybridAuthoringReport {
        valid: issues.is_empty(),
        issues,
    }
}

#[must_use]
pub fn validate_hybrid_spec_document(doc: &HybridSpecDocument) -> HybridAuthoringReport {
    let mut issues = Vec::new();
    if doc.schema != HYBRID_SPEC_SCHEMA_V1 {
        issues.push(issue(
            "hybrid_authoring.schema.unsupported",
            format!("schema must be {HYBRID_SPEC_SCHEMA_V1}"),
            "schema",
        ));
    }
    validate_stable_id(&doc.id, "id", &mut issues);
    validate_non_empty(&doc.purpose, "purpose", &mut issues);
    if let Some(prose_doc) = doc.prose_doc.as_deref() {
        validate_prose_doc_path(prose_doc, "prose_doc", &mut issues);
    }
    if doc.requirements.is_empty() {
        issues.push(issue(
            "hybrid_authoring.requirements.empty",
            "spec must define at least one requirement",
            "requirements",
        ));
    }

    let mut seen_ids = BTreeSet::new();
    record_unique_id(&doc.id, "id", &mut seen_ids, &mut issues);
    for (index, req) in doc.requirements.iter().enumerate() {
        validate_requirement(
            req,
            &format!("requirements[{index}]"),
            &mut seen_ids,
            &mut issues,
        );
    }

    HybridAuthoringReport {
        valid: issues.is_empty(),
        issues,
    }
}

pub fn validate_prose_doc_path(
    path: &str,
    field_path: &str,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    if !is_safe_relative_prose_path(path) {
        issues.push(issue(
            "hybrid_authoring.prose_doc.unsafe_path",
            format!("prose_doc must be a safe relative .adoc or .md path: {path}"),
            field_path,
        ));
    }
}

#[must_use]
pub fn is_safe_relative_prose_path(path: &str) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || path.contains("//")
        || has_windows_drive_prefix(path)
    {
        return false;
    }
    let has_safe_segments = path
        .split('/')
        .all(|segment| !segment.is_empty() && segment != "." && segment != "..");
    if !has_safe_segments {
        return false;
    }
    path.ends_with(".adoc") || path.ends_with(".md")
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn validate_requirement(
    req: &HybridRequirement,
    path: &str,
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    validate_stable_id(&req.id, &format!("{path}.id"), issues);
    record_unique_id(&req.id, &format!("{path}.id"), seen_ids, issues);
    if !matches!(req.strength.as_str(), "MUST" | "SHALL" | "SHOULD" | "MAY") {
        issues.push(issue(
            "hybrid_authoring.strength.invalid",
            "strength must be MUST, SHALL, SHOULD, or MAY",
            format!("{path}.strength"),
        ));
    }
    validate_non_empty(&req.statement, &format!("{path}.statement"), issues);
    if req.scenarios.is_empty() {
        issues.push(issue(
            "hybrid_authoring.scenarios.empty",
            "requirement must include at least one scenario",
            format!("{path}.scenarios"),
        ));
    }
    for (index, scenario) in req.scenarios.iter().enumerate() {
        let scenario_path = format!("{path}.scenarios[{index}]");
        validate_stable_id(&scenario.id, &format!("{scenario_path}.id"), issues);
        record_unique_id(
            &scenario.id,
            &format!("{scenario_path}.id"),
            seen_ids,
            issues,
        );
        validate_non_empty_array(&scenario.given, &format!("{scenario_path}.given"), issues);
        validate_non_empty_array(&scenario.when, &format!("{scenario_path}.when"), issues);
        validate_non_empty_array(&scenario.then, &format!("{scenario_path}.then"), issues);
    }
}

fn validate_task(
    task: &HybridTask,
    path: &str,
    known_requirements: &BTreeSet<String>,
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    validate_stable_id(&task.id, &format!("{path}.id"), issues);
    record_unique_id(&task.id, &format!("{path}.id"), seen_ids, issues);
    if let Some(summary) = task.summary.as_deref() {
        validate_non_empty(summary, &format!("{path}.summary"), issues);
    }
    if !matches!(
        task.status.as_str(),
        "todo" | "in_progress" | "done" | "blocked" | "skipped"
    ) {
        issues.push(issue(
            "hybrid_authoring.task.status.invalid",
            "task status must be todo, in_progress, done, blocked, or skipped",
            format!("{path}.status"),
        ));
    }
    if task.covers.is_empty() {
        issues.push(issue(
            "hybrid_authoring.task.missing_requirement_link",
            format!("task `{}` must link to at least one requirement", task.id),
            format!("{path}.covers"),
        ));
        return;
    }
    for (index, req_ref) in task.covers.iter().enumerate() {
        let ref_path = format!("{path}.covers[{index}]");
        validate_stable_id(req_ref, &ref_path, issues);
        if !known_requirements.contains(req_ref) {
            issues.push(issue(
                "hybrid_authoring.requirement_ref.unknown",
                format!("unknown requirement reference: {req_ref}"),
                ref_path,
            ));
        }
    }
}

fn validate_probe(
    probe: &HybridProbe,
    path: &str,
    known_requirements: &BTreeSet<String>,
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    validate_stable_id(&probe.id, &format!("{path}.id"), issues);
    record_unique_id(&probe.id, &format!("{path}.id"), seen_ids, issues);
    if !matches!(
        probe.coverage_class.as_str(),
        "positive" | "negative" | "malformed-input" | "boundary" | "regression"
    ) {
        issues.push(issue(
            "hybrid_authoring.probe.coverage_class.invalid",
            "coverage_class must be positive, negative, malformed-input, boundary, or regression",
            format!("{path}.coverage_class"),
        ));
    }
    validate_non_empty(
        &probe.evidence_role,
        &format!("{path}.evidence_role"),
        issues,
    );
    if probe.requirements.is_empty() {
        issues.push(issue(
            "hybrid_authoring.probe.missing_requirement_link",
            format!(
                "probe `{}` must reference at least one requirement",
                probe.id
            ),
            format!("{path}.requirements"),
        ));
        return;
    }
    for (index, req_ref) in probe.requirements.iter().enumerate() {
        let ref_path = format!("{path}.requirements[{index}]");
        validate_stable_id(req_ref, &ref_path, issues);
        if !known_requirements.contains(req_ref) {
            issues.push(issue(
                "hybrid_authoring.requirement_ref.unknown",
                format!("unknown requirement reference: {req_ref}"),
                ref_path,
            ));
        }
    }
}

fn validate_lattice_check(
    check: &HybridLatticeCheck,
    path: &str,
    seen_ids: &mut BTreeSet<String>,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    validate_stable_id(&check.id, &format!("{path}.id"), issues);
    record_unique_id(&check.id, &format!("{path}.id"), seen_ids, issues);
    validate_non_empty(&check.target, &format!("{path}.target"), issues);
    if let Some(command) = check.command.as_deref() {
        validate_non_empty_array(command, &format!("{path}.command"), issues);
    }
}

fn check_change_unknown_fields(value: &Value, issues: &mut Vec<HybridAuthoringIssue>) {
    check_allowed_keys(value, CHANGE_FIELDS, "", issues);
    if let Some(footprint) = value.get("footprint") {
        check_allowed_keys(footprint, FOOTPRINT_FIELDS, "footprint", issues);
    }
    if let Some(reqs) = value.get("requirements").and_then(Value::as_array) {
        check_requirements_unknown_fields(reqs, "requirements", issues);
    }
    if let Some(tasks) = value.get("tasks").and_then(Value::as_array) {
        for (index, task) in tasks.iter().enumerate() {
            check_allowed_keys(task, TASK_FIELDS, &format!("tasks[{index}]"), issues);
        }
    }
    if let Some(probes) = value.get("probes").and_then(Value::as_array) {
        for (index, probe) in probes.iter().enumerate() {
            check_allowed_keys(probe, PROBE_FIELDS, &format!("probes[{index}]"), issues);
        }
    }
    if let Some(checks) = value.get("lattice_checks").and_then(Value::as_array) {
        for (index, check) in checks.iter().enumerate() {
            check_allowed_keys(
                check,
                LATTICE_CHECK_FIELDS,
                &format!("lattice_checks[{index}]"),
                issues,
            );
        }
    }
}

fn check_spec_unknown_fields(value: &Value, issues: &mut Vec<HybridAuthoringIssue>) {
    check_allowed_keys(value, SPEC_FIELDS, "", issues);
    if let Some(reqs) = value.get("requirements").and_then(Value::as_array) {
        check_requirements_unknown_fields(reqs, "requirements", issues);
    }
}

fn check_requirements_unknown_fields(
    requirements: &[Value],
    prefix: &str,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    for (req_idx, req) in requirements.iter().enumerate() {
        let req_path = format!("{prefix}[{req_idx}]");
        check_allowed_keys(req, REQUIREMENT_FIELDS, &req_path, issues);
        if let Some(scenarios) = req.get("scenarios").and_then(Value::as_array) {
            for (sc_idx, scenario) in scenarios.iter().enumerate() {
                check_allowed_keys(
                    scenario,
                    SCENARIO_FIELDS,
                    &format!("{req_path}.scenarios[{sc_idx}]"),
                    issues,
                );
            }
        }
    }
}

fn check_allowed_keys(
    value: &Value,
    allowed: &[&str],
    prefix: &str,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    let Some(object) = value.as_object() else {
        return;
    };
    for key in object.keys() {
        if !allowed.contains(&key.as_str()) {
            let field_path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            issues.push(issue(
                "hybrid_authoring.unknown_field",
                format!("unknown field `{key}`"),
                field_path,
            ));
        }
    }
}

fn record_unique_id(
    id: &str,
    field_path: &str,
    seen: &mut BTreeSet<String>,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    if !id.is_empty() && !seen.insert(id.to_string()) {
        issues.push(issue(
            "hybrid_authoring.id.duplicate",
            format!("duplicate hybrid lifecycle id: {id}"),
            field_path,
        ));
    }
}

fn validate_stable_id(value: &str, field_path: &str, issues: &mut Vec<HybridAuthoringIssue>) {
    if value.is_empty() {
        issues.push(issue(
            "hybrid_authoring.id.missing",
            "id must not be empty",
            field_path,
        ));
    } else if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'-'))
    {
        issues.push(issue(
            "hybrid_authoring.id.malformed",
            format!(
                "id must contain only ASCII letters, digits, underscores, dots, or hyphens: {value}"
            ),
            field_path,
        ));
    }
}

fn validate_non_empty(value: &str, field_path: &str, issues: &mut Vec<HybridAuthoringIssue>) {
    if value.trim().is_empty() {
        issues.push(issue(
            "hybrid_authoring.field.empty",
            "field must be a non-empty string",
            field_path,
        ));
    }
}

fn validate_non_empty_array(
    items: &[String],
    field_path: &str,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    if items.is_empty() {
        issues.push(issue(
            "hybrid_authoring.array.empty",
            "array must contain at least one non-empty string",
            field_path,
        ));
        return;
    }
    validate_string_list(items, field_path, issues);
}

fn validate_string_list(
    items: &[String],
    field_path: &str,
    issues: &mut Vec<HybridAuthoringIssue>,
) {
    for (index, item) in items.iter().enumerate() {
        if item.trim().is_empty() {
            issues.push(issue(
                "hybrid_authoring.field.empty",
                "list item must be a non-empty string",
                format!("{field_path}[{index}]"),
            ));
        }
    }
}

fn issue(
    code: impl Into<String>,
    message: impl Into<String>,
    field_path: impl Into<String>,
) -> HybridAuthoringIssue {
    HybridAuthoringIssue {
        code: code.into(),
        message: message.into(),
        field_path: field_path.into(),
    }
}

#[must_use]
pub fn render_hybrid_change_adoc(doc: &HybridChangeDocument) -> String {
    let status = compute_change_status(doc);
    let mut out = String::new();
    out.push_str(&format!("= Change: {}\n", doc.id));
    out.push_str(&format!(":change-id: {}\n", doc.id));
    out.push_str(&format!(":status: {status}\n"));
    out.push_str(&format!(":profile: {}\n", doc.profile));
    out.push_str(&format!(":schema: {}\n", doc.schema));
    out.push_str(":sectanchors:\n:toc: preamble\n\n");
    out.push_str(&doc.summary);
    out.push('\n');

    if let Some(prose_doc) = doc.prose_doc.as_deref() {
        append_prose_section(&mut out, prose_doc);
    }

    if !doc.depends_on.is_empty() {
        out.push_str("\n== Dependencies\n\n");
        for dep in &doc.depends_on {
            out.push_str(&format!("* xref:../{dep}/change.adoc[{dep}]\n"));
        }
    }

    append_footprint_section(&mut out, &doc.footprint);

    if !doc.requirements.is_empty() {
        append_requirements_section(&mut out, &doc.requirements);
    }

    if !doc.tasks.is_empty() {
        append_tasks_table(&mut out, &doc.tasks);
    }

    if !doc.probes.is_empty() {
        append_probes_table(&mut out, &doc.probes);
    }

    if !doc.lattice_checks.is_empty() {
        append_lattice_checks_table(&mut out, &doc.lattice_checks);
    }

    out
}

#[must_use]
pub fn render_hybrid_spec_adoc(doc: &HybridSpecDocument) -> String {
    let mut out = String::new();
    out.push_str(&format!("= Spec: {}\n", doc.id));
    out.push_str(&format!(":spec-id: {}\n", doc.id));
    out.push_str(":status: active\n");
    out.push_str(":profile: spec\n");
    out.push_str(&format!(":schema: {}\n", doc.schema));
    out.push_str(":sectanchors:\n\n");
    out.push_str("== Purpose\n\n");
    out.push_str(&doc.purpose);
    out.push('\n');

    if let Some(prose_doc) = doc.prose_doc.as_deref() {
        append_prose_section(&mut out, prose_doc);
    }

    append_requirements_section(&mut out, &doc.requirements);
    out
}

pub fn render_structured_bundle_adoc(
    bundle: &Value,
) -> Result<Vec<RenderedAdocArtifact>, Vec<HybridAuthoringIssue>> {
    let report = validate_structured_lifecycle_bundle(bundle);
    if !report.valid {
        return Err(report
            .issues
            .into_iter()
            .map(|entry| issue(entry.code, entry.message, entry.field_path))
            .collect());
    }

    let mut artifacts = Vec::new();
    if let Some(specs) = bundle.get("specs").and_then(Value::as_array) {
        for spec in specs {
            if let Some(rendered) = render_bundle_spec_adoc(spec) {
                artifacts.push(rendered);
            }
        }
    }
    if let Some(changes) = bundle.get("changes").and_then(Value::as_array) {
        for change in changes {
            if let Some(rendered) = render_bundle_change_adoc(change) {
                artifacts.push(rendered);
            }
        }
    }
    Ok(artifacts)
}

pub fn render_hybrid_value_adoc(
    value: &Value,
) -> Result<Vec<RenderedAdocArtifact>, Vec<HybridAuthoringIssue>> {
    match value.get("schema").and_then(Value::as_str) {
        Some(HYBRID_CHANGE_SCHEMA_V1) => {
            let doc = parse_hybrid_change_document(value)?;
            Ok(vec![RenderedAdocArtifact {
                path: format!("changes/{}/change.adoc", doc.id),
                content: render_hybrid_change_adoc(&doc),
            }])
        }
        Some(HYBRID_SPEC_SCHEMA_V1) => {
            let doc = parse_hybrid_spec_document(value)?;
            Ok(vec![RenderedAdocArtifact {
                path: format!("specs/{}/spec.adoc", doc.id),
                content: render_hybrid_spec_adoc(&doc),
            }])
        }
        Some(STRUCTURED_LIFECYCLE_SCHEMA_V1) => render_structured_bundle_adoc(value),
        Some(other) => Err(vec![issue(
            "hybrid_authoring.schema.unsupported",
            format!("unsupported schema for AsciiDoc rendering: {other}"),
            "schema",
        )]),
        None => Err(vec![issue(
            "hybrid_authoring.schema.missing",
            "schema field is required for AsciiDoc rendering",
            "schema",
        )]),
    }
}

fn render_bundle_spec_adoc(spec: &Value) -> Option<RenderedAdocArtifact> {
    let id = spec.get("id")?.as_str()?.to_string();
    let purpose = spec
        .get("purpose")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let requirements = spec
        .get("requirements")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<HybridRequirement>(item.clone()).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let doc = HybridSpecDocument {
        schema: HYBRID_SPEC_SCHEMA_V1.to_string(),
        id: id.clone(),
        purpose,
        prose_doc: None,
        requirements,
    };
    Some(RenderedAdocArtifact {
        path: format!("specs/{id}/spec.adoc"),
        content: render_hybrid_spec_adoc(&doc),
    })
}

fn render_bundle_change_adoc(change: &Value) -> Option<RenderedAdocArtifact> {
    let id = change.get("id")?.as_str()?.to_string();
    let tasks = change
        .get("tasks")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<HybridTask>(item.clone()).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let probes = change
        .get("probes")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<HybridProbe>(item.clone()).ok())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let doc = HybridChangeDocument {
        schema: HYBRID_CHANGE_SCHEMA_V1.to_string(),
        id: id.clone(),
        summary: format!("Structured lifecycle change {id}."),
        profile: "structured-lifecycle".to_string(),
        prose_doc: None,
        depends_on: Vec::new(),
        footprint: HybridFootprint::default(),
        tasks,
        requirements: Vec::new(),
        probes,
        lattice_checks: Vec::new(),
    };
    Some(RenderedAdocArtifact {
        path: format!("changes/{id}/change.adoc"),
        content: render_hybrid_change_adoc(&doc),
    })
}

fn compute_change_status(doc: &HybridChangeDocument) -> &'static str {
    if doc.tasks.is_empty() {
        return "planned";
    }
    let all_done = doc
        .tasks
        .iter()
        .all(|task| matches!(task.status.as_str(), "done" | "skipped"));
    if all_done {
        return "complete";
    }
    let any_blocked = doc.tasks.iter().any(|task| task.status == "blocked");
    if any_blocked {
        return "blocked";
    }
    let any_active = doc
        .tasks
        .iter()
        .any(|task| matches!(task.status.as_str(), "in_progress" | "done"));
    if any_active {
        "in_progress"
    } else {
        "planned"
    }
}

fn append_prose_section(out: &mut String, prose_doc: &str) {
    out.push_str("\n== Narrative\n\n");
    if prose_doc.ends_with(".adoc") {
        out.push_str(&format!("include::{prose_doc}[leveloffset=+1]\n"));
    } else {
        out.push_str(&format!("Companion prose: xref:{prose_doc}[{prose_doc}]\n"));
    }
}

fn append_footprint_section(out: &mut String, footprint: &HybridFootprint) {
    out.push_str("\n== Footprint\n\n");
    out.push_str("[cols=\"1,3\",options=\"header\"]\n|===\n| Kind | Targets\n");
    append_footprint_row(out, "Units", &footprint.units);
    append_footprint_row(out, "Paths", &footprint.paths);
    append_footprint_row(out, "Crates", &footprint.crates);
    append_footprint_row(out, "Interfaces", &footprint.interfaces);
    out.push_str("|===\n");
}

fn append_footprint_row(out: &mut String, label: &str, items: &[String]) {
    let rendered = if items.is_empty() {
        "none".to_string()
    } else {
        items
            .iter()
            .map(|item| format!("`{}`", escape_adoc_cell(item)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str(&format!("| {label} | {rendered}\n"));
}

fn append_requirements_section(out: &mut String, requirements: &[HybridRequirement]) {
    out.push_str("\n== Requirements\n");
    for req in requirements {
        out.push_str(&format!("\n[[req.{}]]\n", req.id));
        out.push_str(&format!("=== Requirement: {}\n\n", req.id));
        out.push_str(&format!("*Strength:* `{}`\n\n", req.strength));
        out.push_str(&format!("{}\n", req.statement));
        for scenario in &req.scenarios {
            out.push_str(&format!("\n[[scenario.{}.{}]]\n", req.id, scenario.id));
            out.push_str(&format!("==== Scenario: {}\n\n", scenario.id));
            for item in &scenario.given {
                out.push_str(&format!("* *GIVEN* {item}\n"));
            }
            for item in &scenario.when {
                out.push_str(&format!("* *WHEN* {item}\n"));
            }
            for item in &scenario.then {
                out.push_str(&format!("* *THEN* {item}\n"));
            }
        }
    }
}

fn append_tasks_table(out: &mut String, tasks: &[HybridTask]) {
    out.push_str("\n== Tasks\n\n");
    out.push_str("[cols=\"1,1,2,2\",options=\"header\"]\n|===\n");
    out.push_str("| Task ID | Status | Summary | Covers\n");
    for task in tasks {
        let summary = task
            .summary
            .as_deref()
            .map(escape_adoc_cell)
            .unwrap_or_else(|| "-".to_string());
        let covers = task
            .covers
            .iter()
            .map(|req_id| format!("<<req.{req_id},{req_id}>>"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {}\n",
            escape_adoc_cell(&task.id),
            escape_adoc_cell(&task.status),
            summary,
            covers
        ));
    }
    out.push_str("|===\n");
}

fn append_probes_table(out: &mut String, probes: &[HybridProbe]) {
    out.push_str("\n== Probes\n\n");
    out.push_str("[cols=\"1,1,1,2\",options=\"header\"]\n|===\n");
    out.push_str("| Probe ID | Coverage Class | Evidence Role | Requirements\n");
    for probe in probes {
        let reqs = probe
            .requirements
            .iter()
            .map(|req_id| format!("<<req.{req_id},{req_id}>>"))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {}\n",
            escape_adoc_cell(&probe.id),
            escape_adoc_cell(&probe.coverage_class),
            escape_adoc_cell(&probe.evidence_role),
            reqs
        ));
    }
    out.push_str("|===\n");
}

fn append_lattice_checks_table(out: &mut String, checks: &[HybridLatticeCheck]) {
    out.push_str("\n== Lattice Checks\n\n");
    out.push_str("[cols=\"1,2,2,1\",options=\"header\"]\n|===\n");
    out.push_str("| Check ID | Target | Command | Required\n");
    for check in checks {
        let command = check
            .command
            .as_ref()
            .map(|parts| format!("`{}`", escape_adoc_cell(&parts.join(" "))))
            .unwrap_or_else(|| "-".to_string());
        out.push_str(&format!(
            "| `{}` | `{}` | {} | {}\n",
            escape_adoc_cell(&check.id),
            escape_adoc_cell(&check.target),
            command,
            check.required
        ));
    }
    out.push_str("|===\n");
}

fn escape_adoc_cell(text: &str) -> String {
    text.replace('|', "\\|")
}

#[must_use]
pub fn lint_adoc_stray_markdown(content: &str) -> Vec<AdocLintDiagnostic> {
    let mut diagnostics = Vec::new();
    let mut adoc_block: Option<(char, usize)> = None;
    let mut in_md_fence = false;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_no = idx + 1;
        let trimmed = raw_line.trim();

        if let Some((delim_char, delim_len)) = adoc_block {
            if is_adoc_delimiter_close(trimmed, delim_char, delim_len) {
                adoc_block = None;
            }
            continue;
        }

        if in_md_fence {
            if trimmed.starts_with("```") {
                in_md_fence = false;
            }
            continue;
        }

        if let Some((delim_char, delim_len)) = detect_adoc_delimiter_open(trimmed) {
            adoc_block = Some((delim_char, delim_len));
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim();
            let col = raw_line.find("```").map_or(1, |pos| pos + 1);
            let suggestion = if lang.is_empty() {
                "----".to_string()
            } else {
                format!("[source,{lang}]\n----")
            };
            diagnostics.push(AdocLintDiagnostic {
                code: "adoc.stray_markdown.fenced_code_block".to_string(),
                line: line_no,
                column: col,
                snippet: trimmed.to_string(),
                message: "fenced triple-backtick code block is Markdown syntax; use AsciiDoc `[source]` + `----`".to_string(),
                suggestion,
            });
            in_md_fence = true;
            continue;
        }

        if let Some(diag) = detect_atx_heading(raw_line, line_no) {
            diagnostics.push(diag);
        }

        let code_ranges = inline_backtick_ranges(raw_line);
        detect_double_asterisk_bold(raw_line, line_no, &code_ranges, &mut diagnostics);
        detect_markdown_links(raw_line, line_no, &code_ranges, &mut diagnostics);
    }

    diagnostics.sort_by(|left, right| {
        left.line
            .cmp(&right.line)
            .then(left.column.cmp(&right.column))
            .then(left.code.cmp(&right.code))
    });
    diagnostics
}

fn detect_adoc_delimiter_open(trimmed: &str) -> Option<(char, usize)> {
    let first = trimmed.chars().next()?;
    if !matches!(first, '-' | '.' | '/' | '+') {
        return None;
    }
    let len = trimmed.len();
    if len >= 4 && trimmed.bytes().all(|byte| byte == first as u8) {
        Some((first, len))
    } else {
        None
    }
}

fn is_adoc_delimiter_close(trimmed: &str, delim_char: char, delim_len: usize) -> bool {
    trimmed.len() == delim_len && trimmed.bytes().all(|byte| byte == delim_char as u8)
}

fn detect_atx_heading(raw_line: &str, line_no: usize) -> Option<AdocLintDiagnostic> {
    let hashes = raw_line.bytes().take_while(|byte| *byte == b'#').count();
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let after = &raw_line[hashes..];
    if !after.starts_with(' ') && !after.starts_with('\t') {
        return None;
    }
    let title = after.trim();
    if title.is_empty() {
        return None;
    }
    let replacement = format!("{} {title}", "=".repeat(hashes));
    Some(AdocLintDiagnostic {
        code: "adoc.stray_markdown.atx_heading".to_string(),
        line: line_no,
        column: 1,
        snippet: raw_line.trim_end().to_string(),
        message: format!(
            "Markdown ATX heading `{}` found in AsciiDoc file",
            &raw_line[..hashes]
        ),
        suggestion: replacement,
    })
}

fn inline_backtick_ranges(line: &str) -> Vec<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut ranges = Vec::new();
    let mut idx = 0;
    while idx < bytes.len() {
        if bytes[idx] == b'`' {
            let start = idx;
            let mut end = idx + 1;
            while end < bytes.len() && bytes[end] != b'`' {
                end += 1;
            }
            if end < bytes.len() {
                ranges.push((start, end + 1));
                idx = end + 1;
                continue;
            }
        }
        idx += 1;
    }
    ranges
}

fn in_ranges(index: usize, ranges: &[(usize, usize)]) -> bool {
    ranges
        .iter()
        .any(|(start, end)| index >= *start && index < *end)
}

fn detect_double_asterisk_bold(
    line: &str,
    line_no: usize,
    code_ranges: &[(usize, usize)],
    out: &mut Vec<AdocLintDiagnostic>,
) {
    let bytes = line.as_bytes();
    let mut idx = 0;
    while idx + 1 < bytes.len() {
        if in_ranges(idx, code_ranges) {
            idx += 1;
            continue;
        }
        if bytes[idx] == b'*' && bytes[idx + 1] == b'*' {
            let prev_is_star = idx > 0 && bytes[idx - 1] == b'*';
            let next_is_star = idx + 2 < bytes.len() && bytes[idx + 2] == b'*';
            if prev_is_star || next_is_star {
                while idx < bytes.len() && bytes[idx] == b'*' {
                    idx += 1;
                }
                continue;
            }
            if let Some(close_rel) = find_closing_double_asterisk(&bytes[idx + 2..]) {
                let close = idx + 2 + close_rel;
                if !in_ranges(close, code_ranges) {
                    let inner = &line[idx + 2..close];
                    if !inner.trim().is_empty() && !inner.contains('*') {
                        out.push(AdocLintDiagnostic {
                            code: "adoc.stray_markdown.bold_double_asterisk".to_string(),
                            line: line_no,
                            column: idx + 1,
                            snippet: line[idx..close + 2].to_string(),
                            message: "Markdown double-asterisk bold span `**...**` found in AsciiDoc file".to_string(),
                            suggestion: format!("*{inner}*"),
                        });
                        idx = close + 2;
                        continue;
                    }
                }
            }
        }
        idx += 1;
    }
}

fn find_closing_double_asterisk(slice: &[u8]) -> Option<usize> {
    let mut idx = 0;
    while idx + 1 < slice.len() {
        if slice[idx] == b'*' && slice[idx + 1] == b'*' {
            let next_is_star = idx + 2 < slice.len() && slice[idx + 2] == b'*';
            if !next_is_star {
                return Some(idx);
            }
            return None;
        }
        idx += 1;
    }
    None
}

fn detect_markdown_links(
    line: &str,
    line_no: usize,
    code_ranges: &[(usize, usize)],
    out: &mut Vec<AdocLintDiagnostic>,
) {
    let bytes = line.as_bytes();
    let mut idx = 0;
    while idx < bytes.len() {
        if in_ranges(idx, code_ranges) {
            idx += 1;
            continue;
        }
        if bytes[idx] == b'[' {
            let is_image = idx > 0 && bytes[idx - 1] == b'!';
            let start = if is_image { idx - 1 } else { idx };
            if let Some((text_end, url_end)) = parse_markdown_link_bounds(bytes, idx) {
                let text = &line[idx + 1..text_end];
                let url = &line[text_end + 2..url_end];
                if !text.is_empty()
                    && !url.is_empty()
                    && !url.chars().any(char::is_whitespace)
                    && !in_ranges(url_end, code_ranges)
                {
                    let suggestion = if is_image {
                        format!("image::{url}[{text}]")
                    } else {
                        format!("link:{url}[{text}]")
                    };
                    out.push(AdocLintDiagnostic {
                        code: "adoc.stray_markdown.markdown_link".to_string(),
                        line: line_no,
                        column: start + 1,
                        snippet: line[start..=url_end].to_string(),
                        message: "Markdown link syntax `[text](url)` found in AsciiDoc file"
                            .to_string(),
                        suggestion,
                    });
                    idx = url_end + 1;
                    continue;
                }
            }
        }
        idx += 1;
    }
}

fn parse_markdown_link_bounds(bytes: &[u8], open_bracket: usize) -> Option<(usize, usize)> {
    let mut pos = open_bracket + 1;
    while pos < bytes.len() && bytes[pos] != b']' {
        if bytes[pos] == b'[' {
            return None;
        }
        pos += 1;
    }
    if pos + 2 >= bytes.len() || bytes[pos] != b']' || bytes[pos + 1] != b'(' {
        return None;
    }
    let text_end = pos;
    pos += 2;
    while pos < bytes.len() && bytes[pos] != b')' {
        if bytes[pos] == b'(' {
            return None;
        }
        pos += 1;
    }
    if pos < bytes.len() && bytes[pos] == b')' {
        Some((text_end, pos))
    } else {
        None
    }
}

#[must_use]
pub fn scaffold_hybrid_change_ncl(
    change_id: &str,
    summary: &str,
    profile: &str,
    prose_doc: Option<&str>,
) -> String {
    let escaped_id = escape_nickel_string(change_id);
    let escaped_summary = escape_nickel_string(summary);
    let escaped_profile = escape_nickel_string(profile);
    let prose_value = match prose_doc {
        Some(path) => format!("\"{}\"", escape_nickel_string(path)),
        None => "null".to_string(),
    };
    let starter_req = format!("{change_id}.req-1");
    let escaped_req = escape_nickel_string(&starter_req);
    format!(
        "{{\n  schema = \"{HYBRID_CHANGE_SCHEMA_V1}\",\n  id = \"{escaped_id}\",\n  summary = \"{escaped_summary}\",\n  profile = \"{escaped_profile}\",\n  prose_doc = {prose_value},\n  depends_on = [],\n  footprint = {{\n    units = [],\n    paths = [],\n    crates = [],\n    interfaces = [],\n  }},\n  requirements = [{{\n    id = \"{escaped_req}\",\n    strength = \"MUST\",\n    statement = \"{escaped_summary}\",\n    scenarios = [{{\n      id = \"primary\",\n      given = [\"a hybrid change workspace\"],\n      \"when\" = [\"Cairn validates the change\"],\n      \"then\" = [\"schema, requirement links, and prose checks pass\"],\n    }}],\n  }}],\n  tasks = [{{\n    id = \"implement\",\n    summary = \"Implement {escaped_id}\",\n    status = \"todo\",\n    covers = [\"{escaped_req}\"],\n  }}],\n  probes = [],\n  lattice_checks = [],\n}}\n"
    )
}

#[must_use]
pub fn scaffold_prose_doc(change_id: &str, summary: &str, format: ProseFormat) -> String {
    match format {
        ProseFormat::Adoc => format!(
            "= Design: {change_id}\n:change-id: {change_id}\n:status: draft\n\n{summary}\n\n== Context and Motivation\n\nDescribe the problem context and architectural constraints here.\n\n== Design Decisions\n\nDocument key tradeoffs, invariants, and verification strategy here.\n"
        ),
        ProseFormat::Md => format!(
            "# Design: {change_id}\n\n{summary}\n\n## Context and Motivation\n\nDescribe the problem context and architectural constraints here.\n\n## Design Decisions\n\nDocument key tradeoffs, invariants, and verification strategy here.\n"
        ),
    }
}

fn escape_nickel_string(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

pub fn aggregate_lint_diagnostics(files: BTreeMap<String, Vec<AdocLintDiagnostic>>) -> Value {
    let diagnostic_count: usize = files.values().map(Vec::len).sum();
    let entries = files
        .into_iter()
        .map(|(path, diagnostics)| {
            json!({
                "path": path,
                "diagnostics": diagnostics,
            })
        })
        .collect::<Vec<_>>();
    json!({
        "files": entries,
        "diagnostic_count": diagnostic_count,
        "clean": diagnostic_count == 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_change_json() -> Value {
        json!({
            "schema": HYBRID_CHANGE_SCHEMA_V1,
            "id": "demo-hybrid",
            "summary": "Demo hybrid change.",
            "profile": "spec-driven",
            "prose_doc": "design.adoc",
            "depends_on": ["foundation"],
            "footprint": {
                "units": ["crates/cairn-core"],
                "paths": ["crates/cairn-core/src/verified/hybrid_authoring.rs"],
                "crates": ["cairn-core"],
                "interfaces": ["cairn lifecycle check-hybrid"]
            },
            "requirements": [{
                "id": "demo.req-1",
                "strength": "MUST",
                "statement": "validate hybrid change",
                "scenarios": [{
                    "id": "valid",
                    "given": ["a valid change.ncl"],
                    "when": ["checked"],
                    "then": ["passes"]
                }]
            }],
            "tasks": [{
                "id": "impl",
                "summary": "Implement demo",
                "status": "todo",
                "covers": ["demo.req-1"]
            }],
            "probes": [{
                "id": "probe-1",
                "requirements": ["demo.req-1"],
                "coverage_class": "positive",
                "evidence_role": "unit"
            }],
            "lattice_checks": [{
                "id": "check-1",
                "target": "cairn-core",
                "command": ["cargo", "test", "-p", "cairn-core"],
                "required": true
            }]
        })
    }

    #[test]
    fn valid_hybrid_change_parses_and_renders_clean_adoc() {
        let doc = parse_hybrid_change_document(&valid_change_json()).expect("valid change");
        let rendered = render_hybrid_change_adoc(&doc);
        assert!(rendered.contains(":change-id: demo-hybrid"));
        assert!(rendered.contains(":status: planned"));
        assert!(rendered.contains(":profile: spec-driven"));
        assert!(rendered.contains("[[req.demo.req-1]]"));
        assert!(rendered.contains("include::design.adoc[leveloffset=+1]"));
        assert!(rendered.contains("xref:../foundation/change.adoc[foundation]"));
        assert!(rendered.contains("|==="));
        let lint = lint_adoc_stray_markdown(&rendered);
        assert!(lint.is_empty(), "rendered adoc triggered lint: {lint:?}");
    }

    #[test]
    fn rejects_unknown_fields_and_unsafe_prose_paths() {
        let mut with_unknown = valid_change_json();
        with_unknown["unexpected"] = json!(true);
        let err = parse_hybrid_change_document(&with_unknown).unwrap_err();
        assert!(err
            .iter()
            .any(|item| item.code == "hybrid_authoring.unknown_field"));

        for bad_path in [
            "../escape.adoc",
            "/abs/design.adoc",
            "dir\\design.adoc",
            "notes.txt",
        ] {
            let mut value = valid_change_json();
            value["prose_doc"] = json!(bad_path);
            let err = parse_hybrid_change_document(&value).unwrap_err();
            assert!(
                err.iter()
                    .any(|item| item.code == "hybrid_authoring.prose_doc.unsafe_path"),
                "expected unsafe path error for {bad_path}: {err:?}"
            );
        }
    }

    #[test]
    fn rejects_duplicate_and_malformed_ids_and_missing_task_links() {
        let mut dup = valid_change_json();
        dup["tasks"][0]["id"] = json!("demo-hybrid");
        let err = parse_hybrid_change_document(&dup).unwrap_err();
        assert!(err
            .iter()
            .any(|item| item.code == "hybrid_authoring.id.duplicate"));

        let mut malformed = valid_change_json();
        malformed["id"] = json!("bad id");
        let err = parse_hybrid_change_document(&malformed).unwrap_err();
        assert!(err
            .iter()
            .any(|item| item.code == "hybrid_authoring.id.malformed"));

        let mut empty_covers = valid_change_json();
        empty_covers["tasks"][0]["covers"] = json!([]);
        let err = parse_hybrid_change_document(&empty_covers).unwrap_err();
        assert!(err
            .iter()
            .any(|item| item.code == "hybrid_authoring.task.missing_requirement_link"));

        let mut unknown_ref = valid_change_json();
        unknown_ref["tasks"][0]["covers"] = json!(["nonexistent.req"]);
        let err = parse_hybrid_change_document(&unknown_ref).unwrap_err();
        assert!(err
            .iter()
            .any(|item| item.code == "hybrid_authoring.requirement_ref.unknown"));
    }

    #[test]
    fn stray_markdown_linter_detects_all_patterns_with_exact_lines() {
        let sample = "\
= Valid Title

# Stray Heading

Paragraph with **bold text** and [a link](https://example.com).

```rust
// # inside markdown fence should not double-report as ATX heading
let x = 1;
```

[source,bash]
----
# valid comment inside AsciiDoc source block
echo \"**not bold**\"
----
";
        let diags = lint_adoc_stray_markdown(sample);
        assert_eq!(diags.len(), 4, "diags: {diags:?}");
        assert_eq!(diags[0].code, "adoc.stray_markdown.atx_heading");
        assert_eq!(diags[0].line, 3);
        assert_eq!(diags[0].suggestion, "= Stray Heading");

        assert_eq!(diags[1].code, "adoc.stray_markdown.bold_double_asterisk");
        assert_eq!(diags[1].line, 5);
        assert_eq!(diags[1].suggestion, "*bold text*");

        assert_eq!(diags[2].code, "adoc.stray_markdown.markdown_link");
        assert_eq!(diags[2].line, 5);
        assert_eq!(diags[2].suggestion, "link:https://example.com[a link]");

        assert_eq!(diags[3].code, "adoc.stray_markdown.fenced_code_block");
        assert_eq!(diags[3].line, 7);
        assert_eq!(diags[3].suggestion, "[source,rust]\n----");
    }

    #[test]
    fn scaffolds_are_deterministic_and_adoc_is_lint_clean() {
        let ncl = scaffold_hybrid_change_ncl(
            "demo",
            "Add hybrid authoring",
            "spec-driven",
            Some("design.adoc"),
        );
        assert!(ncl.contains("prose_doc = \"design.adoc\""));
        assert!(ncl.contains("id = \"demo.req-1\""));

        let adoc = scaffold_prose_doc("demo", "Add hybrid authoring", ProseFormat::Adoc);
        assert!(lint_adoc_stray_markdown(&adoc).is_empty());

        let md = scaffold_prose_doc("demo", "Add hybrid authoring", ProseFormat::Md);
        assert!(md.starts_with("# Design: demo"));
    }

    #[test]
    fn renders_structured_bundle_to_clean_adoc() {
        let bundle = json!({
            "schema": STRUCTURED_LIFECYCLE_SCHEMA_V1,
            "specs": [{
                "id": "demo-spec",
                "purpose": "Spec purpose",
                "requirements": [{
                    "id": "demo.req",
                    "strength": "MUST",
                    "statement": "must work",
                    "scenarios": [{
                        "id": "ok",
                        "given": ["input"],
                        "when": ["run"],
                        "then": ["pass"]
                    }]
                }]
            }],
            "changes": []
        });
        let artifacts = render_structured_bundle_adoc(&bundle).expect("bundle renders");
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].path, "specs/demo-spec/spec.adoc");
        assert!(lint_adoc_stray_markdown(&artifacts[0].content).is_empty());
    }
}
