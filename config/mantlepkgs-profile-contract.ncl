let Positive =
  std.contract.from_predicate (fun value =>
    std.is_number value && std.number.is_integer value && value > 0
  )
in
let Blake3 =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.is_match "^[0-9a-f]{64}$" value
  )
in
let ExactRevision =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && (std.string.is_match "^[0-9a-f]{40}$" value || std.string.is_match "^[0-9a-f]{64}$" value)
  )
in
let RelativePath =
  std.contract.from_predicate (fun value =>
    std.is_string value
    && std.string.is_match "^[^/].*" value
    && !std.string.is_match "(^|/)\\.\\.?(/|$)" value
    && !std.string.is_match "//" value
  )
in
let Exact = fun expected => std.contract.from_predicate (fun value => value == expected) in
let ProfileContract = {
  schema | Exact "kiln.mantlepkgs-profile.v1",
  provider_profile_id | Exact "mantlepkgs-v1",
  manifest_schema | Exact "mantlepkgs-manifest-v1",
  catalog_schema | Exact "mantlepkgs-catalog-v1",
  conversion_mode | Exact "recompute-blake3-v1",
  source_policy_mode | Exact "source-bundle-required-v1",
  target_store_prefix | Exact "/mantle/store",
  nixpkgs_revision | ExactRevision,
  nixpkgs_lock_digest_blake3 | Blake3,
  catalog_lock_path | RelativePath,
  translation_policy_path | RelativePath,
  translation_policy_blake3 | Blake3,
  execution_profile_path | RelativePath,
  execution_profile_blake3 | Blake3,
  core_manifest_path | RelativePath,
  core_manifest_blake3 | Blake3,
  core_catalog_identity_blake3 | Blake3,
  limits
    | {
      max_selectors | Positive,
      max_graph_nodes | Positive,
      max_graph_bytes | Positive,
      max_source_requirements | Positive,
      max_artifact_bytes | Positive,
      timeout_milliseconds | Positive,
    },
  required_non_claims
    | Exact [
      "not-nix-source-translation",
      "not-nix-evaluator-parity",
      "not-full-nixpkgs-coverage",
      "not-package-correctness",
      "not-reproducibility",
      "not-bootstrap-parity",
      "not-release-eligibility",
    ],
}
in
{
  Profile = ProfileContract,
}
