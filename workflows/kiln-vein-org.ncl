# Typed Lattice 4-node DAG for on-demand cross-repo Vein structural seam scans
# across /home/brittonr/git/OnixResearch/* (triggered externally by Lattice
# scheduler or cron).
#
# Validate with:
#   lattice import workflows/kiln-vein-org.ncl
#   lattice authority inspect kiln-vein-org
#
# Run with:
#   lattice run --allow-local-effects kiln-vein-org
#
# Stages:
#   Node 0 : Discover >=2 active, non-unborn Rust repos with .rs sources into an
#            owner-private RUN_DIR and derive deterministic BASE_REV and
#            IDEMPOTENCY_KEY from the sorted <repo>:<head-commit> SHA-256 manifest
#   Node 1 : Resolve installed vein binary first (Nix build fallback only if absent),
#            verify per-repo Vein indexing coverage across >=2 repos, and run
#            `vein --json --cross-repo-only --min-jaccard 0.45 --max-matches 100000
#            --emit-mneme ...`
#   Node 2 : Strictly validate org-vein-report.json, per-repo-coverage.json, and
#            mneme-candidates.json schemas (strict int/bool checks, finite [0,1]
#            similarity scores, >=2 indexed repos), cluster >=3-repo seams into
#            cairn-seam-proposals.md, and emit VEIN_ORG_VERDICT=PASS or FAIL
#   Node 3 : Condition (`VEIN_ORG_VERDICT=PASS` vs `FAIL`)
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let vein_dir = "/home/brittonr/git/OnixResearch/vein" in
let org_root = "/home/brittonr/git/OnixResearch" in
let make_shell = S.make_shell_in_dir in
let make_condition = fun id => S.make_verdict_condition id "VEIN_ORG_VERDICT" in
let discover_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-discover --root \"%{org_root}\"" in
let scan_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-scan --vein-dir \"%{vein_dir}\"" in
let cluster_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" vein-org-cluster" in
let fail_terminal_cmd = "nu \"%{kiln_dir}/tools/kiln-wf\" fail --label VEIN_ORG_WORKFLOW_FAILED" in
(
  {
    meta = {
      name = "kiln-vein-org",
      description = "On-demand cross-repo Vein structural seam scan across /home/brittonr/git/OnixResearch/* (triggered externally by Lattice scheduler or cron): discovers >=2 active, non-unborn Rust repositories with .rs sources in an owner-private RUN_DIR, derives deterministic BASE_REV and IDEMPOTENCY_KEY from the sorted <repo>:<head-commit> SHA-256 manifest, resolves installed vein binary before any build fallback, verifies per-repo indexing coverage across >=2 repos with strict integer validation, runs vein --json --cross-repo-only --min-jaccard 0.45 --max-matches 100000 --emit-mneme, strictly validates report and Mneme schemas (int vs bool, finite [0,1] similarity, >=2 indexed repos), clusters >=3-repo seams into Cairn seam proposals, and gates PASS vs FAIL with a non-zero terminal fail node.",
      created = "2026-12-06T22:40:00+00:00",
      modified = "2026-12-06T23:14:00+00:00",
    },
    nodes = [
      { id = 0, label = "Discover >=2 Rust Repos & Commit Manifest", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Cross-Repo Vein Scan & Per-Repo Coverage", x = 360, y = 0, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Validate Schemas, Cluster >=3-Repo Seams & Verdict", x = 720, y = 0, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Gate Org Vein Verdict (PASS vs FAIL)", x = 1080, y = 0, input_ports = [{ id = 12, label = "value", type_tag = "any" }], output_ports = [{ id = 13, label = "pass", type_tag = "any" }, { id = 14, label = "fail", type_tag = "any" }] },
      { id = 4, label = "Fail Terminal (VEIN_ORG_WORKFLOW_FAILED)", x = 1420, y = 120, input_ports = [{ id = 15, label = "stdin", type_tag = "string" }], output_ports = [{ id = 16, label = "stdout", type_tag = "string" }, { id = 17, label = "stderr", type_tag = "string" }, { id = 18, label = "exit", type_tag = "exitcode" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 5, target = 8 },
      { source = 9, target = 12 },
      { source = 14, target = 15 },
    ],
    configs = [
      make_shell 0 kiln_dir discover_cmd 60 false,
      make_shell 1 kiln_dir scan_cmd 600 true,
      make_shell 2 kiln_dir cluster_cmd 120 true,
      make_condition 3,
      make_shell 4 kiln_dir fail_terminal_cmd 30 false,
    ],
    triggers = [],
  }
) | Workflow
