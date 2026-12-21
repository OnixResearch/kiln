use std::collections::BTreeMap;

use crate::verified::evidence::{canonical_json, canonical_json_hash};

pub const POLICY_SLICE_CORE: &str = "core";
pub const POLICY_SLICE_TRACEABILITY: &str = "traceability";
pub const POLICY_SLICE_EVIDENCE: &str = "evidence";
pub const POLICY_SLICE_COLLAB: &str = "collab";
pub const POLICY_SLICE_AGENT: &str = "agent";
pub const POLICY_SLICE_ADVISORY: &str = "advisory";

pub const POLICY_SLICE_DOMAINS: [&str; 6] = [
    POLICY_SLICE_CORE,
    POLICY_SLICE_TRACEABILITY,
    POLICY_SLICE_EVIDENCE,
    POLICY_SLICE_COLLAB,
    POLICY_SLICE_AGENT,
    POLICY_SLICE_ADVISORY,
];

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PolicyDomainSlice {
    pub domain: String,
    pub blake3: crate::verified::evidence::Blake3Hex,
    pub byte_size: usize,
    pub field_count: usize,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PolicyDomainSliceDigests {
    pub core: PolicyDomainSlice,
    pub traceability: PolicyDomainSlice,
    pub evidence: PolicyDomainSlice,
    pub collab: PolicyDomainSlice,
    pub agent: PolicyDomainSlice,
    pub advisory: PolicyDomainSlice,
    pub unknown_fields: Vec<String>,
    pub total_slice_bytes: usize,
    pub full_policy_blake3: String,
}

impl PolicyDomainSliceDigests {
    #[must_use]
    pub fn by_domain(&self, domain: &str) -> Option<&PolicyDomainSlice> {
        match domain {
            POLICY_SLICE_CORE => Some(&self.core),
            POLICY_SLICE_TRACEABILITY => Some(&self.traceability),
            POLICY_SLICE_EVIDENCE => Some(&self.evidence),
            POLICY_SLICE_COLLAB => Some(&self.collab),
            POLICY_SLICE_AGENT => Some(&self.agent),
            POLICY_SLICE_ADVISORY => Some(&self.advisory),
            _ => None,
        }
    }

    #[must_use]
    pub fn as_slice_list(&self) -> [&PolicyDomainSlice; 6] {
        [
            &self.core,
            &self.traceability,
            &self.evidence,
            &self.collab,
            &self.agent,
            &self.advisory,
        ]
    }
}

#[must_use]
pub fn policy_field_domain(field: &str) -> Option<&'static str> {
    match field {
        "name"
        | "version"
        | "policy_schema_compatibility"
        | "min_cairn_version"
        | "lifecycle_stages"
        | "schemas"
        | "workflow_profile_policy"
        | "structured_lifecycle"
        | "gate_policy"
        | "mutation_policy"
        | "sync_archive_policy"
        | "task_marker_policy"
        | "change_metadata_policy"
        | "exemption_marker_policy"
        | "exemptions"
        | "lifecycle_store_policy"
        | "machine_contract_policy"
        | "capability_payload_budget" => Some(POLICY_SLICE_CORE),
        "traceability_policy"
        | "nominal_identity_policy"
        | "global_registry_policy"
        | "registry_label_policy" => Some(POLICY_SLICE_TRACEABILITY),
        "authenticated_evidence_policy"
        | "runtime_evidence_policy"
        | "receipt_hash_policy"
        | "receipt_contracts"
        | "receipt_schemas"
        | "determinism_replay_policy"
        | "determinism_surface_inventory"
        | "probe_policy"
        | "ambient_annotations"
        | "annotation_drift"
        | "function_address_gate"
        | "stack_provenance_gate"
        | "workspace_contract_matrix_gate"
        | "evidence_size_budget" => Some(POLICY_SLICE_EVIDENCE),
        "document_collaboration_policy" | "cross_repo_dependency_policy" => {
            Some(POLICY_SLICE_COLLAB)
        }
        "agent_completion_policy"
        | "agent_guidance_policy"
        | "developer_loop_policy"
        | "generated_agent_workflow_policy"
        | "steel_orchestration_policy" => Some(POLICY_SLICE_AGENT),
        "finding_defaults" | "report_contract" => Some(POLICY_SLICE_ADVISORY),
        _ => None,
    }
}

#[must_use]
pub fn unknown_policy_top_level_fields(value: &serde_json::Value) -> Vec<String> {
    let Some(object) = value.as_object() else {
        return Vec::new();
    };
    let mut unknown = object
        .keys()
        .filter(|key| policy_field_domain(key).is_none())
        .cloned()
        .collect::<Vec<_>>();
    unknown.sort();
    unknown
}

#[must_use]
pub fn compute_policy_slice_digests(value: &serde_json::Value) -> PolicyDomainSliceDigests {
    let mut buckets: BTreeMap<&'static str, serde_json::Map<String, serde_json::Value>> =
        BTreeMap::new();
    for domain in POLICY_SLICE_DOMAINS {
        buckets.insert(domain, serde_json::Map::new());
    }
    let mut unknown_fields = Vec::new();

    if let Some(object) = value.as_object() {
        let mut sorted_keys = object.keys().collect::<Vec<_>>();
        sorted_keys.sort();
        for key in sorted_keys {
            let Some(child) = object.get(key) else {
                continue;
            };
            if let Some(domain) = policy_field_domain(key) {
                if let Some(bucket) = buckets.get_mut(domain) {
                    bucket.insert(key.clone(), child.clone());
                }
            } else {
                unknown_fields.push(key.clone());
            }
        }
    }

    let core = build_slice(
        POLICY_SLICE_CORE,
        buckets.remove(POLICY_SLICE_CORE).unwrap_or_default(),
    );
    let traceability = build_slice(
        POLICY_SLICE_TRACEABILITY,
        buckets
            .remove(POLICY_SLICE_TRACEABILITY)
            .unwrap_or_default(),
    );
    let evidence = build_slice(
        POLICY_SLICE_EVIDENCE,
        buckets.remove(POLICY_SLICE_EVIDENCE).unwrap_or_default(),
    );
    let collab = build_slice(
        POLICY_SLICE_COLLAB,
        buckets.remove(POLICY_SLICE_COLLAB).unwrap_or_default(),
    );
    let agent = build_slice(
        POLICY_SLICE_AGENT,
        buckets.remove(POLICY_SLICE_AGENT).unwrap_or_default(),
    );
    let advisory = build_slice(
        POLICY_SLICE_ADVISORY,
        buckets.remove(POLICY_SLICE_ADVISORY).unwrap_or_default(),
    );

    let total_slice_bytes = core.byte_size
        + traceability.byte_size
        + evidence.byte_size
        + collab.byte_size
        + agent.byte_size
        + advisory.byte_size;

    PolicyDomainSliceDigests {
        core,
        traceability,
        evidence,
        collab,
        agent,
        advisory,
        unknown_fields,
        total_slice_bytes,
        full_policy_blake3: canonical_json_hash(value),
    }
}

fn build_slice(
    domain: &'static str,
    map: serde_json::Map<String, serde_json::Value>,
) -> PolicyDomainSlice {
    let fields = map.keys().cloned().collect::<Vec<_>>();
    let field_count = fields.len();
    let canonical = canonical_json(&serde_json::Value::Object(map));
    let byte_size = canonical.len();
    let blake3 = crate::verified::evidence::Blake3Hex::from_bytes(canonical.as_bytes());
    PolicyDomainSlice {
        domain: domain.to_string(),
        blake3,
        byte_size,
        field_count,
        fields,
    }
}
