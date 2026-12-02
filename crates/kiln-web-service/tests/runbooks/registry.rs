fn audit_definition(
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    is_commit_sha_allowed: bool,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "security-audit".into(),
        display_name: "Security Audit".into(),
        description: "Read-only audit".into(),
        mode: kiln_web_service::runbooks::RunbookMode::ReadOnly,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("security-audit".into()),
            bundle_identity: "b".repeat(64),
            workflow_name: "security-audit".into(),
            workflow_revision: "c".repeat(64),
            nodes,
            edges: Vec::new(),
        },
        params: vec![
            kiln_web_service::runbooks::ParamDeclaration {
                name: "strict".into(),
                param_type: kiln_web_service::runbooks::ParamType::Bool {},
                required: false,
                default: Some(kiln_web_service::runbooks::ParamValue::Bool(true)),
                bindings: vec![kiln_web_service::runbooks::ParamBinding {
                    node: "job".into(),
                    shell_env: "LATTICE_PARAM_STRICT".into(),
                }],
            },
            kiln_web_service::runbooks::ParamDeclaration {
                name: "target_dir".into(),
                param_type: kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 64 },
                required: true,
                default: None,
                bindings: vec![kiln_web_service::runbooks::ParamBinding {
                    node: "job".into(),
                    shell_env: "LATTICE_PARAM_TARGET_DIR".into(),
                }],
            },
        ],
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "fixture".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: is_commit_sha_allowed,
        }],
        fanout: None,
    }
}

fn flake_definition(
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    is_commit_sha_allowed: bool,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "flake-update".into(),
        display_name: "Flake Update".into(),
        description: "Mutating flake update".into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("flake-update".into()),
            bundle_identity: "d".repeat(64),
            workflow_name: "flake-update".into(),
            workflow_revision: "e".repeat(64),
            nodes,
            edges: Vec::new(),
        },
        params: vec![kiln_web_service::runbooks::ParamDeclaration {
            name: "max_steps".into(),
            param_type: kiln_web_service::runbooks::ParamType::Integer { min: 1, max: 20 },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Integer(5)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "job".into(),
                shell_env: "LATTICE_PARAM_MAX_STEPS".into(),
            }],
        }],
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "fixture".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: is_commit_sha_allowed,
        }],
        fanout: None,
    }
}

pub fn build(is_commit_sha_allowed: bool) -> kiln_web_service::runbooks::RunbookRegistry {
    let nodes = vec![kiln_adapter_github::profile::ConfigNode {
        id: "job".into(),
        kind: "test".into(),
        effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
        adapter_kind: "local".into(),
        operation_identity: "a".repeat(64),
    }];
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![
            audit_definition(nodes.clone(), is_commit_sha_allowed),
            flake_definition(nodes, is_commit_sha_allowed),
        ],
        grants: vec![kiln_web_service::runbooks::RunbookGrant {
            principal: "local:operator".into(),
            runbooks: vec!["flake-update".into()],
            not_after_ms: None,
        }],
        notifications: Vec::new(),
    }
}
