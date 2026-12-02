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
            bundle_identity: "28cf2c469fe40f1eb231baef3ff86aad5ba4b890cea6415fee54aaeb8b8e75eb".into(),
            workflow_name: "flake-update".into(),
            workflow_revision: "5bcd6a32798819bd3186f408d76932ef4f79ed6fbb29e0d485f1c1ea93791401".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "update-flake".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "c282c8d89783c97744bb2ef24a163a6b19aca015042a23b33be83d2e1b2e73f8".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-flake".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "c3fc0eaea96fd679f457c6c89950b0d9c24441b43213be75d4da9ed8357735ce".into(),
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
            bundle_identity: "86790db3549cf9ed5646e21546fd031929e687be690af967927df3fe65ceb1ba"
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
                    "0c7a51d71e36c886a3afa6d01877536646af25051d7ba2d4dcc2a8c1e8df040a".into(),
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
