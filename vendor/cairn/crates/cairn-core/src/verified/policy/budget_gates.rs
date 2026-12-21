use std::collections::BTreeSet;

use crate::verified::evidence::canonical_json_hash;

pub const CAPABILITY_PAYLOAD_BUDGET_FIELD: &str = "capability_payload_budget";
pub const EVIDENCE_SIZE_BUDGET_FIELD: &str = "evidence_size_budget";
pub const NIX_SOURCE_FILTER_SCHEMA_V1: &str = "cairn.nix-source-filter.v1";

pub const DEFAULT_MAX_CROSS_REPO_TARGETS: usize = 2;
pub const DEFAULT_MAX_ARCHIVE_BYTES: u64 = 50 * 1024 * 1024;
pub const DEFAULT_MAX_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub const DEFAULT_MAX_ARCHIVE_FILES: usize = 5_000;

pub const CAPABILITY_PAYLOAD_NON_CLAIM: &str =
    "Static capability_payload_budget gating checks declared cross-repo blast radius and payload naming only; it does not semantically prove downstream value.";

const ENFORCEMENT_ERROR: &str = "error";
const ENFORCEMENT_WARN: &str = "warn";
const ENFORCEMENT_DISABLED: &str = "disabled";
const MIN_CONCRETE_TEXT_CHARS: usize = 10;

const DEFAULT_NIX_SOURCE_FILTER_ALLOWLIST: &[&str] = &[
    ".cairn/changes",
    ".cairn/specs",
    "Cargo.lock",
    "Cargo.toml",
    "cairn-policy",
    "crates",
    "fixtures",
    "flake.lock",
    "flake.nix",
];

const PLACEHOLDER_PAYLOADS: &[&str] = &[
    "tbd",
    "todo",
    "n/a",
    "na",
    "none",
    "placeholder",
    "pending",
    "plumbing only",
    "meta only",
    "ceremony only",
];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityPayloadBudgetPolicy {
    pub enabled: bool,
    pub max_cross_repo_targets: usize,
    pub enforcement: String,
}

impl Default for CapabilityPayloadBudgetPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_cross_repo_targets: DEFAULT_MAX_CROSS_REPO_TARGETS,
            enforcement: ENFORCEMENT_ERROR.to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvidenceSizeBudgetPolicy {
    pub enabled: bool,
    pub max_archive_bytes: u64,
    pub max_file_bytes: u64,
    pub max_archive_files: usize,
    pub enforcement: String,
    pub nix_source_filter_allowlist: Vec<String>,
}

impl Default for EvidenceSizeBudgetPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_archive_bytes: DEFAULT_MAX_ARCHIVE_BYTES,
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_archive_files: DEFAULT_MAX_ARCHIVE_FILES,
            enforcement: ENFORCEMENT_ERROR.to_string(),
            nix_source_filter_allowlist: default_nix_allowlist(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityPayloadChangeInput {
    pub change_name: String,
    pub cross_repo_targets: Vec<String>,
    pub adds_plumbing_schema: bool,
    pub capability_payload: Option<String>,
    pub scope_justification: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityPayloadBudgetCheckResult {
    pub change_name: String,
    pub triggered: bool,
    pub passed: bool,
    pub enforcement: String,
    pub cross_repo_target_count: usize,
    pub cross_repo_targets: Vec<String>,
    pub adds_plumbing_schema: bool,
    pub has_capability_payload: bool,
    pub has_scope_justification: bool,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityPayloadBudgetReport {
    pub enabled: bool,
    pub max_cross_repo_targets: usize,
    pub enforcement: String,
    pub passed: bool,
    pub changes_checked: usize,
    pub triggered_changes: usize,
    pub bypassed_single_repo_changes: usize,
    pub results: Vec<CapabilityPayloadBudgetCheckResult>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub non_claims: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArchiveEvidenceFileEntry {
    pub relative_path: String,
    pub byte_size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct NixSourceFilterAllowlist {
    pub schema: String,
    pub excluded_prefixes: Vec<String>,
    pub allowed_paths: Vec<String>,
    pub allowlist_blake3: String,
    pub nix_expression_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct EvidenceSizeBudgetReport {
    pub enabled: bool,
    pub passed: bool,
    pub enforcement: String,
    pub total_archive_bytes: u64,
    pub total_archive_files: usize,
    pub max_archive_bytes: u64,
    pub max_file_bytes: u64,
    pub max_archive_files: usize,
    pub oversized_files: Vec<ArchiveEvidenceFileEntry>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
    pub nix_source_filter: NixSourceFilterAllowlist,
}

pub fn capability_payload_budget_policy(
    value: &serde_json::Value,
) -> Result<CapabilityPayloadBudgetPolicy, super::PolicyError> {
    let Some(section) = value.get(CAPABILITY_PAYLOAD_BUDGET_FIELD) else {
        return Ok(CapabilityPayloadBudgetPolicy::default());
    };
    if section.is_null() {
        return Ok(CapabilityPayloadBudgetPolicy::default());
    }
    let Some(object) = section.as_object() else {
        return Err(super::PolicyError::InvalidField(
            CAPABILITY_PAYLOAD_BUDGET_FIELD,
        ));
    };
    let enabled = optional_bool_field(object, "enabled", "capability_payload_budget.enabled")?
        .unwrap_or(false);
    let max_cross_repo_targets = optional_usize_field(
        object,
        "max_cross_repo_targets",
        "capability_payload_budget.max_cross_repo_targets",
    )?
    .unwrap_or(DEFAULT_MAX_CROSS_REPO_TARGETS);
    let enforcement = optional_enforcement_field(
        object,
        "enforcement",
        "capability_payload_budget.enforcement",
    )?
    .unwrap_or_else(|| ENFORCEMENT_ERROR.to_string());
    Ok(CapabilityPayloadBudgetPolicy {
        enabled,
        max_cross_repo_targets,
        enforcement,
    })
}

pub fn evidence_size_budget_policy(
    value: &serde_json::Value,
) -> Result<EvidenceSizeBudgetPolicy, super::PolicyError> {
    let Some(section) = value.get(EVIDENCE_SIZE_BUDGET_FIELD) else {
        return Ok(EvidenceSizeBudgetPolicy::default());
    };
    if section.is_null() {
        return Ok(EvidenceSizeBudgetPolicy::default());
    }
    let Some(object) = section.as_object() else {
        return Err(super::PolicyError::InvalidField(EVIDENCE_SIZE_BUDGET_FIELD));
    };
    let enabled =
        optional_bool_field(object, "enabled", "evidence_size_budget.enabled")?.unwrap_or(false);
    let max_archive_bytes = optional_u64_field(
        object,
        "max_archive_bytes",
        "evidence_size_budget.max_archive_bytes",
    )?
    .unwrap_or(DEFAULT_MAX_ARCHIVE_BYTES);
    let max_file_bytes = optional_u64_field(
        object,
        "max_file_bytes",
        "evidence_size_budget.max_file_bytes",
    )?
    .unwrap_or(DEFAULT_MAX_FILE_BYTES);
    let max_archive_files = optional_usize_field(
        object,
        "max_archive_files",
        "evidence_size_budget.max_archive_files",
    )?
    .unwrap_or(DEFAULT_MAX_ARCHIVE_FILES);
    let enforcement =
        optional_enforcement_field(object, "enforcement", "evidence_size_budget.enforcement")?
            .unwrap_or_else(|| ENFORCEMENT_ERROR.to_string());
    let nix_source_filter_allowlist = optional_string_array_field(
        object,
        "nix_source_filter_allowlist",
        "evidence_size_budget.nix_source_filter_allowlist",
    )?
    .unwrap_or_else(default_nix_allowlist);

    Ok(EvidenceSizeBudgetPolicy {
        enabled,
        max_archive_bytes,
        max_file_bytes,
        max_archive_files,
        enforcement,
        nix_source_filter_allowlist,
    })
}

#[must_use]
pub fn extract_capability_payload_change_input(
    change: &crate::verified::repo::ChangeStatus,
    proposal_markdown: Option<&str>,
    design_markdown: Option<&str>,
    metadata_raw: Option<&serde_json::Value>,
) -> CapabilityPayloadChangeInput {
    let mut targets = BTreeSet::new();
    for dep in &change.metadata.cross_repo_dependencies {
        let trimmed = dep.repo.trim();
        if !trimmed.is_empty() {
            targets.insert(trimmed.to_string());
        }
    }
    if let Some(raw_targets) = metadata_raw
        .and_then(|value| value.get("cross_repo_targets"))
        .and_then(serde_json::Value::as_array)
    {
        for entry in raw_targets {
            if let Some(repo) = entry.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                targets.insert(repo.to_string());
            }
        }
    }

    let adds_plumbing_schema = metadata_raw.is_some_and(|value| {
        value
            .get("adds_cross_repo_plumbing")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
            || value
                .get("cross_repo_receipt_schema")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            || value
                .get("adds_plumbing_schema")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            || value
                .get("receipt_schemas")
                .and_then(serde_json::Value::as_array)
                .is_some_and(|items| !items.is_empty())
    });

    let capability_payload = metadata_raw
        .and_then(|value| value.get("capability_payload"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            proposal_markdown
                .and_then(|md| extract_markdown_section(md, "Capability Payload"))
                .or_else(|| {
                    design_markdown
                        .and_then(|md| extract_markdown_section(md, "Capability Payload"))
                })
        });

    let scope_justification = metadata_raw
        .and_then(|value| value.get("scope_justification"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .or_else(|| {
            proposal_markdown
                .and_then(|md| extract_markdown_section(md, "Scope Justification"))
                .or_else(|| {
                    design_markdown
                        .and_then(|md| extract_markdown_section(md, "Scope Justification"))
                })
        });

    CapabilityPayloadChangeInput {
        change_name: change.name.clone(),
        cross_repo_targets: targets.into_iter().collect(),
        adds_plumbing_schema,
        capability_payload,
        scope_justification,
    }
}

#[must_use]
pub fn evaluate_capability_payload_budget(
    policy: &CapabilityPayloadBudgetPolicy,
    inputs: &[CapabilityPayloadChangeInput],
) -> CapabilityPayloadBudgetReport {
    let mut results = Vec::with_capacity(inputs.len());
    let mut all_warnings = Vec::new();
    let mut all_errors = Vec::new();
    let mut triggered_changes = 0usize;
    let mut bypassed_single_repo_changes = 0usize;
    let mut passed = true;

    for input in inputs {
        let mut sorted_targets = input.cross_repo_targets.clone();
        sorted_targets.sort();
        sorted_targets.dedup();
        let target_count = sorted_targets.len();
        let has_payload = input
            .capability_payload
            .as_deref()
            .is_some_and(is_concrete_text);
        let has_justification = input
            .scope_justification
            .as_deref()
            .is_some_and(is_concrete_text);

        if !policy.enabled {
            bypassed_single_repo_changes +=
                usize::from(target_count <= 1 && !input.adds_plumbing_schema);
            results.push(CapabilityPayloadBudgetCheckResult {
                change_name: input.change_name.clone(),
                triggered: false,
                passed: true,
                enforcement: ENFORCEMENT_DISABLED.to_string(),
                cross_repo_target_count: target_count,
                cross_repo_targets: sorted_targets,
                adds_plumbing_schema: input.adds_plumbing_schema,
                has_capability_payload: has_payload,
                has_scope_justification: has_justification,
                warnings: Vec::new(),
                errors: Vec::new(),
                non_claims: vec![CAPABILITY_PAYLOAD_NON_CLAIM.to_string()],
            });
            continue;
        }

        let triggered = target_count >= 2 || input.adds_plumbing_schema;
        if !triggered {
            bypassed_single_repo_changes += 1;
            results.push(CapabilityPayloadBudgetCheckResult {
                change_name: input.change_name.clone(),
                triggered: false,
                passed: true,
                enforcement: policy.enforcement.clone(),
                cross_repo_target_count: target_count,
                cross_repo_targets: sorted_targets,
                adds_plumbing_schema: input.adds_plumbing_schema,
                has_capability_payload: has_payload,
                has_scope_justification: has_justification,
                warnings: Vec::new(),
                errors: Vec::new(),
                non_claims: vec![CAPABILITY_PAYLOAD_NON_CLAIM.to_string()],
            });
            continue;
        }

        triggered_changes += 1;
        let mut diagnostics = Vec::new();
        if !has_payload {
            diagnostics.push(format!(
                "{}: capability_payload_budget.missing_capability_payload: change declares {} cross-repo target(s) (adds_plumbing_schema={}) without a concrete Capability Payload naming an unblocked downstream workload or measured defect",
                input.change_name, target_count, input.adds_plumbing_schema
            ));
        }
        if target_count > policy.max_cross_repo_targets && !has_justification {
            diagnostics.push(format!(
                "{}: capability_payload_budget.max_cross_repo_targets_exceeded: declared {} cross-repo targets exceeds max_cross_repo_targets={} without an explicit Scope Justification",
                input.change_name, target_count, policy.max_cross_repo_targets
            ));
        }

        let (warnings, errors, item_passed) = if diagnostics.is_empty() {
            (Vec::new(), Vec::new(), true)
        } else if policy.enforcement == ENFORCEMENT_WARN {
            (diagnostics.clone(), Vec::new(), true)
        } else {
            passed = false;
            (Vec::new(), diagnostics.clone(), false)
        };
        all_warnings.extend(warnings.iter().cloned());
        all_errors.extend(errors.iter().cloned());

        results.push(CapabilityPayloadBudgetCheckResult {
            change_name: input.change_name.clone(),
            triggered: true,
            passed: item_passed,
            enforcement: policy.enforcement.clone(),
            cross_repo_target_count: target_count,
            cross_repo_targets: sorted_targets,
            adds_plumbing_schema: input.adds_plumbing_schema,
            has_capability_payload: has_payload,
            has_scope_justification: has_justification,
            warnings,
            errors,
            non_claims: vec![CAPABILITY_PAYLOAD_NON_CLAIM.to_string()],
        });
    }

    CapabilityPayloadBudgetReport {
        enabled: policy.enabled,
        max_cross_repo_targets: policy.max_cross_repo_targets,
        enforcement: if policy.enabled {
            policy.enforcement.clone()
        } else {
            ENFORCEMENT_DISABLED.to_string()
        },
        passed,
        changes_checked: inputs.len(),
        triggered_changes,
        bypassed_single_repo_changes,
        results,
        warnings: all_warnings,
        errors: all_errors,
        non_claims: vec![CAPABILITY_PAYLOAD_NON_CLAIM.to_string()],
    }
}

#[must_use]
pub fn nix_source_filter_allowlist(policy: &EvidenceSizeBudgetPolicy) -> NixSourceFilterAllowlist {
    let excluded_prefixes = vec![".cairn/archive".to_string()];
    let mut allowed = policy
        .nix_source_filter_allowlist
        .iter()
        .map(|item| item.trim().trim_start_matches("./").to_string())
        .filter(|item| !item.is_empty() && !item.starts_with(".cairn/archive"))
        .collect::<Vec<_>>();
    allowed.sort();
    allowed.dedup();

    let payload = serde_json::json!({
        "schema": NIX_SOURCE_FILTER_SCHEMA_V1,
        "excluded_prefixes": excluded_prefixes,
        "allowed_paths": allowed,
    });
    let allowlist_blake3 = canonical_json_hash(&payload);
    let nix_paths = allowed
        .iter()
        .map(|entry| format!("\"{entry}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let nix_expression_hint = format!(
        "lib.cleanSourceWith {{ src = ./.; filter = path: _type: let rel = lib.removePrefix (toString ./. + \"/\") (toString path); in !(lib.hasPrefix \".cairn/archive\" rel) && (lib.any (prefix: rel == prefix || lib.hasPrefix (prefix + \"/\") rel || lib.hasPrefix (rel + \"/\") prefix) [ {nix_paths} ]); }}"
    );

    NixSourceFilterAllowlist {
        schema: NIX_SOURCE_FILTER_SCHEMA_V1.to_string(),
        excluded_prefixes,
        allowed_paths: allowed,
        allowlist_blake3,
        nix_expression_hint,
    }
}

#[must_use]
pub fn evaluate_evidence_size_budget(
    policy: &EvidenceSizeBudgetPolicy,
    entries: &[ArchiveEvidenceFileEntry],
) -> EvidenceSizeBudgetReport {
    let mut total_archive_bytes: u64 = 0;
    let mut oversized_files = Vec::new();
    for entry in entries {
        total_archive_bytes = total_archive_bytes.saturating_add(entry.byte_size);
        if entry.byte_size > policy.max_file_bytes {
            oversized_files.push(entry.clone());
        }
    }
    oversized_files.sort_by(|left, right| {
        left.relative_path
            .cmp(&right.relative_path)
            .then_with(|| left.byte_size.cmp(&right.byte_size))
    });
    let total_archive_files = entries.len();
    let nix_source_filter = nix_source_filter_allowlist(policy);

    if !policy.enabled {
        return EvidenceSizeBudgetReport {
            enabled: false,
            passed: true,
            enforcement: ENFORCEMENT_DISABLED.to_string(),
            total_archive_bytes,
            total_archive_files,
            max_archive_bytes: policy.max_archive_bytes,
            max_file_bytes: policy.max_file_bytes,
            max_archive_files: policy.max_archive_files,
            oversized_files,
            warnings: Vec::new(),
            errors: Vec::new(),
            nix_source_filter,
        };
    }

    let mut diagnostics = Vec::new();
    if total_archive_bytes > policy.max_archive_bytes {
        diagnostics.push(format!(
            "evidence_size_budget.max_archive_bytes_exceeded: archive total {} bytes exceeds max_archive_bytes={}; apply nix_source_filter or compact archive",
            total_archive_bytes, policy.max_archive_bytes
        ));
    }
    if total_archive_files > policy.max_archive_files {
        diagnostics.push(format!(
            "evidence_size_budget.max_archive_files_exceeded: archive file count {} exceeds max_archive_files={}",
            total_archive_files, policy.max_archive_files
        ));
    }
    if !oversized_files.is_empty() {
        let sample = oversized_files
            .iter()
            .take(5)
            .map(|entry| format!("{} ({} bytes)", entry.relative_path, entry.byte_size))
            .collect::<Vec<_>>()
            .join(", ");
        diagnostics.push(format!(
            "evidence_size_budget.max_file_bytes_exceeded: {} archive file(s) exceed max_file_bytes={}: {sample}",
            oversized_files.len(),
            policy.max_file_bytes
        ));
    }

    let (warnings, errors, passed) = if diagnostics.is_empty() {
        (Vec::new(), Vec::new(), true)
    } else if policy.enforcement == ENFORCEMENT_WARN {
        (diagnostics, Vec::new(), true)
    } else {
        (Vec::new(), diagnostics, false)
    };

    EvidenceSizeBudgetReport {
        enabled: true,
        passed,
        enforcement: policy.enforcement.clone(),
        total_archive_bytes,
        total_archive_files,
        max_archive_bytes: policy.max_archive_bytes,
        max_file_bytes: policy.max_file_bytes,
        max_archive_files: policy.max_archive_files,
        oversized_files,
        warnings,
        errors,
        nix_source_filter,
    }
}

fn default_nix_allowlist() -> Vec<String> {
    DEFAULT_NIX_SOURCE_FILTER_ALLOWLIST
        .iter()
        .map(|item| (*item).to_string())
        .collect()
}

fn optional_bool_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &'static str,
) -> Result<Option<bool>, super::PolicyError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_bool()
            .map(Some)
            .ok_or(super::PolicyError::InvalidField(path)),
    }
}

fn optional_u64_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &'static str,
) -> Result<Option<u64>, super::PolicyError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .map(Some)
            .ok_or(super::PolicyError::InvalidField(path)),
    }
}

fn optional_usize_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &'static str,
) -> Result<Option<usize>, super::PolicyError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|raw| usize::try_from(raw).ok())
            .map(Some)
            .ok_or(super::PolicyError::InvalidField(path)),
    }
}

fn optional_enforcement_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &'static str,
) -> Result<Option<String>, super::PolicyError> {
    match object.get(key) {
        None => Ok(None),
        Some(value) => {
            let text = value
                .as_str()
                .ok_or(super::PolicyError::InvalidField(path))?;
            if text != ENFORCEMENT_ERROR && text != ENFORCEMENT_WARN {
                return Err(super::PolicyError::InvalidField(path));
            }
            Ok(Some(text.to_string()))
        }
    }
}

fn optional_string_array_field(
    object: &serde_json::Map<String, serde_json::Value>,
    key: &str,
    path: &'static str,
) -> Result<Option<Vec<String>>, super::PolicyError> {
    let Some(value) = object.get(key) else {
        return Ok(None);
    };
    let Some(items) = value.as_array() else {
        return Err(super::PolicyError::InvalidField(path));
    };
    let mut parsed = Vec::with_capacity(items.len());
    for item in items {
        let Some(text) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
            return Err(super::PolicyError::InvalidField(path));
        };
        parsed.push(text.to_string());
    }
    Ok(Some(parsed))
}

fn extract_markdown_section(markdown: &str, heading: &str) -> Option<String> {
    let mut in_section = false;
    let mut section_level = 0usize;
    let mut lines = Vec::new();
    for line in markdown.lines() {
        let trimmed = line.trim();
        if let Some((level, title)) = parse_markdown_heading(trimmed) {
            if in_section && level <= section_level {
                break;
            }
            if title.eq_ignore_ascii_case(heading) {
                in_section = true;
                section_level = level;
                continue;
            }
        } else if in_section {
            lines.push(line);
        }
    }
    let body = lines.join("\n").trim().to_string();
    (!body.is_empty()).then_some(body)
}

fn parse_markdown_heading(trimmed: &str) -> Option<(usize, &str)> {
    let hashes = trimmed.bytes().take_while(|byte| *byte == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed[hashes..].trim();
    if rest.is_empty() {
        return None;
    }
    Some((hashes, rest))
}

fn is_concrete_text(text: &str) -> bool {
    let normalized = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    let non_ws_chars = text.chars().filter(|ch| !ch.is_whitespace()).count();
    if non_ws_chars < MIN_CONCRETE_TEXT_CHARS {
        return false;
    }
    !PLACEHOLDER_PAYLOADS
        .iter()
        .any(|token| normalized == *token)
}
