# Declarative Kiln enrollment manifest binding `workflows/vein-fleet-convergence.ncl`
# (vendored from `OnixResearch/vein` `workflows/fleet-convergence.ncl`) across all 14
# enrolled Kiln repositories.
#
# r[impl kiln.merge_train.fleet_convergence]
let contracts = import "./vein-fleet-convergence-enrollment-contracts.ncl" in
let wf_blake3 = "73855b343a68673e45cf6e4fe8b8a21caff12310bc3b414c8db88e936f3245c5" in
let enroll = fun repo_slug branch =>
  {
    slug = repo_slug,
    canonical_remote = "https://github.com/%{repo_slug}",
    default_branch = branch,
    enrolled = true,
    verified = true,
    merge_train_gate_enabled = true,
    scheduled_convergence_enabled = true,
    respect_kiln_claims = true,
    workflow_pin = wf_blake3,
  }
in
({
  schema = "kiln.vein-fleet-convergence-enrollment.v1",
  change_id = "gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift",
  workflow = {
    name = "vein-fleet-convergence",
    workflow_path = "workflows/vein-fleet-convergence.ncl",
    workflow_blake3 = wf_blake3,
    lattice_workflow_revision = "682ac58f2e5dc960f9746028db9ed2da7124cfa3600ffa9e4c1ba08c5dd30ca9",
    upstream_repo = "onixresearch/vein",
    upstream_path = "workflows/fleet-convergence.ncl",
    upstream_commit = "63e4a9008b6b2ad82050c88a89796ecb95ef5be5",
    upstream_blake3 = "90488d1cfec4d51fd50c24f976b870cb634014fb5b7115a61802f5beb801a256",
    required_stages = [
      "vein-drift-fix",
      "vein-consolidate",
      "compiler-lab-batch-audit",
      "kamacite-evidence-chain",
      "octet-pr-gate",
      "mneme-publish",
    ],
  },
  schedule = {
    trigger_id = "vein-fleet-convergence-6h",
    interval_secs = 21600,
    overlap_policy = "forbid",
    missed_run_policy = "skip",
    auto_apply_default = false,
    respect_kiln_claims = true,
  },
  merge_train_gate = {
    octet_diff_base = "origin/main",
    fail_on_weaker_drift = true,
    require_proof_cert_receipt = true,
    require_compiler_lab_audit = true,
    strict_three_axioms = true,
    trigger_filenames = ["EquivCerts.lean", "RustNickelEquivCerts.lean"],
    receipt_schema = "kamacite.vein-proof-cert-receipt.v1",
  },
  repositories = [
    enroll "brittonr/aspen" "main",
    enroll "brittonr/kiln-fleet-sandbox" "main",
    enroll "onixcomputer/onix-core" "main",
    enroll "onixcomputer/onix-modules" "main",
    enroll "onixresearch/bounded-exec" "main",
    enroll "onixresearch/cairn" "main",
    enroll "onixresearch/kiln" "main",
    enroll "onixresearch/lattice" "main",
    enroll "onixresearch/mantle" "main",
    enroll "onixresearch/mneme" "main",
    enroll "onixresearch/noble-lang" "main",
    enroll "onixresearch/octet" "main",
    enroll "onixresearch/onix-artifact" "main",
    enroll "onixresearch/valence" "main",
  ],
  non_claims = [
    "Declarative enrollment binds the pinned workflow and gate policy in Kiln; it does not prove remote Lattice scheduler uptime or external repository network reachability.",
    "Scheduled convergence runs in dry-run mode (auto_apply_default=false) with Kiln claim fencing enabled (respect_kiln_claims=true) until an operator explicitly authorizes auto-apply.",
  ],
}
) | contracts.EnrollmentManifest
