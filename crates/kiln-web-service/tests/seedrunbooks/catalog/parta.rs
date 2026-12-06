fn flake_params() -> Vec<kiln_web_service::runbooks::ParamDeclaration> {
    vec![
        kiln_web_service::runbooks::ParamDeclaration {
            name: "flake_dir".into(),
            param_type: kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 128 },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text(".".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "update-flake".into(),
                shell_env: "LATTICE_PARAM_FLAKE_DIR".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "update_scope".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec![
                    "all".into(),
                    "nixpkgs".into(),
                    "cairn".into(),
                    "toolchain".into(),
                ],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text("all".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "update-flake".into(),
                shell_env: "LATTICE_PARAM_UPDATE_SCOPE".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "run_check".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(true)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "update-flake".into(),
                shell_env: "LATTICE_PARAM_RUN_CHECK".into(),
            }],
        },
    ]
}

pub fn flake_update_def() -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "flake-update".into(),
        display_name: "Flake Update".into(),
        description: "Update flake inputs, run verification checks, and pause at an approval gate before Kiln publication.".into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::KilnPublication,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("flake-update".into()),
            bundle_identity: "7e06415d7291d41be8fcec7fd8e5acceaeef53011e0c6d0a67723e42832cda90".into(),
            workflow_name: "flake-update".into(),
            workflow_revision: "5bcd6a32798819bd3186f408d76932ef4f79ed6fbb29e0d485f1c1ea93791401".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "update-flake".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "d2fa2e5dc60b1951dfb5985958ce574bb67940007aaa762720ff590c92980fbe".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-flake".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "d3a3a32664be5f72010e756d50d74b8eacbb2c44eba86075652c67bf57d9d13f".into(),
                },
            ],
            edges: vec![kiln_adapter_github::profile::ConfigEdge {
                source: "update-flake".into(),
                target: "verify-flake".into(),
            }],
        },
        params: flake_params(),
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-flake-update".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: true,
        }],
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 1,
            max_concurrency_limit: 4,
            default_budget_cap: 8,
            max_budget_cap: 32,
            max_targets: 16,
            write_scopes: vec!["flake.lock".into()],
        }),
    }
}

fn audit_params() -> Vec<kiln_web_service::runbooks::ParamDeclaration> {
    vec![
        kiln_web_service::runbooks::ParamDeclaration {
            name: "crate_root".into(),
            param_type: kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 128 },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text(".".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_CRATE_ROOT".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "audit_scope".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec![
                    "all".into(),
                    "cairn".into(),
                    "cargo-audit".into(),
                    "octet".into(),
                ],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text("all".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_AUDIT_SCOPE".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "strict".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(true)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "audit".into(),
                shell_env: "LATTICE_PARAM_STRICT".into(),
            }],
        },
    ]
}

pub fn security_audit_def() -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "security-audit".into(),
        display_name: "Security Audit".into(),
        description:
            "Run Cairn, cargo-audit, and Octet checks and retain a Provenance summary receipt."
                .into(),
        mode: kiln_web_service::runbooks::RunbookMode::ReadOnly,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::None,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("security-audit".into()),
            bundle_identity: "61798d273240fddfd947e603fa4a084a30026c09c5a4267ef393ba0934c710e4"
                .into(),
            workflow_name: "security-audit".into(),
            workflow_revision: "2cc6f8223cf41a03ea0affa8b2b141d9f03814371d73e2242e2c8ba8f1ef1842"
                .into(),
            nodes: vec![kiln_adapter_github::profile::ConfigNode {
                id: "audit".into(),
                kind: "test".into(),
                effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                adapter_kind: "local".into(),
                operation_identity:
                    "23a973fb607ca0083fc3e29aaa55d6401dcfcdf0c0f1f8f99efea000fa14a179".into(),
            }],
            edges: Vec::new(),
        },
        params: audit_params(),
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-security-audit".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: false,
        }],
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 2,
            max_concurrency_limit: 8,
            default_budget_cap: 16,
            max_budget_cap: 64,
            max_targets: 32,
            write_scopes: Vec::new(),
        }),
    }
}
