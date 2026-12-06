# Seed RunbookRegistry (`kiln.runbook-registry.v1`) for the 4 bundles under
# `runbooks/packs/kiln-seed-runbooks/workflow-templates/`.
# Export via `nickel export --format json runbooks/registry.seed.ncl`.
(import "../config/runbook-registry.ncl") {
  runbooks = [
    {
      id = "flake-update",
      display_name = "Flake Update",
      description = "Update flake inputs, run verification checks, and pause at an approval gate before Kiln publication.",
      mode = "mutating",
      approval_gate = "kiln_publication",
      lattice = {
        bundle_id = "flake-update",
        bundle_identity = "7e06415d7291d41be8fcec7fd8e5acceaeef53011e0c6d0a67723e42832cda90",
        workflow_name = "flake-update",
        workflow_revision = "5bcd6a32798819bd3186f408d76932ef4f79ed6fbb29e0d485f1c1ea93791401",
        nodes = [
          {
            id = "update-flake",
            kind = "build",
            effect_class = "build",
            adapter_kind = "local",
            operation_identity = "d2fa2e5dc60b1951dfb5985958ce574bb67940007aaa762720ff590c92980fbe",
          },
          {
            id = "verify-flake",
            kind = "test",
            effect_class = "test",
            adapter_kind = "local",
            operation_identity = "d3a3a32664be5f72010e756d50d74b8eacbb2c44eba86075652c67bf57d9d13f",
          },
        ],
        edges = [
          { source = "update-flake", target = "verify-flake" },
        ],
      },
      params = [
        {
          name = "flake_dir",
          type = { kind = "relative_path", max_bytes = 128 },
          required = false,
          default = ".",
          bindings = [
            { node = "update-flake", shell_env = "LATTICE_PARAM_FLAKE_DIR" },
          ],
        },
        {
          name = "update_scope",
          type = { kind = "enum", values = ["all", "nixpkgs", "cairn", "toolchain"] },
          required = false,
          default = "all",
          bindings = [
            { node = "update-flake", shell_env = "LATTICE_PARAM_UPDATE_SCOPE" },
          ],
        },
        {
          name = "run_check",
          type = { kind = "bool" },
          required = false,
          default = true,
          bindings = [
            { node = "update-flake", shell_env = "LATTICE_PARAM_RUN_CHECK" },
          ],
        },
      ],
      allowed_targets = [
        {
          repository = "onixresearch/kiln",
          project_id = "kiln-flake-update",
          references = ["refs/heads/main"],
          allow_commit_sha = true,
        },
      ],
      fanout = {
        enabled = true,
        default_max_concurrency = 1,
        max_concurrency_limit = 4,
        default_budget_cap = 8,
        max_budget_cap = 32,
        max_targets = 16,
        write_scopes = ["flake.lock"],
      },
    },
    {
      id = "security-audit",
      display_name = "Security Audit",
      description = "Run Cairn, cargo-audit, and Octet checks and retain a Provenance summary receipt.",
      mode = "read_only",
      approval_gate = "none",
      lattice = {
        bundle_id = "security-audit",
        bundle_identity = "61798d273240fddfd947e603fa4a084a30026c09c5a4267ef393ba0934c710e4",
        workflow_name = "security-audit",
        workflow_revision = "2cc6f8223cf41a03ea0affa8b2b141d9f03814371d73e2242e2c8ba8f1ef1842",
        nodes = [
          {
            id = "audit",
            kind = "test",
            effect_class = "test",
            adapter_kind = "local",
            operation_identity = "23a973fb607ca0083fc3e29aaa55d6401dcfcdf0c0f1f8f99efea000fa14a179",
          },
        ],
        edges = [],
      },
      params = [
        {
          name = "crate_root",
          type = { kind = "relative_path", max_bytes = 128 },
          required = false,
          default = ".",
          bindings = [
            { node = "audit", shell_env = "LATTICE_PARAM_CRATE_ROOT" },
          ],
        },
        {
          name = "audit_scope",
          type = { kind = "enum", values = ["all", "cairn", "cargo-audit", "octet"] },
          required = false,
          default = "all",
          bindings = [
            { node = "audit", shell_env = "LATTICE_PARAM_AUDIT_SCOPE" },
          ],
        },
        {
          name = "strict",
          type = { kind = "bool" },
          required = false,
          default = true,
          bindings = [
            { node = "audit", shell_env = "LATTICE_PARAM_STRICT" },
          ],
        },
      ],
      allowed_targets = [
        {
          repository = "onixresearch/kiln",
          project_id = "kiln-security-audit",
          references = ["refs/heads/main"],
          allow_commit_sha = false,
        },
      ],
      fanout = {
        enabled = true,
        default_max_concurrency = 2,
        max_concurrency_limit = 8,
        default_budget_cap = 16,
        max_budget_cap = 64,
        max_targets = 32,
        write_scopes = [],
      },
    },
    {
      id = "license-ci-scaffold",
      display_name = "License & CI Scaffold",
      description = "Scaffold LICENSE and GitHub CI workflow files from pinned templates and pause at an approval gate before PR publication.",
      mode = "mutating",
      approval_gate = "kiln_publication",
      lattice = {
        bundle_id = "license-ci-scaffold",
        bundle_identity = "1e064007726f0fe8ccb072bcb53930d623cec9d686978fc3e52c603b5ae794ba",
        workflow_name = "license-ci-scaffold",
        workflow_revision = "d61e05e5ad8d240a1a3ee267480ea2a176030903cb663ad653e442c4f39a583a",
        nodes = [
          {
            id = "scaffold",
            kind = "build",
            effect_class = "build",
            adapter_kind = "local",
            operation_identity = "f69087afec2e8d3565bebd3b922ec8555bf0cacf185f358ff0d6d37feb2bb1ff",
          },
          {
            id = "verify-scaffold",
            kind = "test",
            effect_class = "test",
            adapter_kind = "local",
            operation_identity = "81712257fee425f5eb09099608e762b48db79a6fe91388ccaff625b18f24b695",
          },
        ],
        edges = [
          { source = "scaffold", target = "verify-scaffold" },
        ],
      },
      params = [
        {
          name = "license_spdx",
          type = { kind = "enum", values = ["apache-2.0", "mit", "mit-or-apache-2.0"] },
          required = false,
          default = "mit-or-apache-2.0",
          bindings = [
            { node = "scaffold", shell_env = "LATTICE_PARAM_LICENSE_SPDX" },
          ],
        },
        {
          name = "ci_template",
          type = { kind = "enum", values = ["rust-cargo", "nix-flake", "rust-and-nix"] },
          required = false,
          default = "rust-and-nix",
          bindings = [
            { node = "scaffold", shell_env = "LATTICE_PARAM_CI_TEMPLATE" },
          ],
        },
        {
          name = "overwrite_existing",
          type = { kind = "bool" },
          required = false,
          default = false,
          bindings = [
            { node = "scaffold", shell_env = "LATTICE_PARAM_OVERWRITE_EXISTING" },
          ],
        },
      ],
      allowed_targets = [
        {
          repository = "onixresearch/kiln",
          project_id = "kiln-license-ci-scaffold",
          references = ["refs/heads/main"],
          allow_commit_sha = true,
        },
      ],
      fanout = {
        enabled = true,
        default_max_concurrency = 1,
        max_concurrency_limit = 4,
        default_budget_cap = 8,
        max_budget_cap = 32,
        max_targets = 16,
        write_scopes = ["LICENSE", ".github/workflows/ci.yml"],
      },
    },
    {
      id = "release-cut",
      display_name = "Release Cut",
      description = "Prepare a verified release candidate and require an approval gate before tag creation or release publication.",
      mode = "mutating",
      approval_gate = "kiln_publication",
      lattice = {
        bundle_id = "release-cut",
        bundle_identity = "2ee62def028189d7cfd1ab1acdc1cd1c71a8c78d1f43f96e71297319e936c1f0",
        workflow_name = "release-cut",
        workflow_revision = "d8709011726f79344aa198bdd5cf01e3530797b4a975a28bb8cba434eb7b3dd5",
        nodes = [
          {
            id = "prepare-release",
            kind = "build",
            effect_class = "build",
            adapter_kind = "local",
            operation_identity = "328f8cd3d86e0b795bf502071a4dbf065ad82c3ff3b80226c38335a04d48096f",
          },
          {
            id = "verify-release",
            kind = "test",
            effect_class = "test",
            adapter_kind = "local",
            operation_identity = "29058d58ec28c3af59ad58eeae7f713a0245f492dbd56aa36c67528fd5f65237",
          },
        ],
        edges = [
          { source = "prepare-release", target = "verify-release" },
        ],
      },
      params = [
        {
          name = "crate_manifest",
          type = { kind = "relative_path", max_bytes = 128 },
          required = false,
          default = "Cargo.toml",
          bindings = [
            { node = "prepare-release", shell_env = "LATTICE_PARAM_CRATE_MANIFEST" },
          ],
        },
        {
          name = "release_channel",
          type = { kind = "enum", values = ["alpha", "beta", "rc", "stable"] },
          required = false,
          default = "rc",
          bindings = [
            { node = "prepare-release", shell_env = "LATTICE_PARAM_RELEASE_CHANNEL" },
          ],
        },
        {
          name = "bump_level",
          type = { kind = "enum", values = ["patch", "minor", "major"] },
          required = false,
          default = "patch",
          bindings = [
            { node = "prepare-release", shell_env = "LATTICE_PARAM_BUMP_LEVEL" },
          ],
        },
        {
          name = "allow_dirty",
          type = { kind = "bool" },
          required = false,
          default = false,
          bindings = [
            { node = "prepare-release", shell_env = "LATTICE_PARAM_ALLOW_DIRTY" },
          ],
        },
      ],
      allowed_targets = [
        {
          repository = "onixresearch/kiln",
          project_id = "kiln-release-cut",
          references = ["refs/heads/main"],
          allow_commit_sha = true,
        },
      ],
      fanout = {
        enabled = true,
        default_max_concurrency = 1,
        max_concurrency_limit = 2,
        default_budget_cap = 4,
        max_budget_cap = 16,
        max_targets = 8,
        write_scopes = ["Cargo.toml", "CHANGELOG.md"],
      },
    },
  ],
  grants = [
    {
      principal = "local:operator",
      runbooks = ["flake-update", "license-ci-scaffold", "release-cut"],
      not_after_ms = 2000000000000,
    },
  ],
}
