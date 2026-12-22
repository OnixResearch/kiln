let NonEmpty =
  std.contract.from_predicate (fun value =>
    std.is_string value && std.string.length value > 0
  )
in
let Profile = {
  id | NonEmpty,
  role | NonEmpty,
  source_revision | NonEmpty,
  capabilities | Array NonEmpty,
  unsupported_capabilities | Array NonEmpty,
  authority_boundary | NonEmpty,
}
in
{
  profiles | Array Profile = [
    {
      id = "radicle-source-v1",
      role = "source",
      source_revision = "0a5924dd2092243a0fe5df94d43008f0402e46f6",
      capabilities = ["discover", "resolve_exact", "acquire", "observe_identity"],
      unsupported_capabilities = ["network", "credentials", "signing", "mutation", "collaboration", "remote_availability", "history_trust"],
      authority_boundary = "Radicle supplies local signed-reference facts; Kiln owns exact request admission, bounded acquisition, and canonical tree identity",
    },
    {
      id = "radicle-status-v2",
      role = "status",
      source_revision = "crates.io:sha256:8a6b295464ff130975fc151feb8aef4d6fd22ddd1da2a5a2a561f283c7abd41e",
      capabilities = ["publish", "observe", "reconcile"],
      unsupported_capabilities = ["canonical_ci_state", "collaboration", "merge", "network_peer", "remote_visibility"],
      authority_boundary = "Radicle owns local COB storage and signatures; Kiln owns CI state, exact revision binding, target admission, and pinned single-writer policy",
    },
    {
      id = "radicle-patch-review-v1",
      role = "collaboration_mutation",
      source_revision = "crates.io:sha256:8a6b295464ff130975fc151feb8aef4d6fd22ddd1da2a5a2a561f283c7abd41e",
      capabilities = ["review", "observe", "reconcile"],
      unsupported_capabilities = ["patch_create", "patch_close", "patch_merge", "history_rewrite", "network_peer", "remote_visibility"],
      authority_boundary = "Radicle owns local patch COB storage; Kiln owns declared review payloads, exact-head admission, and canonical CI state",
    },
    {
      id = "pijul-source-v1",
      role = "source",
      source_revision = "crates.io:sha256:8a4fc27aa81ee061310d57fce2df9cc45f3149ddb00bdfab2b816beb0359b13d",
      capabilities = ["discover", "resolve_exact", "acquire", "observe_identity"],
      unsupported_capabilities = ["credentials", "collaboration", "triggers", "status_publication", "mutation", "remote_availability", "history_trust"],
      authority_boundary = "Pijul owns native repository observations; Kiln owns bounded source admission and canonical byte identity",
    },
    {
      id = "nix-eval-jobs-v1",
      role = "discovery",
      source_revision = "a0cd02231c58974a6b5aaa3712069b071047162e",
      capabilities = ["discover", "observe", "cancel", "reconcile", "gc_root_handoff"],
      unsupported_capabilities = ["build", "cache_truth", "floating_source", "onix_nix", "release"],
      authority_boundary = "nix-eval-jobs owns evaluator observations; Kiln owns task admission, CI state, and build dispatch",
    },
    {
      id = "onix-nix-eval-v1",
      role = "discovery",
      source_revision = "9f1553afabd95f9f59951f5c946e86005af7196a",
      capabilities = ["discover", "observe", "cancel", "reconcile", "gc_root_handoff", "nickel_wasm"],
      unsupported_capabilities = ["build", "cache_truth", "floating_source", "automatic_selection", "plugin_fallback", "release"],
      authority_boundary = "OnixOS owns the frozen Nickel fixture; Onix providers supply measured evaluator/plugin facts; Kiln owns exact cohort admission, task mapping and CI state",
    },
    {
      id = "mantle-build-v1",
      role = "build",
      source_revision = "d75158b00b080535f2ffea12430665ca3d57ea82",
      capabilities = ["dispatch", "observe", "cancel", "read_logs", "reconcile", "products", "metrics"],
      unsupported_capabilities = ["merge", "release"],
      authority_boundary = "Mantle owns build and cache observations; Kiln owns CI state only",
    },
    {
      id = "mantlepkgs-v1",
      role = "package_catalog",
      source_revision = "b7c2ada94fe99c15b0dbcf4d11fd7850b957a436",
      capabilities = ["validate", "generate", "verify", "plan", "prepare_sources", "build", "domain_compose"],
      unsupported_capabilities = ["nix_evaluator_parity", "full_nixpkgs_coverage", "reproducibility", "release_eligibility"],
      authority_boundary = "Mantlepkgs keeps Nix strictly at the explicit producer boundary; Kiln consumes verified /mantle/store catalogs and owns CI/deployment admission",
    },
    {
      id = "lattice-workflow-v1",
      role = "workflow",
      source_revision = "5c9902f777412296c13e2347e45b3bede335b828",
      capabilities = ["dispatch", "completion", "cancel"],
      unsupported_capabilities = ["build_truth", "merge"],
      authority_boundary = "Lattice owns workflow execution; Kiln owns CI state only",
    },
    {
      id = "aspen-runtime-v2",
      role = "runtime",
      source_revision = "3fc6b73dbffe105eb9bc6ad5a901c642823772b8",
      capabilities = ["service_hosting", "durable_state", "content_store", "bounded_execution", "transport", "time", "scheduling", "evidence"],
      unsupported_capabilities = ["ci_state", "provider_success", "release", "sandboxing", "exact_once_delivery"],
      authority_boundary = "Aspen owns admitted runtime mechanisms; Kiln owns CI commands, events, policy, provider selection, and outcomes",
    },
    {
      id = "valence-evidence-v1",
      role = "evidence",
      source_revision = "b37177bbdd9ca0665412e6600f401e5cb54908d2",
      capabilities = ["projection"],
      unsupported_capabilities = ["behavioral_proof", "release"],
      authority_boundary = "Valence owns evidence identity and linkage; Kiln owns CI state only",
    },
    {
      id = "cairn-gate-v1",
      role = "gate",
      source_revision = "15f00875562025e7ea7e0d1f4af24d1a2e2ac06f",
      capabilities = ["evaluate"],
      unsupported_capabilities = ["ci_state", "merge", "release_execution"],
      authority_boundary = "Cairn owns lifecycle gate meaning; Kiln owns candidate identity, process policy, gate composition, and CI state",
    },
    {
      id = "choregraph-intake-v1",
      role = "machine_intake",
      source_revision = "2afbafb266c60530ae05a6862eb06ace72ae787a",
      capabilities = ["validate_machine"],
      unsupported_capabilities = ["execute", "authorize"],
      authority_boundary = "Choregraph owns graph decisions; provider shells own execution",
    },
  ],
}
