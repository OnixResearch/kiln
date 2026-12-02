pub(crate) fn default_nodes() -> Vec<kiln_adapter_github::profile::ConfigNode> {
    vec![kiln_adapter_github::profile::ConfigNode {
        id: "job".into(),
        kind: "test".into(),
        effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
        adapter_kind: "local".into(),
        operation_identity: "a".repeat(64),
    }]
}

fn ro_audit_definition(
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    targets: Vec<kiln_web_service::runbooks::RunbookTarget>,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "ro-audit".into(),
        display_name: "RO Audit".into(),
        description: "Read-only audit".into(),
        mode: kiln_web_service::runbooks::RunbookMode::ReadOnly,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("ro-audit".into()),
            bundle_identity: "b".repeat(64),
            workflow_name: "ro-audit".into(),
            workflow_revision: "c".repeat(64),
            nodes,
            edges: vec![],
        },
        params: vec![kiln_web_service::runbooks::ParamDeclaration {
            name: "strict".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(true)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "job".into(),
                shell_env: "LATTICE_PARAM_STRICT".into(),
            }],
        }],
        allowed_targets: targets,
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 2,
            max_concurrency_limit: 8,
            default_budget_cap: 16,
            max_budget_cap: 64,
            max_targets: 32,
            write_scopes: vec![],
        }),
    }
}

fn mut_update_definition(
    nodes: Vec<kiln_adapter_github::profile::ConfigNode>,
    targets: Vec<kiln_web_service::runbooks::RunbookTarget>,
) -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "mut-update".into(),
        display_name: "Mut Update".into(),
        description: "Mutating update".into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("mut-update".into()),
            bundle_identity: "d".repeat(64),
            workflow_name: "mut-update".into(),
            workflow_revision: "e".repeat(64),
            nodes,
            edges: vec![],
        },
        params: vec![],
        allowed_targets: targets,
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 2,
            max_concurrency_limit: 8,
            default_budget_cap: 16,
            max_budget_cap: 64,
            max_targets: 32,
            write_scopes: vec![".".into()],
        }),
    }
}

pub(crate) fn build_registry(
    specs: &[super::two::ProjectSpec<'_>],
) -> kiln_web_service::runbooks::RunbookRegistry {
    let nodes = default_nodes();
    let targets: Vec<kiln_web_service::runbooks::RunbookTarget> = specs
        .iter()
        .map(|s| kiln_web_service::runbooks::RunbookTarget {
            repository: s.repo_slug.to_owned(),
            project_id: s.id.to_owned(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: true,
        })
        .collect();
    kiln_web_service::runbooks::RunbookRegistry {
        schema: kiln_web_service::runbooks::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![
            ro_audit_definition(nodes.clone(), targets.clone()),
            mut_update_definition(nodes, targets),
        ],
        grants: vec![kiln_web_service::runbooks::RunbookGrant {
            principal: "op:granted".into(),
            runbooks: vec!["mut-update".into()],
            not_after_ms: None,
        }],
        notifications: Vec::new(),
    }
}

pub(crate) fn operator(id: &str) -> kiln_web_service::access::Principal {
    kiln_web_service::access::Principal {
        id: id.into(),
        label: id.into(),
        role: kiln_web_service::engine::Role::Operator,
        agent: None,
    }
}

pub(crate) fn post(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    body: serde_json::Value,
    principal: &kiln_web_service::access::Principal,
) -> super::one::TestResult<kiln_web_service::engine::ApiResponse> {
    let bytes = serde_json::to_vec(&body).map_err(|err| format!("serialize body: {err}"))?;
    engine
        .api_as("POST", path, &bytes, principal)
        .map_err(|err| format!("POST {path}: {err}"))
}

pub(crate) fn get(
    engine: &mut kiln_web_service::engine::Engine,
    path: &str,
    principal: &kiln_web_service::access::Principal,
) -> super::one::TestResult<kiln_web_service::engine::ApiResponse> {
    engine
        .api_as("GET", path, &[], principal)
        .map_err(|err| format!("GET {path}: {err}"))
}

pub(crate) fn json_body(
    resp: &kiln_web_service::engine::ApiResponse,
) -> super::one::TestResult<serde_json::Value> {
    serde_json::from_slice(&resp.body).map_err(|err| format!("parse json body: {err}"))
}

pub(crate) fn enroll(
    engine: &mut kiln_web_service::engine::Engine,
    ids: &[&str],
    principal: &kiln_web_service::access::Principal,
) -> super::one::TestResult {
    for (idx, id) in ids.iter().enumerate() {
        let resp = post(
            engine,
            "/api/projects",
            serde_json::json!({ "project_id": id, "request_id": format!("enroll-{idx}-{id}") }),
            principal,
        )?;
        assert_eq!(resp.status, 200);
    }
    Ok(())
}

pub(crate) fn write_registry_file(
    path: &std::path::Path,
    reg: &kiln_web_service::runbooks::RunbookRegistry,
) -> super::one::TestResult {
    let bytes = serde_json::to_vec(reg).map_err(|err| format!("serialize registry: {err}"))?;
    std::fs::write(path, bytes).map_err(|err| format!("write registry: {err}"))
}
