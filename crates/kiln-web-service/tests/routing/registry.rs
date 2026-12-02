struct MutatingSpec<'a> {
    id: &'a str,
    display_name: &'a str,
    description: &'a str,
    bundle_fill: &'a str,
    rev_fill: &'a str,
}

fn security_audit_def(
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    target_rule: kiln_web_service::runbooks::RunbookTarget,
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
        params: vec![kiln_web_service::runbooks::ParamDeclaration {
            name: "dry_run".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(true)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "job".into(),
                shell_env: "LATTICE_PARAM_DRY_RUN".into(),
            }],
        }],
        allowed_targets: vec![target_rule],
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 1,
            max_concurrency_limit: 4,
            default_budget_cap: 8,
            max_budget_cap: 16,
            max_targets: 8,
            write_scopes: Vec::new(),
        }),
    }
}

fn mutating_def(
    spec: MutatingSpec<'_>,
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    target_rule: kiln_web_service::runbooks::RunbookTarget,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: spec.id.into(),
        display_name: spec.display_name.into(),
        description: spec.description.into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some(spec.id.into()),
            bundle_identity: spec.bundle_fill.repeat(64),
            workflow_name: spec.id.into(),
            workflow_revision: spec.rev_fill.repeat(64),
            nodes,
            edges: Vec::new(),
        },
        params: Vec::new(),
        allowed_targets: vec![target_rule],
        fanout: None,
    }
}

pub fn build_registry() -> kiln_web_service::runbooks::RunbookRegistry {
    let nodes = vec![kiln_adapter_github::profile::ConfigNode {
        id: "job".into(),
        kind: "test".into(),
        effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
        adapter_kind: "local".into(),
        operation_identity: "a".repeat(64),
    }];
    let target_rule = kiln_web_service::runbooks::RunbookTarget {
        repository: "OnixResearch/kiln".into(),
        project_id: "kiln".into(),
        references: vec!["refs/heads/main".into()],
        allow_commit_sha: false,
    };
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![
            security_audit_def(nodes.clone(), target_rule.clone()),
            mutating_def(
                MutatingSpec {
                    id: "granted-mutating",
                    display_name: "Granted Mutating",
                    description: "Mutating with grant",
                    bundle_fill: "d",
                    rev_fill: "e",
                },
                nodes.clone(),
                target_rule.clone(),
            ),
            mutating_def(
                MutatingSpec {
                    id: "ungranted-mutating",
                    display_name: "Ungranted Mutating",
                    description: "Mutating without grant",
                    bundle_fill: "f",
                    rev_fill: "0",
                },
                nodes,
                target_rule,
            ),
        ],
        grants: vec![kiln_web_service::runbooks::RunbookGrant {
            principal: "local:operator".into(),
            runbooks: vec!["granted-mutating".into()],
            not_after_ms: None,
        }],
        notifications: Vec::new(),
    }
}
