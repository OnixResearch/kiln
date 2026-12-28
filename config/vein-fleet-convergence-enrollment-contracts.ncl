# Typed authoring contracts for Kiln's enrolled `vein-fleet-convergence`
# manifest (`kiln.vein-fleet-convergence-enrollment.v1`).
#
# r[impl kiln.merge_train.fleet_convergence]
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let PositiveInt =
  std.contract.from_predicate (fun value =>
    std.is_number value && value > 0 && std.number.floor value == value
  )
in
let NonEmptyString =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.length (std.string.trim value) >= 1
  )
in
let Hex64 =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.is_match "^[0-9a-f]{64}$" value
  )
in
let GitCommitHex =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.is_match "^[0-9a-f]{40}$" value
  )
in
let RepoSlug =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.is_match "^[a-z0-9][a-z0-9-]{0,38}/[a-z0-9][a-z0-9._-]{0,99}$" value
  )
in
let CanonicalGithubRemote =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.is_match "^https://github\\.com/[a-z0-9][a-z0-9-]{0,38}/[a-z0-9][a-z0-9._-]{0,99}$" value
  )
in
let RequiredStages = [
  "vein-drift-fix",
  "vein-consolidate",
  "compiler-lab-batch-audit",
  "kamacite-evidence-chain",
  "octet-pr-gate",
  "mneme-publish",
]
in
let ExpectedRepositories = [
  "brittonr/aspen",
  "brittonr/kiln-fleet-sandbox",
  "onixcomputer/onix-core",
  "onixcomputer/onix-modules",
  "onixresearch/bounded-exec",
  "onixresearch/cairn",
  "onixresearch/kiln",
  "onixresearch/lattice",
  "onixresearch/mantle",
  "onixresearch/mneme",
  "onixresearch/noble-lang",
  "onixresearch/octet",
  "onixresearch/onix-artifact",
  "onixresearch/valence",
]
in
let WorkflowPin = {
  name | Exact "vein-fleet-convergence",
  workflow_path | Exact "workflows/vein-fleet-convergence.ncl",
  workflow_blake3 | Hex64,
  lattice_workflow_revision | Hex64,
  upstream_repo | Exact "onixresearch/vein",
  upstream_path | Exact "workflows/fleet-convergence.ncl",
  upstream_commit | GitCommitHex,
  upstream_blake3 | Hex64,
  required_stages | Exact RequiredStages,
}
in
let SchedulePolicy = {
  trigger_id | Exact "vein-fleet-convergence-6h",
  interval_secs | PositiveInt,
  overlap_policy | Exact "forbid",
  missed_run_policy | Exact "skip",
  auto_apply_default | Exact false,
  respect_kiln_claims | Exact true,
}
in
let MergeTrainGatePolicy = {
  octet_diff_base | Exact "origin/main",
  fail_on_weaker_drift | Exact true,
  require_proof_cert_receipt | Exact true,
  require_compiler_lab_audit | Exact true,
  strict_three_axioms | Exact true,
  trigger_filenames | Exact ["EquivCerts.lean", "RustNickelEquivCerts.lean"],
  receipt_schema | Exact "kamacite.vein-proof-cert-receipt.v1",
}
in
let EnrolledRepository = {
  slug | RepoSlug,
  canonical_remote | CanonicalGithubRemote,
  default_branch | NonEmptyString,
  enrolled | Exact true,
  verified | Exact true,
  merge_train_gate_enabled | Exact true,
  scheduled_convergence_enabled | Exact true,
  respect_kiln_claims | Exact true,
  workflow_pin | Hex64,
}
in
let ManifestFields = {
  schema | Exact "kiln.vein-fleet-convergence-enrollment.v1",
  change_id | Exact "gate-merge-train-with-vein-octet-kamacite-and-fix-cairn-drift",
  workflow | WorkflowPin,
  schedule | SchedulePolicy,
  merge_train_gate | MergeTrainGatePolicy,
  repositories | Array EnrolledRepository,
  non_claims | Array NonEmptyString,
}
in
let ManifestInvariants =
  std.contract.from_predicate (fun manifest =>
    let slugs = std.array.map (fun repo => repo.slug) manifest.repositories in
    std.array.length manifest.repositories == 14
    && slugs == ExpectedRepositories
    && std.array.all
      (fun repo =>
        repo.workflow_pin == manifest.workflow.workflow_blake3
        && repo.canonical_remote == "https://github.com/"
        ++ repo.slug
      )
      manifest.repositories
    && std.array.length manifest.non_claims >= 1
  )
in
{
  ExpectedRepositories,
  RequiredStages,
  WorkflowPin,
  SchedulePolicy,
  MergeTrainGatePolicy,
  EnrolledRepository,
  EnrollmentManifest = std.contract.Sequence [ManifestFields, ManifestInvariants],
}
