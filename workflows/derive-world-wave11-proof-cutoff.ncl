# Typed Lattice 9-node DAG for Derive-the-World Wave 11:
# Proof-Carrying Language & Zero-Z3 Semantic Cutoff —
# #![no_std] NobleRecipeV1 + 4-layer semantic early cutoff + NobleRewriteTraceSem CT gate
# (`OnixResearch/noble-lang`), 100% zero-Z3 kernel-checked Lean 4 Rust proof obligations
# + pvh_pt_audit (`brittonr/vermilion`), worktree-independent proof-cert interchange +
# pinned Nickel/Preserves (`OnixResearch/kamacite`), and diff-time Rust<->Nickel +
# algorithmic equivalence drift prevention (`OnixResearch/octet`).
#
# Cairn changes:
#   - OnixResearch/kamacite/.cairn/changes/derive-world-proof-cutoff-continuum
#   - OnixResearch/kiln/.cairn/changes/derive-world-proof-cutoff-continuum
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave11-proof-cutoff.ncl
#   nickel export workflows/derive-world-wave11-proof-cutoff.ncl >/dev/null
#   lattice import workflows/derive-world-wave11-proof-cutoff.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let kamacite_dir = "/home/brittonr/git/OnixResearch/kamacite" in
let noble_dir = "/home/brittonr/git/noble" in
let vermilion_dir = "/home/brittonr/git/brittonr/vermilion" in
let octet_dir = "/home/brittonr/git/octet" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE11_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; KAMACITE_DIR=\"$GIT_ROOT/OnixResearch/kamacite\"; NOBLE_DIR=\"$GIT_ROOT/noble\"; VERMILION_DIR=\"$GIT_ROOT/brittonr/vermilion\"; OCTET_DIR=\"$GIT_ROOT/octet\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave11\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-proof-cutoff-continuum --root \"$KAMACITE_DIR\" > \"$OUT_ROOT/kamacite-upstream.json\"; cairn change show derive-world-proof-cutoff-continuum --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave11.json\"; printf 'WAVE11_PREFLIGHT=PASS\\n'"
in
let noble_cutoff_cmd =
  "%{prelude} (cd \"$NOBLE_DIR\" && run_logged \"$OUT_ROOT/arm-noble-cutoff.log\" nix develop \"$NOBLE_DIR\" --command cargo test --locked -p noble-verify-core -p noble-store-core -p noble-lower); printf 'ARM_NOBLE_CUTOFF=PASS\\n'"
in
let kamacite_cert_cmd =
  "%{prelude} if (cd \"$KAMACITE_DIR\" && run_logged \"$OUT_ROOT/arm-kamacite-cert.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kamacite-core -p kamacite-cli) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-kamacite-cert.log\"; then printf 'SEMANTIC_CUTOFF_PROOF=PASS\\n' > \"$OUT_ROOT/SEMANTIC_CUTOFF_PROOF.txt\"; else printf 'SEMANTIC_CUTOFF_PROOF=FAIL\\n' > \"$OUT_ROOT/SEMANTIC_CUTOFF_PROOF.txt\"; fi; cat \"$OUT_ROOT/SEMANTIC_CUTOFF_PROOF.txt\""
in
let vermilion_zero_z3_cmd =
  "%{prelude} (cd \"$VERMILION_DIR\" && run_logged \"$OUT_ROOT/arm-vermilion-zero-z3.log\" nix build \"$VERMILION_DIR#vermilion\" --no-link --print-out-paths); printf 'ARM_VERMILION_ZERO_Z3=PASS\\n'"
in
let octet_drift_cmd =
  "%{prelude} (cd \"$OCTET_DIR\" && run_logged \"$OUT_ROOT/arm-octet-drift.log\" nix develop \"$OCTET_DIR\" --command cargo test --locked -p octet-standards -p octet-architecture-ir); printf 'ARM_OCTET_DRIFT=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/kamacite-upstream.json\" \"$OUT_ROOT/kiln-wave11.json\" \"$OUT_ROOT/arm-noble-cutoff.log\" \"$OUT_ROOT/arm-kamacite-cert.log\" \"$OUT_ROOT/SEMANTIC_CUTOFF_PROOF.txt\" \"$OUT_ROOT/arm-vermilion-zero-z3.log\" \"$OUT_ROOT/arm-octet-drift.log\"; do test -s \"$f\"; done; grep -q 'SEMANTIC_CUTOFF_PROOF=PASS' \"$OUT_ROOT/SEMANTIC_CUTOFF_PROOF.txt\"; printf 'WAVE11_VERDICT=PASS\\nwave=11\\narms=4/4\\nsemantic_cutoff_proof=PASS\\n' > \"$OUT_ROOT/WAVE11_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE11_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave11-proof-cutoff",
      description = "Wave 11 Proof-Carrying Language & Zero-Z3 Semantic Cutoff DAG: parallel verification of Noble NobleRecipeV1 4-layer semantic early cutoff + CT gate, Kamacite worktree-independent proof-cert interchange, Vermilion 100% zero-Z3 Lean 4 obligations, and Octet diff-time Rust-Nickel/algorithmic drift prevention.",
      created = "2026-12-15T18:08:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 11 Cairn Changes (kamacite + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Noble NobleRecipeV1 & 4-Layer Semantic Early Cutoff", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Kamacite Proof-Cert & Pinned Preserves Interchange", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Vermilion 100% Zero-Z3 Lean 4 Obligations & pvh_pt_audit", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Octet Diff-Time Rust-Nickel & Algorithmic Drift Gate", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Semantic Cutoff Proof (SEMANTIC_CUTOFF_PROOF=PASS vs FAIL)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "proved", type_tag = "any" }, { id = 22, label = "rejected", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 11 Proof & Cutoff Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "noble_cutoff", type_tag = "any" }, { id = 24, label = "kamacite_proved", type_tag = "any" }, { id = 25, label = "vermilion_zero_z3", type_tag = "any" }, { id = 26, label = "octet_drift", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 11 Proof-Cutoff Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE11_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 20 },
      { source = 21, target = 24 },
      { source = 13, target = 25 },
      { source = 17, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 noble_dir noble_cutoff_cmd 1200,
      make_shell 2 kamacite_dir kamacite_cert_cmd 900,
      make_shell 3 vermilion_dir vermilion_zero_z3_cmd 1200,
      make_shell 4 octet_dir octet_drift_cmd 900,
      make_condition 5 [
        { label = "proved", predicate = "contains:SEMANTIC_CUTOFF_PROOF=PASS" },
        { label = "rejected", predicate = "contains:SEMANTIC_CUTOFF_PROOF=FAIL" },
      ],
      make_merge 6 ["noble_cutoff", "kamacite_proved", "vermilion_zero_z3", "octet_drift"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
