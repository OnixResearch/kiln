pub(super) struct RequestCtx<'a> {
    pub(super) method: &'a str,
    pub(super) path: &'a str,
    pub(super) params: &'a std::collections::BTreeMap<&'a str, &'a str>,
    pub(super) body: &'a [u8],
    pub(super) principal: &'a crate::access::Principal,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ProjectRequest {
    pub(super) project_id: String,
    pub(super) request_id: String,
}

fn default_none() -> Option<String> {
    None
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReconcileRequest {
    #[serde(default = "default_none")]
    pub(super) request_id: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlRequest {
    pub(super) request_id: String,
    pub(super) attempt_id: kiln_core::types::AttemptId,
    pub(super) expected_revision: u64,
    pub(super) expected_sequence: u64,
    #[serde(deserialize_with = "deserialize_execution")]
    pub(super) execution: kiln_core::types::ExternalRef,
    pub(super) action: String,
}

/// Project JSON: monorepo `scope` (null when unscoped) and the BLAKE3
/// `repository_key` shared by projects on one canonical repository.
pub(crate) fn project_view(
    project: &crate::profile::ProjectProfile,
    should_include_pipeline: bool,
) -> Result<serde_json::Value, String> {
    let mut value = serde_json::json!({
        "id": project.id,
        "label": project.label,
        "repository": project.repository_path,
        "reference": project.reference,
        "scope": project.scope_view()?,
        "repository_key": project.repository_key(),
    });
    if let (true, Some(object)) = (should_include_pipeline, value.as_object_mut()) {
        object.insert(
            "pipeline_identity".into(),
            serde_json::json!(crate::engine::identity(&project.workflow)?),
        );
    }
    Ok(value)
}

pub(crate) fn deserialize_execution<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<kiln_core::types::ExternalRef, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fields {
        contract_version: u16,
        provider_namespace: kiln_core::types::BoundedText,
        native_kind: kiln_core::types::BoundedText,
        native_id: kiln_core::types::BoundedText,
    }
    let fields = <Fields as serde::Deserialize>::deserialize(deserializer)?;
    let value = kiln_core::types::ExternalRef {
        contract_version: fields.contract_version,
        provider_namespace: fields.provider_namespace,
        native_kind: fields.native_kind,
        native_id: fields.native_id,
    };
    if value.validate().is_err()
        || [
            &value.provider_namespace,
            &value.native_kind,
            &value.native_id,
        ]
        .iter()
        .any(|s| s.as_str().is_empty() || s.as_str().len() > kiln_core::types::DEFAULT_MAX_ID_BYTES)
    {
        return Err(serde::de::Error::custom(
            "invalid canonical execution reference",
        ));
    }
    Ok(value)
}
