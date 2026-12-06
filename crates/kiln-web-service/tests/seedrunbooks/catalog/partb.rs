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
            bundle_identity: "1e064007726f0fe8ccb072bcb53930d623cec9d686978fc3e52c603b5ae794ba".into(),
            workflow_name: "license-ci-scaffold".into(),
            workflow_revision: "d61e05e5ad8d240a1a3ee267480ea2a176030903cb663ad653e442c4f39a583a".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "scaffold".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "f69087afec2e8d3565bebd3b922ec8555bf0cacf185f358ff0d6d37feb2bb1ff".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-scaffold".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "81712257fee425f5eb09099608e762b48db79a6fe91388ccaff625b18f24b695".into(),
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
            bundle_identity: "2ee62def028189d7cfd1ab1acdc1cd1c71a8c78d1f43f96e71297319e936c1f0".into(),
            workflow_name: "release-cut".into(),
            workflow_revision: "d8709011726f79344aa198bdd5cf01e3530797b4a975a28bb8cba434eb7b3dd5".into(),
            nodes: vec![
                kiln_adapter_github::profile::ConfigNode {
                    id: "prepare-release".into(),
                    kind: "build".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Build,
                    adapter_kind: "local".into(),
                    operation_identity: "328f8cd3d86e0b795bf502071a4dbf065ad82c3ff3b80226c38335a04d48096f".into(),
                },
                kiln_adapter_github::profile::ConfigNode {
                    id: "verify-release".into(),
                    kind: "test".into(),
                    effect_class: kiln_adapter_github::profile::ConfigEffectClass::Test,
                    adapter_kind: "local".into(),
                    operation_identity: "29058d58ec28c3af59ad58eeae7f713a0245f492dbd56aa36c67528fd5f65237".into(),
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
