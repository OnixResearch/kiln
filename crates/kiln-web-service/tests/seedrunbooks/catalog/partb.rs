fn scaffold_params() -> Vec<kiln_web_service::runbooks::ParamDeclaration> {
    vec![
        kiln_web_service::runbooks::ParamDeclaration {
            name: "license_spdx".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec![
                    "apache-2.0".into(),
                    "mit".into(),
                    "mit-or-apache-2.0".into(),
                ],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text(
                "mit-or-apache-2.0".into(),
            )),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "scaffold".into(),
                shell_env: "LATTICE_PARAM_LICENSE_SPDX".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "ci_template".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec![
                    "rust-cargo".into(),
                    "nix-flake".into(),
                    "rust-and-nix".into(),
                ],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text(
                "rust-and-nix".into(),
            )),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "scaffold".into(),
                shell_env: "LATTICE_PARAM_CI_TEMPLATE".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "overwrite_existing".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(false)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "scaffold".into(),
                shell_env: "LATTICE_PARAM_OVERWRITE_EXISTING".into(),
            }],
        },
    ]
}

pub fn license_scaffold_def() -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "license-ci-scaffold".into(),
        display_name: "License & CI Scaffold".into(),
        description: "Scaffold LICENSE and GitHub CI workflow files from pinned templates and pause at an approval gate before PR publication.".into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::KilnPublication,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("license-ci-scaffold".into()),
            bundle_identity: "2b77bd7e6b76a848d181befb75664496ef349014e75647bbbd16f300d5e44c5e".into(),
            workflow_name: "license-ci-scaffold".into(),
            workflow_revision: "d61e05e5ad8d240a1a3ee267480ea2a176030903cb663ad653e442c4f39a583a".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "scaffold".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "7d3a118489ad63d1ab82b10e472994e05994f44da8a603cb6657d7823c133604".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-scaffold".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "1ff2372e88ad772f890b6e9f583bc5d052e9e76da2f3b95236aec0a8ec262554".into(),
                },
            ],
            edges: vec![kiln_adapter_github::profile::ConfigEdge {
                source: "scaffold".into(),
                target: "verify-scaffold".into(),
            }],
        },
        params: scaffold_params(),
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-license-ci-scaffold".into(),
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
            write_scopes: vec!["LICENSE".into(), ".github/workflows/ci.yml".into()],
        }),
    }
}

fn release_params() -> Vec<kiln_web_service::runbooks::ParamDeclaration> {
    vec![
        kiln_web_service::runbooks::ParamDeclaration {
            name: "crate_manifest".into(),
            param_type: kiln_web_service::runbooks::ParamType::RelativePath { max_bytes: 128 },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text(
                "Cargo.toml".into(),
            )),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "prepare-release".into(),
                shell_env: "LATTICE_PARAM_CRATE_MANIFEST".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "release_channel".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec!["alpha".into(), "beta".into(), "rc".into(), "stable".into()],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text("rc".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "prepare-release".into(),
                shell_env: "LATTICE_PARAM_RELEASE_CHANNEL".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "bump_level".into(),
            param_type: kiln_web_service::runbooks::ParamType::Enum {
                values: vec!["patch".into(), "minor".into(), "major".into()],
            },
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Text("patch".into())),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "prepare-release".into(),
                shell_env: "LATTICE_PARAM_BUMP_LEVEL".into(),
            }],
        },
        kiln_web_service::runbooks::ParamDeclaration {
            name: "allow_dirty".into(),
            param_type: kiln_web_service::runbooks::ParamType::Bool {},
            required: false,
            default: Some(kiln_web_service::runbooks::ParamValue::Bool(false)),
            bindings: vec![kiln_web_service::runbooks::ParamBinding {
                node: "prepare-release".into(),
                shell_env: "LATTICE_PARAM_ALLOW_DIRTY".into(),
            }],
        },
    ]
}

pub fn release_cut_def() -> kiln_web_service::runbooks::RunbookDefinition {
    kiln_web_service::runbooks::RunbookDefinition {
        id: "release-cut".into(),
        display_name: "Release Cut".into(),
        description: "Prepare a verified release candidate and require an approval gate before tag creation or release publication.".into(),
        mode: kiln_web_service::runbooks::RunbookMode::Mutating,
        approval_gate: kiln_web_service::runbooks::ApprovalGate::KilnPublication,
        lattice: kiln_web_service::runbooks::RunbookLattice {
            bundle_id: Some("release-cut".into()),
            bundle_identity: "7b0cb77a7ef9ab08366a95b6e63bfdeb669f56e4416497ba88b03e8f121878ac".into(),
            workflow_name: "release-cut".into(),
            workflow_revision: "d8709011726f79344aa198bdd5cf01e3530797b4a975a28bb8cba434eb7b3dd5".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "prepare-release".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "6e48823d8aa6dcaff583655da87f6c91d758f891279065665c1ed9dd588be9fa".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-release".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "ca024fde4b9ca7bde6ded1079b30d10ab15d48cf740a6debb19c9bdf3f3b5ef4".into(),
                },
            ],
            edges: vec![kiln_adapter_github::profile::ConfigEdge {
                source: "prepare-release".into(),
                target: "verify-release".into(),
            }],
        },
        params: release_params(),
        allowed_targets: vec![kiln_web_service::runbooks::RunbookTarget {
            repository: "onixresearch/kiln".into(),
            project_id: "kiln-release-cut".into(),
            references: vec!["refs/heads/main".into()],
            allow_commit_sha: true,
        }],
        fanout: Some(kiln_web_service::runbooks::RunbookFanoutConfig {
            enabled: true,
            default_max_concurrency: 1,
            max_concurrency_limit: 2,
            default_budget_cap: 4,
            max_budget_cap: 16,
            max_targets: 8,
            write_scopes: vec!["Cargo.toml".into(), "CHANGELOG.md".into()],
        }),
    }
}
