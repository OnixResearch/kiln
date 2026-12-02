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

fn sample_audit_runbook() -> super::RunbookDefinition {
    super::RunbookDefinition {
        id: "security-audit".into(),
        display_name: "Security Audit".into(),
        description: "Read-only audit".into(),
        mode: super::RunbookMode::ReadOnly,
        approval_gate: super::ApprovalGate::None,
        lattice: super::RunbookLattice {
            bundle_id: Some("security-audit".into()),
            bundle_identity: "a".repeat(HEX_LEN),
            workflow_name: "security-audit".into(),
            workflow_revision: "b".repeat(HEX_LEN),
            nodes: vec![kiln_adapter_github::profile::ConfigNode {
                id: "audit".into(),
                kind: "test".into(),
                effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                adapter_kind: "local".into(),
                operation_identity: "c".repeat(HEX_LEN),
            }],
            edges: Vec::new(),
        },
        params: sample_audit_params(),
        allowed_targets: vec![super::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-audit".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: false,
        }],
        fanout: None,
    }
}

fn sample_flake_runbook() -> super::RunbookDefinition {
    super::RunbookDefinition {
        id: "flake-update".into(),
        display_name: "Flake Update".into(),
        description: "Mutating flake update".into(),
        mode: super::RunbookMode::Mutating,
        approval_gate: super::ApprovalGate::KilnPublication,
        lattice: super::RunbookLattice {
            bundle_id: None,
            bundle_identity: "1".repeat(HEX_LEN),
            workflow_name: "flake-update".into(),
            workflow_revision: "2".repeat(HEX_LEN),
            nodes: vec![kiln_adapter_github::profile::ConfigNode {
                id: "job".into(),
                kind: "build".into(),
                effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                adapter_kind: "local".into(),
                operation_identity: "3".repeat(HEX_LEN),
            }],
            edges: Vec::new(),
        },
        params: Vec::new(),
        allowed_targets: vec![super::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-flake".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: true,
        }],
        fanout: None,
    }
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
