pub const POLICY_SCHEMA_METADATA_FIELD: &str = "policy_schema_compatibility";
pub const CURRENT_CAIRN_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CURRENT_POLICY_SCHEMA_VERSION: &str = "cairn.policy-schema.v1";
pub const CURRENT_POLICY_FIELD_SET_DIGEST_MATERIAL: &str = concat!(
    "agent_completion_policy\n",
    "agent_guidance_policy\n",
    "authenticated_evidence_policy\n",
    "cross_repo_dependency_policy\n",
    "developer_loop_policy\n",
    "document_collaboration_policy\n",
    "generated_agent_workflow_policy\n",
    "global_registry_policy\n",
    "lifecycle_store_policy\n",
    "machine_contract_policy\n",
    "nominal_identity_policy\n",
    "policy_schema_compatibility\n",
    "runtime_evidence_policy\n",
    "steel_orchestration_policy\n",
    "traceability_policy\n",
    "workflow_profile_policy\n",
);
pub const CURRENT_POLICY_FIELD_SET_DIGEST: &str =
    "9f44153637df26127588d81e70bb2095f07f64c4e7d5c009608f6c70b6ca961a";
pub const DEFAULT_POLICY_REFRESH_COMMAND: &str =
    "nix run path:$CAIRN_SOURCE#cairn -- policy export --output cairn-policy/generated/cairn-policy.json";
pub const DEFAULT_CAIRN_UPGRADE_COMMAND: &str =
    "nix run path:$CAIRN_SOURCE#cairn -- --version && nix run path:$CAIRN_SOURCE#cairn -- policy export --check";
pub const FIELD_MIN_CAIRN_VERSION: &str = "min_cairn_version";

const FIELD_SCHEMA_VERSION: &str = "schema_version";
const FIELD_PRODUCER: &str = "producer";
const FIELD_FIELD_SET_DIGEST: &str = "field_set_digest";
const FIELD_REFRESH_COMMAND: &str = "refresh_command";
const COMPAT_CURRENT: &str = "current";
const COMPAT_COMPATIBLE_WITH_UNKNOWN: &str = "compatible-with-unknown-fields";
const COMPAT_COMPATIBLE_WITH_WARNING: &str = "compatible-with-warning";
const COMPAT_REFRESH_REQUIRED: &str = "refresh-required";
const COMPAT_SCHEMA_SKEW: &str = "schema-skew";
const COMPAT_MALFORMED: &str = "malformed";
const COMPAT_UNSUPPORTED: &str = "unsupported";
const DIAGNOSTIC_MISSING_METADATA: &str = "policy-metadata-missing";
const DIAGNOSTIC_MALFORMED_METADATA: &str = "policy-metadata-malformed";
const DIAGNOSTIC_UNSUPPORTED_SCHEMA: &str = "policy-schema-unsupported";
const DIAGNOSTIC_STALE_FIELD_SET: &str = "policy-refresh-required";
const DIAGNOSTIC_UNKNOWN_FIELDS: &str = "policy-unknown-fields";
const DIAGNOSTIC_FIELD_SET_SKEW: &str = "policy-field-set-skew";
const DIAGNOSTIC_SCHEMA_SKEW: &str = "policy-schema-skew";
const DIAGNOSTIC_VALIDATION_FAILED: &str = "policy-validation-failed";

const REQUIRED_METADATA_FIELDS: &[&str] = &[
    FIELD_SCHEMA_VERSION,
    FIELD_PRODUCER,
    FIELD_FIELD_SET_DIGEST,
    FIELD_REFRESH_COMMAND,
];

const REFRESH_REQUIRED_FIELDS: &[&str] = &[
    "agent_completion_policy",
    "agent_guidance_policy",
    "developer_loop_policy",
    "document_collaboration_policy",
    "generated_agent_workflow_policy",
    "authenticated_evidence_policy",
    "cross_repo_dependency_policy",
    "global_registry_policy",
    "lifecycle_store_policy",
    "machine_contract_policy",
    "nominal_identity_policy",
    "policy_schema_compatibility",
    "runtime_evidence_policy",
    "steel_orchestration_policy",
    "traceability_policy",
    "workflow_profile_policy",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySchemaCompatibilityMetadata {
    pub schema_version: String,
    pub producer: String,
    pub field_set_digest: String,
    pub refresh_command: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicySchemaCompatibilityReport {
    pub status: String,
    pub diagnostic_code: Option<String>,
    pub missing_field: Option<String>,
    pub schema_version: Option<String>,
    pub field_set_digest: Option<String>,
    pub refresh_command: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PolicyCompatibilityReport {
    pub compatible: bool,
    pub status: String,
    pub diagnostic_code: Option<String>,
    pub cli_version: String,
    pub expected_schema_version: String,
    pub policy_schema_version: Option<String>,
    pub min_cairn_version: Option<String>,
    pub version_skew_detected: bool,
    pub expected_field_set_digest: String,
    pub policy_field_set_digest: Option<String>,
    pub field_set_digest_mismatch: bool,
    pub unknown_top_level_fields: Vec<String>,
    pub missing_fields: Vec<String>,
    pub parse_error: Option<String>,
    pub refresh_command: String,
    pub upgrade_command: Option<String>,
    pub diagnostics: Vec<String>,
}

#[must_use]
pub fn default_policy_schema_metadata() -> PolicySchemaCompatibilityMetadata {
    // r[impl cairn.policy_schema_compatibility.metadata]
    PolicySchemaCompatibilityMetadata {
        schema_version: CURRENT_POLICY_SCHEMA_VERSION.to_string(),
        producer: "cairn policy export".to_string(),
        field_set_digest: CURRENT_POLICY_FIELD_SET_DIGEST.to_string(),
        refresh_command: DEFAULT_POLICY_REFRESH_COMMAND.to_string(),
    }
}

pub fn policy_schema_metadata(
    value: &serde_json::Value,
) -> Result<Option<PolicySchemaCompatibilityMetadata>, super::PolicyError> {
    if let Some(min_version) = extract_min_cairn_version(value)? {
        if !cli_satisfies_min_cairn_version(CURRENT_CAIRN_VERSION, &min_version).unwrap_or(false) {
            return Err(super::PolicyError::UnsupportedPolicySchema {
                found: format!("min_cairn_version:{min_version}"),
                expected: CURRENT_CAIRN_VERSION,
            });
        }
    }
    let Some(metadata) = value.get(POLICY_SCHEMA_METADATA_FIELD) else {
        return Ok(None);
    };
    let schema_version = metadata_string_field(metadata, FIELD_SCHEMA_VERSION)?;
    let producer = metadata_string_field(metadata, FIELD_PRODUCER)?;
    let field_set_digest = metadata_string_field(metadata, FIELD_FIELD_SET_DIGEST)?;
    if !is_blake3_hex(&field_set_digest) {
        return Err(super::PolicyError::InvalidField(
            "policy_schema_compatibility.field_set_digest",
        ));
    }
    let refresh_command = metadata_string_field(metadata, FIELD_REFRESH_COMMAND)?;
    if schema_version != CURRENT_POLICY_SCHEMA_VERSION {
        return Err(super::PolicyError::UnsupportedPolicySchema {
            found: schema_version,
            expected: CURRENT_POLICY_SCHEMA_VERSION,
        });
    }
    Ok(Some(PolicySchemaCompatibilityMetadata {
        schema_version,
        producer,
        field_set_digest,
        refresh_command,
    }))
}

pub fn extract_min_cairn_version(
    value: &serde_json::Value,
) -> Result<Option<String>, super::PolicyError> {
    if let Some(raw) = value
        .get(POLICY_SCHEMA_METADATA_FIELD)
        .and_then(|meta| meta.get(FIELD_MIN_CAIRN_VERSION))
    {
        let text = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(super::PolicyError::InvalidField(
                "policy_schema_compatibility.min_cairn_version",
            ))?;
        if parse_semver_triple(text).is_none() {
            return Err(super::PolicyError::InvalidField(
                "policy_schema_compatibility.min_cairn_version",
            ));
        }
        return Ok(Some(text.to_string()));
    }
    if let Some(raw) = value.get(FIELD_MIN_CAIRN_VERSION) {
        let text = raw
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(super::PolicyError::InvalidField(FIELD_MIN_CAIRN_VERSION))?;
        if parse_semver_triple(text).is_none() {
            return Err(super::PolicyError::InvalidField(FIELD_MIN_CAIRN_VERSION));
        }
        return Ok(Some(text.to_string()));
    }
    Ok(None)
}

#[must_use]
pub fn cli_satisfies_min_cairn_version(cli_version: &str, min_version: &str) -> Option<bool> {
    let cli = parse_semver_triple(cli_version)?;
    let min = parse_semver_triple(min_version)?;
    Some(cli >= min)
}

fn parse_semver_triple(version: &str) -> Option<(u64, u64, u64)> {
    let trimmed = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let core = trimmed.split(['-', '+']).next()?.trim();
    if core.is_empty() {
        return None;
    }
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u64>().ok()?;
    let minor = parts.next()?.parse::<u64>().ok()?;
    let patch = match parts.next() {
        Some(part) => part.parse::<u64>().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

#[must_use]
pub fn evaluate_policy_compatibility(
    value: &serde_json::Value,
    cli_version: &str,
) -> PolicyCompatibilityReport {
    let parse_error = super::validate_policy_json(value.clone()).err();
    inspect_policy_compatibility(value, cli_version, parse_error.as_ref())
}

#[must_use]
pub fn inspect_policy_compatibility(
    value: &serde_json::Value,
    cli_version: &str,
    parse_error: Option<&super::PolicyError>,
) -> PolicyCompatibilityReport {
    let unknown_top_level_fields = super::slices::unknown_policy_top_level_fields(value);
    let refresh_command = refresh_command_from_value(value);
    let policy_schema_version = value
        .get(POLICY_SCHEMA_METADATA_FIELD)
        .and_then(|meta| meta.get(FIELD_SCHEMA_VERSION))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let policy_field_set_digest = value
        .get(POLICY_SCHEMA_METADATA_FIELD)
        .and_then(|meta| meta.get(FIELD_FIELD_SET_DIGEST))
        .and_then(serde_json::Value::as_str)
        .map(str::to_string);
    let min_cairn_version_res = extract_min_cairn_version(value);
    let min_cairn_version = min_cairn_version_res.as_ref().ok().cloned().flatten();

    let field_set_digest_mismatch = policy_field_set_digest
        .as_deref()
        .is_some_and(|digest| is_blake3_hex(digest) && digest != CURRENT_POLICY_FIELD_SET_DIGEST);
    let schema_version_mismatch = policy_schema_version
        .as_deref()
        .is_some_and(|ver| ver != CURRENT_POLICY_SCHEMA_VERSION);
    let min_version_skew = min_cairn_version
        .as_deref()
        .and_then(|min_ver| cli_satisfies_min_cairn_version(cli_version, min_ver))
        .is_some_and(|ok| !ok);
    let version_skew_detected = schema_version_mismatch || min_version_skew;

    let mut diagnostics = Vec::new();
    let mut missing_fields = Vec::new();
    let mut upgrade_command = None;

    if !unknown_top_level_fields.is_empty() {
        diagnostics.push(format!(
            "unrecognized top-level policy field(s): [{}] (cli_version={}, policy_schema_version={}); known fields are strictly validated; upgrade cairn (`{}`) or refresh policy (`{}`)",
            unknown_top_level_fields.join(", "),
            cli_version,
            policy_schema_version
                .as_deref()
                .unwrap_or("<missing>"),
            DEFAULT_CAIRN_UPGRADE_COMMAND,
            refresh_command,
        ));
    }

    if field_set_digest_mismatch {
        diagnostics.push(format!(
            "policy field_set_digest mismatch: policy has {}, current CLI ({}) expects {} (policy_schema_version={}); refresh policy with `{}` or upgrade cairn (`{}`)",
            policy_field_set_digest.as_deref().unwrap_or("<missing>"),
            cli_version,
            CURRENT_POLICY_FIELD_SET_DIGEST,
            policy_schema_version
                .as_deref()
                .unwrap_or("<missing>"),
            refresh_command,
            DEFAULT_CAIRN_UPGRADE_COMMAND,
        ));
    }

    if min_version_skew {
        let min_ver = min_cairn_version.as_deref().unwrap_or("<unknown>");
        upgrade_command = Some(DEFAULT_CAIRN_UPGRADE_COMMAND.to_string());
        diagnostics.push(format!(
            "CLI version skew: cairn CLI {} is older than policy min_cairn_version {} (policy_schema_version={}); upgrade cairn (`{}`)",
            cli_version,
            min_ver,
            policy_schema_version
                .as_deref()
                .unwrap_or("<missing>"),
            DEFAULT_CAIRN_UPGRADE_COMMAND,
        ));
    }

    if schema_version_mismatch {
        upgrade_command = Some(DEFAULT_CAIRN_UPGRADE_COMMAND.to_string());
        diagnostics.push(format!(
            "policy schema version skew: policy declares schema_version={}, while cairn CLI {} expects {} (unknown_fields=[{}]); upgrade cairn (`{}`) or regenerate policy (`{}`)",
            policy_schema_version
                .as_deref()
                .unwrap_or("<unknown>"),
            cli_version,
            CURRENT_POLICY_SCHEMA_VERSION,
            unknown_top_level_fields.join(", "),
            DEFAULT_CAIRN_UPGRADE_COMMAND,
            refresh_command,
        ));
    }

    if let Err(err) = &min_cairn_version_res {
        diagnostics.push(format!(
            "malformed min_cairn_version: {err} (cli_version={cli_version}); refresh policy (`{refresh_command}`)"
        ));
    }

    let legacy_report = classify_policy_schema_compatibility(value, parse_error);
    if let Some(missing) = &legacy_report.missing_field {
        missing_fields.push(missing.clone());
    }
    if let Some(super::PolicyError::MissingField(field)) = parse_error {
        if !missing_fields.iter().any(|existing| existing == field) {
            missing_fields.push((*field).to_string());
        }
    }

    let (compatible, status, diagnostic_code) = if let Some(err) = parse_error {
        match err {
            super::PolicyError::UnsupportedPolicySchema { .. } => {
                upgrade_command = Some(DEFAULT_CAIRN_UPGRADE_COMMAND.to_string());
                (
                    false,
                    COMPAT_SCHEMA_SKEW.to_string(),
                    Some(DIAGNOSTIC_SCHEMA_SKEW.to_string()),
                )
            }
            super::PolicyError::MissingField(field)
                if refresh_required_field(field) || *field == POLICY_SCHEMA_METADATA_FIELD =>
            {
                diagnostics.push(format!(
                    "policy missing required field `{field}` (cli_version={cli_version}, policy_schema_version={}); run `{refresh_command}`",
                    policy_schema_version.as_deref().unwrap_or("<missing>"),
                ));
                (
                    false,
                    COMPAT_REFRESH_REQUIRED.to_string(),
                    Some(DIAGNOSTIC_STALE_FIELD_SET.to_string()),
                )
            }
            _ => {
                diagnostics.push(format!(
                    "policy validation failed: {err} (cli_version={cli_version}, policy_schema_version={}); fix the malformed field or run `{refresh_command}`",
                    policy_schema_version.as_deref().unwrap_or("<missing>"),
                ));
                (
                    false,
                    COMPAT_MALFORMED.to_string(),
                    Some(DIAGNOSTIC_VALIDATION_FAILED.to_string()),
                )
            }
        }
    } else if version_skew_detected {
        upgrade_command = Some(DEFAULT_CAIRN_UPGRADE_COMMAND.to_string());
        (
            false,
            COMPAT_SCHEMA_SKEW.to_string(),
            Some(DIAGNOSTIC_SCHEMA_SKEW.to_string()),
        )
    } else if min_cairn_version_res.is_err() {
        (
            false,
            COMPAT_MALFORMED.to_string(),
            Some(DIAGNOSTIC_MALFORMED_METADATA.to_string()),
        )
    } else if policy_schema_version.is_none() {
        diagnostics.push(format!(
            "policy missing `{POLICY_SCHEMA_METADATA_FIELD}` metadata (cli_version={cli_version}); run `{refresh_command}`"
        ));
        (
            true,
            COMPAT_COMPATIBLE_WITH_WARNING.to_string(),
            Some(DIAGNOSTIC_MISSING_METADATA.to_string()),
        )
    } else if field_set_digest_mismatch {
        (
            true,
            COMPAT_COMPATIBLE_WITH_WARNING.to_string(),
            Some(DIAGNOSTIC_FIELD_SET_SKEW.to_string()),
        )
    } else if !unknown_top_level_fields.is_empty() {
        (
            true,
            COMPAT_COMPATIBLE_WITH_UNKNOWN.to_string(),
            Some(DIAGNOSTIC_UNKNOWN_FIELDS.to_string()),
        )
    } else {
        (true, COMPAT_CURRENT.to_string(), None)
    };

    PolicyCompatibilityReport {
        compatible,
        status,
        diagnostic_code,
        cli_version: cli_version.to_string(),
        expected_schema_version: CURRENT_POLICY_SCHEMA_VERSION.to_string(),
        policy_schema_version,
        min_cairn_version,
        version_skew_detected,
        expected_field_set_digest: CURRENT_POLICY_FIELD_SET_DIGEST.to_string(),
        policy_field_set_digest,
        field_set_digest_mismatch,
        unknown_top_level_fields,
        missing_fields,
        parse_error: parse_error.map(ToString::to_string),
        refresh_command,
        upgrade_command,
        diagnostics,
    }
}

#[must_use]
pub fn classify_policy_schema_compatibility(
    value: &serde_json::Value,
    parse_error: Option<&super::PolicyError>,
) -> PolicySchemaCompatibilityReport {
    if let Some(error) = parse_error {
        return classify_policy_schema_parse_error(value, error);
    }
    match policy_schema_metadata(value) {
        Ok(Some(metadata)) => current_report(metadata),
        Ok(None) => missing_metadata_report(),
        Err(super::PolicyError::UnsupportedPolicySchema { found, .. }) => {
            unsupported_schema_report(found)
        }
        Err(_) => malformed_metadata_report(),
    }
}

#[must_use]
pub fn policy_schema_compatibility_diagnostic(
    value: &serde_json::Value,
    parse_error: &super::PolicyError,
) -> Option<String> {
    let report = classify_policy_schema_compatibility(value, Some(parse_error));
    if report.status == COMPAT_REFRESH_REQUIRED {
        let field = report
            .missing_field
            .unwrap_or_else(|| "<unknown>".to_string());
        let refresh_command = report
            .refresh_command
            .unwrap_or_else(|| DEFAULT_POLICY_REFRESH_COMMAND.to_string());
        return Some(format!(
            "{parse_error}; diagnostic=policy-refresh-required; missing_field={field}; refresh_command={refresh_command}"
        ));
    }
    if matches!(
        parse_error,
        super::PolicyError::UnsupportedPolicySchema { .. }
    ) {
        let compat = inspect_policy_compatibility(value, CURRENT_CAIRN_VERSION, Some(parse_error));
        let unknown = if compat.unknown_top_level_fields.is_empty() {
            "none".to_string()
        } else {
            compat.unknown_top_level_fields.join(",")
        };
        return Some(format!(
            "{parse_error}; diagnostic=policy-schema-skew; cli_version={}; policy_schema_version={}; expected_schema_version={}; unknown_fields=[{unknown}]; refresh_command={}; upgrade_command={}",
            compat.cli_version,
            compat
                .policy_schema_version
                .as_deref()
                .unwrap_or("<unknown>"),
            compat.expected_schema_version,
            compat.refresh_command,
            compat
                .upgrade_command
                .as_deref()
                .unwrap_or(DEFAULT_CAIRN_UPGRADE_COMMAND),
        ));
    }
    None
}

fn classify_policy_schema_parse_error(
    value: &serde_json::Value,
    parse_error: &super::PolicyError,
) -> PolicySchemaCompatibilityReport {
    match parse_error {
        super::PolicyError::MissingField(field) if refresh_required_field(field) => {
            refresh_required_report((*field).to_string(), refresh_command_from_value(value))
        }
        super::PolicyError::UnsupportedPolicySchema { found, .. } => {
            unsupported_schema_report(found.clone())
        }
        _ => classify_policy_schema_compatibility(value, None),
    }
}

fn current_report(metadata: PolicySchemaCompatibilityMetadata) -> PolicySchemaCompatibilityReport {
    PolicySchemaCompatibilityReport {
        status: COMPAT_CURRENT.to_string(),
        diagnostic_code: None,
        missing_field: None,
        schema_version: Some(metadata.schema_version),
        field_set_digest: Some(metadata.field_set_digest),
        refresh_command: Some(metadata.refresh_command),
    }
}

fn missing_metadata_report() -> PolicySchemaCompatibilityReport {
    PolicySchemaCompatibilityReport {
        status: COMPAT_COMPATIBLE_WITH_WARNING.to_string(),
        diagnostic_code: Some(DIAGNOSTIC_MISSING_METADATA.to_string()),
        missing_field: Some(POLICY_SCHEMA_METADATA_FIELD.to_string()),
        schema_version: None,
        field_set_digest: None,
        refresh_command: Some(DEFAULT_POLICY_REFRESH_COMMAND.to_string()),
    }
}

fn malformed_metadata_report() -> PolicySchemaCompatibilityReport {
    PolicySchemaCompatibilityReport {
        status: COMPAT_UNSUPPORTED.to_string(),
        diagnostic_code: Some(DIAGNOSTIC_MALFORMED_METADATA.to_string()),
        missing_field: None,
        schema_version: None,
        field_set_digest: None,
        refresh_command: Some(DEFAULT_POLICY_REFRESH_COMMAND.to_string()),
    }
}

fn unsupported_schema_report(found: String) -> PolicySchemaCompatibilityReport {
    PolicySchemaCompatibilityReport {
        status: COMPAT_UNSUPPORTED.to_string(),
        diagnostic_code: Some(DIAGNOSTIC_UNSUPPORTED_SCHEMA.to_string()),
        missing_field: None,
        schema_version: Some(found),
        field_set_digest: None,
        refresh_command: Some(DEFAULT_POLICY_REFRESH_COMMAND.to_string()),
    }
}

fn refresh_required_report(
    missing_field: String,
    refresh_command: String,
) -> PolicySchemaCompatibilityReport {
    PolicySchemaCompatibilityReport {
        status: COMPAT_REFRESH_REQUIRED.to_string(),
        diagnostic_code: Some(DIAGNOSTIC_STALE_FIELD_SET.to_string()),
        missing_field: Some(missing_field),
        schema_version: None,
        field_set_digest: None,
        refresh_command: Some(refresh_command),
    }
}

fn metadata_string_field(
    value: &serde_json::Value,
    field: &'static str,
) -> Result<String, super::PolicyError> {
    value
        .get(field)
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .ok_or_else(|| metadata_field_error(field))
}

fn metadata_field_error(field: &'static str) -> super::PolicyError {
    for required in REQUIRED_METADATA_FIELDS {
        if *required == field {
            return super::PolicyError::MissingField(metadata_field_path(field));
        }
    }
    super::PolicyError::MissingField(POLICY_SCHEMA_METADATA_FIELD)
}

fn metadata_field_path(field: &'static str) -> &'static str {
    match field {
        FIELD_SCHEMA_VERSION => "policy_schema_compatibility.schema_version",
        FIELD_PRODUCER => "policy_schema_compatibility.producer",
        FIELD_FIELD_SET_DIGEST => "policy_schema_compatibility.field_set_digest",
        FIELD_REFRESH_COMMAND => "policy_schema_compatibility.refresh_command",
        _ => POLICY_SCHEMA_METADATA_FIELD,
    }
}

fn refresh_required_field(field: &str) -> bool {
    REFRESH_REQUIRED_FIELDS.contains(&field)
}

fn refresh_command_from_value(value: &serde_json::Value) -> String {
    value
        .get(POLICY_SCHEMA_METADATA_FIELD)
        .and_then(|metadata| metadata.get(FIELD_REFRESH_COMMAND))
        .and_then(serde_json::Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| DEFAULT_POLICY_REFRESH_COMMAND.to_string())
}

fn is_blake3_hex(value: &str) -> bool {
    content_identity_core::is_blake3_hex(value)
}

#[cfg(test)]
mod tests {
    use super::is_blake3_hex;

    #[test]
    fn blake3_hex_rejects_uppercase_digests() {
        assert!(is_blake3_hex(&"a".repeat(64)));
        assert!(!is_blake3_hex(&"A".repeat(64)));
    }
}
