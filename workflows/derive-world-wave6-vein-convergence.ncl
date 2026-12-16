# Typed Lattice 9-node DAG for Derive-the-World Wave 6:
# Proof-Carrying Self-Converging Codebases & Vein Semantic Backbone —
# floating --fix-all-drift / --consolidate-algo-equiv tips (VeinAcyclicity.lean),
# EquivCerts.lean semantic early cutoff + Cairn evidence transfer, anti-unification
# Recipe Distillation (VeinAntiUnifySound.lean), zero-drift Rust<->Nickel Kamacite
# receipts, cross-repo FleetLeafIndex (--respect-kiln-claims), Mneme v2/v3
# tombstones (Wave 40), and monotonic Lyapunov ratchet + bisection rollback.
#
# Cairn changes:
#   - OnixResearch/vein/.cairn/changes/derive-world-vein-convergence
#   - OnixResearch/kiln/.cairn/changes/derive-world-vein-convergence
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave6-vein-convergence.ncl
#   nickel export workflows/derive-world-wave6-vein-convergence.ncl >/dev/null
#   lattice import workflows/derive-world-wave6-vein-convergence.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE6_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; VEIN_DIR=\"$GIT_ROOT/OnixResearch/vein\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave6\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-vein-convergence --root \"$VEIN_DIR\" > \"$OUT_ROOT/vein-upstream.json\"; cairn change show derive-world-vein-convergence --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave6.json\"; printf 'WAVE6_PREFLIGHT=PASS\\n'"
in
let floating_drift_consolidate_cmd =
  "%{prelude} (cd \"$VEIN_DIR\" && run_logged \"$OUT_ROOT/arm-floating-drift-consolidate.log\" nix develop \"$VEIN_DIR\" --command cargo test --locked --test wave15_acyclic_idempotency --test wave18_egraph_soundness --test wave20_consolidate_and_drift --test wave37_real_e2e_dogfood); printf 'ARM_FLOATING_DRIFT_CONSOLIDATE=PASS\\n'"
in
let rust_nickel_kamacite_cmd =
  "%{prelude} (cd \"$VEIN_DIR\" && run_logged \"$OUT_ROOT/arm-rust-nickel-kamacite.log\" nix develop \"$VEIN_DIR\" --command cargo test --locked --test wave23_rust_nickel_lean --test wave38_kamacite_backbone --test wave38_compiler_lab_mir_workflow); printf 'ARM_RUST_NICKEL_KAMACITE=PASS\\n'"
in
let anti_unify_fleet_cmd =
  "%{prelude} (cd \"$VEIN_DIR\" && run_logged \"$OUT_ROOT/arm-anti-unify-fleet.log\" nix develop \"$VEIN_DIR\" --command cargo test --locked --test wave18_anti_unify_soundness --test wave22_fleet_and_proof_crates --test wave23_rising_tide_e2e); printf 'ARM_ANTI_UNIFY_FLEET=PASS\\n'"
in
let mneme_ratchet_bisect_cmd =
  "%{prelude} if (cd \"$VEIN_DIR\" && run_logged \"$OUT_ROOT/arm-mneme-ratchet-bisect.log\" nix develop \"$VEIN_DIR\" --command cargo test --locked --test wave18_edits_scanner_proof --test wave18_ratchet_and_calls --test wave39_mneme_epistemic --test wave39_mneme_workflows) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-mneme-ratchet-bisect.log\"; then printf 'RATCHET_STATUS=MONOTONIC\\n' > \"$OUT_ROOT/RATCHET_STATUS.txt\"; else printf 'RATCHET_STATUS=REGRESSED\\n' > \"$OUT_ROOT/RATCHET_STATUS.txt\"; fi; cat \"$OUT_ROOT/RATCHET_STATUS.txt\""
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/vein-upstream.json\" \"$OUT_ROOT/kiln-wave6.json\" \"$OUT_ROOT/arm-floating-drift-consolidate.log\" \"$OUT_ROOT/arm-rust-nickel-kamacite.log\" \"$OUT_ROOT/arm-anti-unify-fleet.log\" \"$OUT_ROOT/arm-mneme-ratchet-bisect.log\" \"$OUT_ROOT/RATCHET_STATUS.txt\"; do test -s \"$f\"; done; grep -q 'RATCHET_STATUS=MONOTONIC' \"$OUT_ROOT/RATCHET_STATUS.txt\"; printf 'WAVE6_VERDICT=PASS\\nwave=6\\narms=4/4\\nratchet=MONOTONIC\\n' > \"$OUT_ROOT/WAVE6_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE6_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave6-vein-convergence",
      description = "Wave 6 Vein Proof-Carrying Semantic Convergence DAG: parallel verification of floating --fix-all-drift/--consolidate-algo-equiv tips (VeinAcyclicity + VeinAlgoEquivSound), Rust<->Nickel Kamacite + compiler-lab MIR audits, anti-unification distillation + cross-repo FleetLeafIndex, Mneme v2/v3 epistemic tombstones, and monotonic Lyapunov ratchet + bisection rollback.",
      created = "2026-12-15T09:25:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 6 Cairn Changes (vein + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Floating Drift Repair, E-Graph Consolidation & Acyclicity Proofs", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Rust<->Nickel Zero-Drift, Kamacite Chain & Compiler-Lab MIR Audit", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Anti-Unification Distillation & Cross-Repo FleetLeafIndex", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Mneme v2/v3 Tombstones, Lyapunov Ratchet & Bisection Rollback", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Monotonic Lyapunov Ratchet (MONOTONIC vs REGRESSED)", x = 720, y = 240, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "monotonic", type_tag = "any" }, { id = 22, label = "regressed", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 6 Vein Convergence Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "floating_drift_consolidate", type_tag = "any" }, { id = 24, label = "rust_nickel_kamacite", type_tag = "any" }, { id = 25, label = "anti_unify_fleet", type_tag = "any" }, { id = 26, label = "ratchet_monotonic", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 6 Vein Convergence Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE6_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 24 },
      { source = 13, target = 25 },
      { source = 17, target = 20 },
      { source = 21, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 vein_dir floating_drift_consolidate_cmd 900,
      make_shell 2 vein_dir rust_nickel_kamacite_cmd 900,
      make_shell 3 vein_dir anti_unify_fleet_cmd 900,
      make_shell 4 vein_dir mneme_ratchet_bisect_cmd 900,
      make_condition 5 [
        { label = "monotonic", predicate = "contains:RATCHET_STATUS=MONOTONIC" },
        { label = "regressed", predicate = "contains:RATCHET_STATUS=REGRESSED" },
      ],
      make_merge 6 ["floating_drift_consolidate", "rust_nickel_kamacite", "anti_unify_fleet", "ratchet_monotonic"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
