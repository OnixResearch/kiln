# Typed Lattice 7-node parallel DAG for Derive-the-World Wave 0:
# Purely Functional Mantle VCS Core (`mantle-vcs`: BLAKE3 commit derivations,
# Pijul residual patches, early-cutoff rebase, FOD envelopes, Iroh CAS).
#
# Cairn changes:
#   - OnixResearch/mantle/.cairn/changes/derive-world-mantle-vcs-core
#   - OnixResearch/kiln/.cairn/changes/derive-world-mantle-vcs-core
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave0-mantle-vcs.ncl
#   nickel export workflows/derive-world-wave0-mantle-vcs.ncl >/dev/null
#   lattice import workflows/derive-world-wave0-mantle-vcs.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = fun id => S.make_verdict_condition id "WAVE0_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; MANTLE_DIR=\"$GIT_ROOT/OnixResearch/mantle\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave0\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-mantle-vcs-core --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-cairn.json\"; cairn change show derive-world-mantle-vcs-core --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-cairn.json\"; printf 'WAVE0_PREFLIGHT=PASS\\n'"
in
let mantle_core_cmd =
  "%{prelude} (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-mantle-core.log\" nix develop \"$MANTLE_DIR\" --command cargo test --locked -p mantle-build-contract -p crunch-source-core -p crunch-delta-core -p crunch-attestation-core -p mantle-causal-trace-core); printf 'ARM_MANTLE_CORE=PASS\\n'"
in
let kiln_vcs_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-vcs.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-mantle -p kiln-adapter-jj -p kiln-adapter-pijul); printf 'ARM_KILN_VCS=PASS\\n'"
in
let iroh_cas_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-iroh-cas.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-iroh -p kiln-workspace-branchfs); printf 'ARM_IROH_CAS=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/kiln-cairn.json\" \"$OUT_ROOT/mantle-cairn.json\" \"$OUT_ROOT/arm-mantle-core.log\" \"$OUT_ROOT/arm-kiln-vcs.log\" \"$OUT_ROOT/arm-iroh-cas.log\"; do test -s \"$f\"; done; printf 'WAVE0_VERDICT=PASS\\nwave=0\\nchange=derive-world-mantle-vcs-core\\n' > \"$OUT_ROOT/WAVE0_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE0_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave0-mantle-vcs",
      description = "Wave 0 foundation DAG for Derive-the-World: verifies upstream Mantle commit-derivation/early-cutoff/attestation crates, Kiln jj/pijul/mantle adapters, and Iroh CAS/BranchFS before gating WAVE0_VERDICT=PASS.",
      created = "2026-12-15T07:52:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 0 Cairn Changes (kiln + mantle)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Upstream Mantle Core (contract, delta, causal-trace, attestation)", x = 360, y = -160, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Kiln VCS Adapters (mantle + jj + pijul)", x = 360, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Iroh CAS & BranchFS Materialization", x = 360, y = 160, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Merge Wave 0 Foundation Arms", x = 720, y = 0, input_ports = [{ id = 16, label = "mantle_core", type_tag = "any" }, { id = 17, label = "kiln_vcs_adapters", type_tag = "any" }, { id = 18, label = "iroh_cas", type_tag = "any" }], output_ports = [{ id = 19, label = "merged", type_tag = "any" }] },
      { id = 5, label = "Seal Wave 0 Verdict", x = 1020, y = 0, input_ports = [{ id = 20, label = "stdin", type_tag = "string" }], output_ports = [{ id = 21, label = "stdout", type_tag = "string" }, { id = 22, label = "stderr", type_tag = "string" }, { id = 23, label = "exit", type_tag = "exitcode" }] },
      { id = 6, label = "Gate WAVE0_VERDICT (PASS vs FAIL)", x = 1320, y = 0, input_ports = [{ id = 24, label = "value", type_tag = "any" }], output_ports = [{ id = 25, label = "pass", type_tag = "any" }, { id = 26, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 5, target = 16 },
      { source = 9, target = 17 },
      { source = 13, target = 18 },
      { source = 19, target = 20 },
      { source = 21, target = 24 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 mantle_dir mantle_core_cmd 600,
      make_shell 2 kiln_dir kiln_vcs_cmd 600,
      make_shell 3 kiln_dir iroh_cas_cmd 300,
      make_merge 4 ["mantle_core", "kiln_vcs_adapters", "iroh_cas"],
      make_shell 5 kiln_dir verdict_cmd 60,
      make_condition 6,
    ],
    triggers = [],
  }
) | Workflow
