//! Test fixtures for runbook registry unit tests.

const HEX_LEN: usize = 64;
const SAMPLE_LIMIT_MIN: i64 = 1;
const SAMPLE_LIMIT_MAX: i64 = 10;
const SAMPLE_LIMIT_DEFAULT: i64 = 5;
const SAMPLE_PATH_MAX_BYTES: usize = 64;
pub(super) const GRANT_EXPIRY_MS: u64 = 2_000_000_000_000;

fn sample_audit_params() -> Vec<super::ParamDeclaration> {
    vec![
        super::ParamDeclaration {
            name: "strict".into(),
            param_type: super::ParamType::Bool {},
            required: false,
            default: Some(super::ParamValue::Bool(true)),
            bindings: vec![super::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_STRICT".into(),
            }],
        },
        super::ParamDeclaration {
            name: "limit".into(),
            param_type: super::ParamType::Integer {
                min: SAMPLE_LIMIT_MIN,
                max: SAMPLE_LIMIT_MAX,
            },
            required: false,
            default: Some(super::ParamValue::Integer(SAMPLE_LIMIT_DEFAULT)),
            bindings: vec![super::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_LIMIT".into(),
            }],
        },
        super::ParamDeclaration {
            name: "profile".into(),
            param_type: super::ParamType::Enum {
                values: vec!["fast".into(), "full".into()],
            },
            required: false,
            default: Some(super::ParamValue::Text("fast".into())),
            bindings: vec![super::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_PROFILE".into(),
            }],
        },
        super::ParamDeclaration {
            name: "target_dir".into(),
            param_type: super::ParamType::RelativePath {
                max_bytes: SAMPLE_PATH_MAX_BYTES,
            },
            required: true,
            default: None,
            bindings: vec![super::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_TARGET_DIR".into(),
            }],
        },
    ]
}

struct SampleRunbookSpec {
    id: &'static str,
    display_name: &'static str,
    description: &'static str,
    mode: super::RunbookMode,
    approval_gate: super::ApprovalGate,
    bundle_id: Option<&'static str>,
    identities: (&'static str, &'static str, &'static str),
    node: (
        &'static str,
        &'static str,
        kiln_adapter_github::profile::ConfigEffectClass,
    ),
    params: Vec<super::ParamDeclaration>,
    project_id: &'static str,
    allow_commit_sha: bool,
}

fn sample_runbook(spec: SampleRunbookSpec) -> super::RunbookDefinition {
    let (bundle_ch, rev_ch, op_ch) = spec.identities;
    let (node_id, node_kind, effect_class) = spec.node;
    super::RunbookDefinition {
        id: spec.id.into(),
        display_name: spec.display_name.into(),
        description: spec.description.into(),
        mode: spec.mode,
        approval_gate: spec.approval_gate,
        lattice: super::RunbookLattice {
            bundle_id: spec.bundle_id.map(str::to_owned),
            bundle_identity: bundle_ch.repeat(HEX_LEN),
            workflow_name: spec.id.into(),
            workflow_revision: rev_ch.repeat(HEX_LEN),
            nodes: vec![kiln_adapter_github::profile::ConfigNode {
                id: node_id.into(),
                kind: node_kind.into(),
                effect_class,
                adapter_kind: "local".into(),
                operation_identity: op_ch.repeat(HEX_LEN),
            }],
            edges: Vec::new(),
        },
        params: spec.params,
        allowed_targets: vec![super::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: spec.project_id.into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: spec.allow_commit_sha,
        }],
        fanout: None,
    }
}

fn sample_audit_runbook() -> super::RunbookDefinition {
    sample_runbook(SampleRunbookSpec {
        id: "security-audit",
        display_name: "Security Audit",
        description: "Read-only audit",
        mode: super::RunbookMode::ReadOnly,
        approval_gate: super::ApprovalGate::None,
        bundle_id: Some("security-audit"),
        identities: ("a", "b", "c"),
        node: (
            "audit",
            "test",
            kiln_adapter_github::profile::ConfigEffectClass::Test,
        ),
        params: sample_audit_params(),
        project_id: "kiln-audit",
        allow_commit_sha: false,
    })
}

fn sample_flake_runbook() -> super::RunbookDefinition {
    sample_runbook(SampleRunbookSpec {
        id: "flake-update",
        display_name: "Flake Update",
        description: "Mutating flake update",
        mode: super::RunbookMode::Mutating,
        approval_gate: super::ApprovalGate::KilnPublication,
        bundle_id: None,
        identities: ("1", "2", "3"),
        node: (
            "job",
            "build",
            kiln_adapter_github::profile::ConfigEffectClass::Build,
        ),
        params: Vec::new(),
        project_id: "kiln-flake",
        allow_commit_sha: true,
    })
}

pub(super) fn sample_registry() -> super::RunbookRegistry {
    super::RunbookRegistry {
        schema: super::RUNBOOK_REGISTRY_SCHEMA.into(),
        runbooks: vec![sample_audit_runbook(), sample_flake_runbook()],
        grants: vec![super::RunbookGrant {
            principal: "local:operator".into(),
            runbooks: vec!["flake-update".into()],
            not_after_ms: Some(GRANT_EXPIRY_MS),
        }],
        notifications: Vec::new(),
    }
}
