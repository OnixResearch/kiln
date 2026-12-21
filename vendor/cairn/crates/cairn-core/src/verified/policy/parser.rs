use super::{
    agent_guidance, developer_loop,
    document_collaboration::document_collaboration_policy,
    fields::{exemption_marker_policy, receipt_schemas},
    function_address,
    generated_agent_workflow::generated_agent_workflow_policy,
    lifecycle_store::lifecycle_store_policy,
    machine, nominal_identity, runtime_evidence, stack_provenance,
    steel::steel_orchestration_policy,
    traceability::traceability_policy,
};

pub fn parse_policy_json(text: &str) -> Result<super::Policy, super::PolicyError> {
    let value: serde_json::Value =
        serde_json::from_str(text).map_err(|source| super::PolicyError::Parse { source })?;
    validate_policy_json(value)
}

pub fn validate_policy_json(value: serde_json::Value) -> Result<super::Policy, super::PolicyError> {
    // r[impl cairn.supersede.nickel_contracts] r[impl cairn.supersede.nickel_contracts.boundary]
    // r[impl cairn.supersede.nickel_contracts.exemptions] r[impl cairn.supersede.nickel_contracts.export]
    // r[impl developer_experience.core_policy_parser_boundary_split.modules]
    // r[impl developer_experience.core_policy_parser_boundary_split.behavior]
    let name = super::fields::string_field(&value, "name")?;
    let version = super::fields::version_field(&value)?;
    super::fields::require_nonempty_array(&value, "schemas")?;
    let workflow_schemas = crate::verified::artifact_workflow::workflow_schemas_from_value(&value)
        .map_err(|error| super::PolicyError::InvalidWorkflow {
            code: error.code,
            path: error.path,
            message: error.message,
        })?;
    let workflow_profile_policy =
        crate::verified::artifact_workflow::workflow_profile_registry_from_value(
            &value,
            &workflow_schemas,
        )
        .map_err(|error| super::PolicyError::InvalidWorkflow {
            code: error.code,
            path: error.path,
            message: error.message,
        })?;
    let agent_guidance_policy = agent_guidance::parse(&value)?;
    let developer_loop_policy = developer_loop::from_value(&value)?;
    let generated_agent_workflow_policy = generated_agent_workflow_policy(&value)?;
    let task_marker = super::fields::task_marker_fields(&value)?;
    if !matches!(task_marker.strictness.as_str(), "strict" | "warn" | "off") {
        return Err(super::PolicyError::InvalidField(
            "task_marker_policy.strictness",
        ));
    }
    let task_marker_tokens = super::fields::task_markers(&value)?;
    if task_marker_tokens.iter().any(|marker| {
        !matches!(
            marker.kind.as_str(),
            "literal" | "depends-prefix" | "task-id-prefix" | "task-predecessor-prefix"
        )
    }) {
        return Err(super::PolicyError::InvalidField(
            "task_marker_policy.markers.kind",
        ));
    }
    let gate = super::fields::gate_fields(&value)?;
    if gate.stages.iter().any(|stage| {
        !matches!(
            stage.as_str(),
            "proposal" | "design" | "tasks" | "implementation" | "archive"
        )
    }) {
        return Err(super::PolicyError::InvalidField("gate_policy.stages"));
    }
    if !matches!(
        gate.finding_scope.as_str(),
        "proposal" | "spec" | "design" | "tasks" | "review" | "tooling"
    ) {
        return Err(super::PolicyError::InvalidField(
            "gate_policy.finding.scope",
        ));
    }
    if !matches!(gate.finding_promoted.as_str(), "yes" | "no") {
        return Err(super::PolicyError::InvalidField(
            "gate_policy.finding.promoted",
        ));
    }
    if !task_marker_tokens
        .iter()
        .any(|marker| marker.id == gate.substance.dependency_marker_id)
    {
        return Err(super::PolicyError::InvalidField(
            "gate_policy.substance.dependency_marker_id",
        ));
    }
    for marker_id in [
        super::TASK_IDENTITY_MARKER_ID,
        super::TASK_PREDECESSOR_MARKER_ID,
    ] {
        if !task_marker_tokens
            .iter()
            .any(|marker| marker.id == marker_id)
        {
            return Err(super::PolicyError::InvalidField(
                "task_marker_policy.markers",
            ));
        }
    }
    if gate.substance.dependency_target_class != "lifecycle-id" {
        return Err(super::PolicyError::InvalidField(
            "gate_policy.substance.dependency_target_class",
        ));
    }
    let machine_contract_policy = machine::from_value(&value)?;
    let document_collaboration_policy = document_collaboration_policy(&value)?;
    let mutation = super::fields::mutation_policy_fields(&value)?;
    let should_require_receipt_hashes = super::fields::bool_field(
        value
            .get("receipt_hash_policy")
            .ok_or(super::PolicyError::MissingField("receipt_hash_policy"))?,
        "receipt_hash_policy.required",
    )?;
    let receipt_schemas = receipt_schemas(&value)?;
    let exemption_marker_policy = exemption_marker_policy(&value)?;
    let change_metadata = super::fields::change_metadata_fields(&value)?;
    let steel_orchestration_policy = steel_orchestration_policy(&value)?;
    let traceability_policy = traceability_policy(&value)?;
    let stack_provenance_policy = stack_provenance::from_value(&value)?;
    let function_address_policy = function_address::from_value(&value)?;
    let runtime_evidence_policy = runtime_evidence::from_value(&value)?;
    let nominal_identity_policy = nominal_identity::from_value(&value)?;
    let lifecycle_store_policy = lifecycle_store_policy(&value)?;
    let capability_payload_budget = super::budget_gates::capability_payload_budget_policy(&value)?;
    let evidence_size_budget = super::budget_gates::evidence_size_budget_policy(&value)?;
    let policy_schema_compatibility = super::schema_compatibility::policy_schema_metadata(&value)?
        .ok_or(super::PolicyError::MissingField(
            super::schema_compatibility::POLICY_SCHEMA_METADATA_FIELD,
        ))?;

    Ok(super::Policy {
        name,
        version,
        task_markers_enabled: task_marker.is_enabled,
        task_marker_strictness: task_marker.strictness,
        task_marker_tokens,
        gate_stages: gate.stages,
        gate_ignore_archives: gate.ignore_archives,
        gate_finding_scope: gate.finding_scope,
        gate_finding_promoted: gate.finding_promoted,
        artifact_substance_policy: gate.substance,
        workflow_schemas,
        workflow_profile_policy,
        agent_guidance_policy,
        developer_loop_policy,
        generated_agent_workflow_policy,
        machine_contract_policy,
        document_collaboration_policy,
        sync_require_gate: mutation.sync_require_gate,
        archive_require_gate: mutation.archive_require_gate,
        migrate_require_manifest: mutation.migrate_require_manifest,
        require_receipt_hashes: should_require_receipt_hashes,
        receipt_schemas,
        exemption_marker_policy,
        change_metadata_allowed_groups: change_metadata.allowed_groups,
        change_metadata_group_prefixes: change_metadata.group_prefixes,
        change_metadata_statuses: change_metadata.statuses,
        steel_orchestration_policy,
        traceability_policy,
        stack_provenance_policy,
        function_address_policy,
        runtime_evidence_policy,
        nominal_identity_policy,
        lifecycle_store_policy,
        capability_payload_budget,
        evidence_size_budget,
        policy_schema_compatibility: Some(policy_schema_compatibility),
        raw: value,
    })
}
