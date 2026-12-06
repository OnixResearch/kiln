{
  schema_version = 2,
  id = "security-audit",
  display_name = "Security Audit",
  description = "Run Cairn, cargo-audit, and Octet checks and retain a Provenance summary receipt.",
  category = "audit",
  # Lattice classification.rs classifies every Shell node as Mutating; Kiln's RunbookRegistry classifies security-audit as read_only with write_scopes = [].
  mode = "mutating",
  params = [
    {
      name = "crate_root",
      type = { kind = "relative_path", max_bytes = 128 },
      required = false,
      default = ".",
      bindings = [{ node = "audit", shell_env = "LATTICE_PARAM_CRATE_ROOT" }],
    },
    {
      name = "audit_scope",
      type = { kind = "enum", values = ["all", "cairn", "cargo-audit", "octet"] },
      required = false,
      default = "all",
      bindings = [{ node = "audit", shell_env = "LATTICE_PARAM_AUDIT_SCOPE" }],
    },
    {
      name = "strict",
      type = { kind = "bool" },
      required = false,
      default = true,
      bindings = [{ node = "audit", shell_env = "LATTICE_PARAM_STRICT" }],
    },
  ],
  workflow = {
    path = "workflow.ncl",
    blake3 = "a815047552e03854e34ee2f5967bf085841786a9026bae175a0f932ef93c3097",
  },
  orchestration = {
    path = "orchestration.ncl",
    blake3 = "58799aa96c8695899e58001fc82f3b25a6348826f7723f73de289e2f27eae6c9",
  },
  assets = [
    {
      path = "assets/run-security-audit.nu",
      media_kind = "text/x-nushell",
      blake3 = "23a973fb607ca0083fc3e29aaa55d6401dcfcdf0c0f1f8f99efea000fa14a179",
      required = true,
    },
  ],
  compatibility = {
    workflow_schema = 1,
    orchestration_schema = 1,
    node_kinds = ["shell"],
    runtime_kinds = ["shell"],
    feature_ids = ["lattice.workflow-template-bundle.v1"],
  },
  operator_notes = [
    "Lattice classifies Shell nodes conservatively as mutating (classification.rs); Kiln admits security-audit as read_only with empty write_scopes.",
    "Unavailable tools or offline advisory databases are reported explicitly as unavailable in the summary receipt.",
  ],
  non_claims = [
    "Bundle identity proves exact reviewed bytes only and grants no authority.",
    "Security audit summary receipts (grants_authority = false) do not prove absence of vulnerabilities or grant merge/release authority.",
  ],
}
