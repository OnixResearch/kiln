# Enrolled Fleet Convergence Kamacite-Backbone Pipeline DAG (6-Stage Closed Loop):
#   vein-drift-fix -> vein-consolidate -> compiler-lab-batch-audit
#     -> kamacite-evidence-chain -> octet-pr-gate -> mneme-publish
#
# r[impl kiln.merge_train.fleet_convergence]
#
# Vendored and adapted to Kiln's zero-Python / zero-POSIX Nushell workflow standard
# from upstream `OnixResearch/vein` (`workflows/fleet-convergence.ncl`):
#   upstream_commit = 63e4a9008b6b2ad82050c88a89796ecb95ef5be5
#   upstream_blake3 = 90488d1cfec4d51fd50c24f976b870cb634014fb5b7115a61802f5beb801a256
#
# Declarative repository enrollment manifest:
#   config/vein-fleet-convergence-enrollment.ncl (all 14 enrolled Kiln repositories)
#
# Validate:
#   nickel typecheck workflows/vein-fleet-convergence.ncl
#   nickel export --format json workflows/vein-fleet-convergence.ncl
#   lattice import --check workflows/vein-fleet-convergence.ncl
# Run:
#   lattice run vein-fleet-convergence --allow-local-effects \
#     --env VEIN_REPOS="$HOME/git/OnixResearch/kiln" \
#     --env VEIN_OUT=target/vein-fleet-convergence
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let shell_node = fun n name =>
  {
    id = n,
    label = name,
    x = (n - 1) * 260,
    y = 0,
    input_ports = [{ id = 10 * n, label = "stdin", type_tag = "string" }],
    output_ports = [
      { id = 10 * n + 1, label = "stdout", type_tag = "string" },
      { id = 10 * n + 2, label = "stderr", type_tag = "string" },
      { id = 10 * n + 3, label = "exit", type_tag = "exitcode" },
    ],
  }
in
let chain = fun from to => { source = 10 * from + 1, target = 10 * to } in
let convergence_env = [
  { key = "VEIN_BIN", value = "vein" },
  { key = "COMPILER_LAB_BIN", value = "compiler-lab" },
  { key = "KAMACITE_BIN", value = "kamacite-validate" },
  { key = "OCTET_BIN", value = "cargo octet" },
  { key = "MNEME_BIN", value = "mneme" },
  { key = "MNEME_VAULT", value = "" },
  { key = "MNEME_USE_MINER", value = "1" },
  { key = "MNEME_SCOPE", value = "project:onix-engineering" },
  { key = "MNEME_BASE_REV", value = "" },
  { key = "MNEME_IDEMPOTENCY_KEY", value = "vein-fleet-convergence" },
  { key = "VEIN_REPOS", value = "." },
  { key = "VEIN_OUT", value = "target/vein-fleet-convergence" },
  { key = "VEIN_BASE_REV", value = "" },
  { key = "VEIN_RESPECT_KILN_CLAIMS", value = "1" },
  { key = "VEIN_SHARED_CRATE", value = "" },
  { key = "VEIN_AUTO_APPLY", value = "0" },
  { key = "VEIN_CERT_PATH", value = "" },
  { key = "VEIN_REQUIRE_CERT", value = "1" },
  { key = "VEIN_REQUIRE_OCTET", value = "1" },
  { key = "VEIN_ENROLLMENT_MANIFEST", value = "config/vein-fleet-convergence-enrollment.ncl" },
  { key = "VEIN_UPSTREAM_COMMIT", value = "63e4a9008b6b2ad82050c88a89796ecb95ef5be5" },
  {
    key = "VEIN_UPSTREAM_BLAKE3",
    value = "90488d1cfec4d51fd50c24f976b870cb634014fb5b7115a61802f5beb801a256",
  },
]
in
let nu_stage = fun id timeout script =>
  S.make_shell id "nu -c '%{script}'" timeout true
  & { env = convergence_env }
in
let vein_drift_fix = 1 in
let vein_consolidate = 2 in
let compiler_lab_batch_audit = 3 in
let kamacite_evidence_chain = 4 in
let octet_pr_gate = 5 in
let mneme_publish = 6 in
let drift_fix_nu = m%%"
let repos = (($env.VEIN_REPOS? | default "") | split row " " | where {|r| ($r | str trim | is-not-empty) });
if ($repos | is-empty) { error make { msg: "vein-drift-fix: VEIN_REPOS is empty" } };
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
mut args = ["--fix-all-drift", "--json", "--emit-lean-certs", ($out_dir | path join "RustNickelEquivCerts.lean")];
let base_rev = ($env.VEIN_BASE_REV? | default "");
if ($base_rev | is-not-empty) { $args = ($args | append ["--diff-base", $base_rev]) };
if (($env.VEIN_AUTO_APPLY? | default "0") == "1") { $args = ($args | append ["--apply"]) };
if (($env.VEIN_RESPECT_KILN_CLAIMS? | default "1") == "1") { $args = ($args | append ["--respect-kiln-claims"]) };
$args = ($args | append $repos);
let vein_bin = ($env.VEIN_BIN? | default "vein");
let report = (^$vein_bin ...$args);
let out_file = ($out_dir | path join "drift-fix.json");
$report | save --force $out_file;
print $"vein_drift_fix=($out_file)"
"%%
in
let consolidate_nu = m%%"
let repos = (($env.VEIN_REPOS? | default "") | split row " " | where {|r| ($r | str trim | is-not-empty) });
if ($repos | is-empty) { error make { msg: "vein-consolidate: VEIN_REPOS is empty" } };
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
mut args = ["--consolidate-algo-equiv", "--inline-private", "--adopt-drift", "--auto-rustfmt", "--json"];
let base_rev = ($env.VEIN_BASE_REV? | default "");
if ($base_rev | is-not-empty) { $args = ($args | append ["--diff-base", $base_rev]) };
let shared_crate = ($env.VEIN_SHARED_CRATE? | default "");
if ($shared_crate | is-not-empty) { $args = ($args | append ["--shared-crate-name", $shared_crate]) };
if (($env.VEIN_AUTO_APPLY? | default "0") == "1") { $args = ($args | append ["--apply"]) };
if (($env.VEIN_RESPECT_KILN_CLAIMS? | default "1") == "1") { $args = ($args | append ["--respect-kiln-claims"]) };
$args = ($args | append $repos);
let vein_bin = ($env.VEIN_BIN? | default "vein");
let report = (^$vein_bin ...$args);
let out_file = ($out_dir | path join "consolidate.json");
$report | save --force $out_file;
print $"vein_consolidate=($out_file)"
"%%
in
let compiler_lab_nu = m%%"
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
let rn_cert = ($out_dir | path join "RustNickelEquivCerts.lean");
let cert_path = ($env.VEIN_CERT_PATH? | default "");
mut cert_args = [];
if ($cert_path | is-not-empty) and ($cert_path | path exists) {
  $cert_args = ($cert_args | append ["--cert", $cert_path])
};
if ($rn_cert | path exists) and ($rn_cert != $cert_path) {
  $cert_args = ($cert_args | append ["--cert", $rn_cert])
};
let require_cert = (($env.VEIN_REQUIRE_CERT? | default "1") == "1");
let compiler_lab_bin = ($env.COMPILER_LAB_BIN? | default "compiler-lab");
let has_bin = ((which $compiler_lab_bin | is-not-empty) or ($compiler_lab_bin | path exists));
if ($cert_args | is-not-empty) {
  if $has_bin {
    let audit = (^$compiler_lab_bin validate vein-equiv ...$cert_args --out ($out_dir | path join "compiler-lab-batch-work") --json);
    let out_file = ($out_dir | path join "compiler-lab-audit.json");
    $audit | save --force $out_file;
    print $"compiler_lab_batch_audit=($out_file)"
  } else if $require_cert {
    error make { msg: $"compiler-lab-batch-audit: ($compiler_lab_bin) not found on PATH with VEIN_REQUIRE_CERT=1" }
  } else {
    print "compiler_lab_batch_audit=skipped"
  }
} else if $require_cert {
  error make { msg: "compiler-lab-batch-audit: no Lean certificate found with VEIN_REQUIRE_CERT=1" }
} else {
  print "compiler_lab_batch_audit=skipped"
}
"%%
in
let kamacite_nu = m%%"
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
let cert_path = ($env.VEIN_CERT_PATH? | default "");
let rn_cert = ($out_dir | path join "RustNickelEquivCerts.lean");
let primary_cert = if ($cert_path | is-not-empty) and ($cert_path | path exists) {
  $cert_path
} else if ($rn_cert | path exists) {
  $rn_cert
} else {
  ""
};
let require_cert = (($env.VEIN_REQUIRE_CERT? | default "1") == "1");
let kamacite_bin = ($env.KAMACITE_BIN? | default "kamacite-validate");
let has_bin = ((which $kamacite_bin | is-not-empty) or ($kamacite_bin | path exists));
if ($primary_cert | is-not-empty) and $has_bin {
  let out_file = ($out_dir | path join "kamacite-evidence.json");
  mut args = ["validate-vein-proof-cert", "--cert", $primary_cert, "--summary", ($out_dir | path join "consolidate.json"), "--out", $out_file];
  let audit_file = ($out_dir | path join "compiler-lab-audit.json");
  if ($audit_file | path exists) { $args = ($args | append ["--compiler-lab-audit", $audit_file]) };
  ^$kamacite_bin ...$args;
  print $"kamacite_evidence_chain=($out_file)"
} else if $require_cert {
  error make { msg: $"kamacite-evidence-chain: cert or ($kamacite_bin) unavailable with VEIN_REQUIRE_CERT=1" }
} else {
  print "kamacite_evidence_chain=skipped"
}
"%%
in
let octet_gate_nu = m%%"
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
let octet_spec = ($env.OCTET_BIN? | default "cargo octet");
let parts = ($octet_spec | split row " " | where {|p| ($p | str trim | is-not-empty) });
let cmd = ($parts | first);
let prefix_args = ($parts | skip 1);
let avail = if ($octet_spec == "cargo octet") {
  (which cargo | is-not-empty) and (which cargo-octet | is-not-empty)
} else {
  (which $cmd | is-not-empty) or ($cmd | path exists)
};
let require_octet = (($env.VEIN_REQUIRE_OCTET? | default "1") == "1");
if $avail {
  mut args = ($prefix_args | append ["seams", "--algo-equiv", "--semantic-drift", "--fail-on-weaker-drift", "--json"]);
  let base_rev = ($env.VEIN_BASE_REV? | default "");
  if ($base_rev | is-not-empty) { $args = ($args | append ["--diff-base", $base_rev]) };
  let report = (^$cmd ...$args);
  let out_file = ($out_dir | path join "octet-pr-gate.json");
  $report | save --force $out_file;
  print $"octet_pr_gate=($out_file)"
} else if $require_octet {
  error make { msg: $"octet-pr-gate: ($octet_spec) not found on PATH with VEIN_REQUIRE_OCTET=1" }
} else {
  print "octet_pr_gate=skipped"
}
"%%
in
let mneme_publish_nu = m%%"
let out_dir = ($env.VEIN_OUT? | default "target/vein-fleet-convergence");
mkdir $out_dir;
let consolidate_file = ($out_dir | path join "consolidate.json");
let drift_file = ($out_dir | path join "drift-fix.json");
let kamacite_file = ($out_dir | path join "kamacite-evidence.json");
let audit_file = ($out_dir | path join "compiler-lab-audit.json");
if not (($consolidate_file | path exists) or ($drift_file | path exists) or ($kamacite_file | path exists) or ($audit_file | path exists)) {
  print "mneme_publish=skipped";
  return
};
let hash_file = {|path|
  if not ($path | path exists) {
    ""
  } else if (which b3sum | is-not-empty) {
    (^b3sum --no-names $path | str trim)
  } else {
    ""
  }
};
let kamacite_path = if ($kamacite_file | path exists) { $kamacite_file } else { "" };
let kamacite_b3 = (do $hash_file $kamacite_path);
let audit_path = if ($audit_file | path exists) { $audit_file } else { "" };
let audit_b3 = (do $hash_file $audit_path);
{
  kamacite_receipt_path: $kamacite_path,
  kamacite_receipt_blake3: $kamacite_b3,
  compiler_lab_audit_path: $audit_path,
  compiler_lab_audit_blake3: $audit_b3,
} | to json -r | save --force ($out_dir | path join "mneme-provenance.json");
let repos = (($env.VEIN_REPOS? | default "") | split row " " | where {|r| ($r | str trim | is-not-empty) });
let vein_bin = ($env.VEIN_BIN? | default "vein");
let mneme_bin = ($env.MNEME_BIN? | default "mneme");
let mneme_vault = ($env.MNEME_VAULT? | default "");
let mneme_scope = ($env.MNEME_SCOPE? | default "project:onix-engineering");
let mneme_base_rev = ($env.MNEME_BASE_REV? | default "");
let mneme_key = ($env.MNEME_IDEMPOTENCY_KEY? | default "vein-fleet-convergence");
let use_miner = (($env.MNEME_USE_MINER? | default "1") == "1");
let has_vein = ((which $vein_bin | is-not-empty) or ($vein_bin | path exists));
let has_mneme = ((which $mneme_bin | is-not-empty) or ($mneme_bin | path exists));
mut repo_flags = [];
let base_rev = ($env.VEIN_BASE_REV? | default "");
if ($base_rev | is-not-empty) { $repo_flags = ($repo_flags | append ["--diff-base", $base_rev]) };
if (($env.VEIN_RESPECT_KILN_CLAIMS? | default "1") == "1") { $repo_flags = ($repo_flags | append ["--respect-kiln-claims"]) };
$repo_flags = ($repo_flags | append $repos);
if $use_miner {
  let miner_out = ($out_dir | path join "mneme-miner.json");
  if ($repos | is-not-empty) and $has_vein {
    ^$vein_bin --consolidate-algo-equiv --emit-mneme-miner $miner_out --scope $mneme_scope --base-rev $mneme_base_rev --idempotency-key $mneme_key ...$repo_flags | ignore
  };
  if not ($miner_out | path exists) {
    print "mneme_publish=skipped";
    return
  };
  if ($mneme_vault | is-not-empty) and $has_mneme {
    let commit_out = ($out_dir | path join "mneme-commit.json");
    let committed = (^$mneme_bin workspace commit $mneme_vault $miner_out);
    $committed | save --force $commit_out;
    print $"mneme_publish=committed:($commit_out)"
  } else {
    print $"mneme_publish=emitted:($miner_out)"
  }
} else {
  let epistemic_out = ($out_dir | path join "mneme-epistemic.json");
  if ($repos | is-not-empty) and $has_vein {
    ^$vein_bin --consolidate-algo-equiv --emit-mneme $epistemic_out --scope $mneme_scope --base-rev $mneme_base_rev --idempotency-key $mneme_key ...$repo_flags | ignore
  };
  if not ($epistemic_out | path exists) {
    print "mneme_publish=skipped";
    return
  };
  if ($mneme_vault | is-not-empty) and $has_mneme {
    let commit_out = ($out_dir | path join "mneme-commit.json");
    let committed = (^$mneme_bin workspace commit $mneme_vault $epistemic_out);
    $committed | save --force $commit_out;
    print $"mneme_publish=committed:($commit_out)"
  } else {
    print $"mneme_publish=emitted:($epistemic_out)"
  }
}
"%%
in
({
  meta = {
    name = "vein-fleet-convergence",
    description = "Enrolled 6-stage Kamacite-backbone fleet convergence DAG vendored from OnixResearch/vein workflows/fleet-convergence.ncl (commit 63e4a9008b6b2ad82050c88a89796ecb95ef5be5): unified Lean 4 drift repair (vein-drift-fix), proof-carrying algorithmic consolidation (vein-consolidate), single-process multi-cert compiler-lab 3-axiom pure-kernel batch audit (compiler-lab-batch-audit), cryptographically chained Kamacite Preserves/Valence receipt emission (kamacite-evidence-chain), cargo-octet seams --fail-on-weaker-drift PR gate (octet-pr-gate), and epistemic Mneme publication (mneme-publish) across all 14 enrolled Kiln repositories.",
    created = "2026-12-15T00:00:00Z",
    modified = "2026-12-28T00:00:00Z",
  },
  nodes = [
    shell_node vein_drift_fix "vein-drift-fix",
    shell_node vein_consolidate "vein-consolidate",
    shell_node compiler_lab_batch_audit "compiler-lab-batch-audit",
    shell_node kamacite_evidence_chain "kamacite-evidence-chain",
    shell_node octet_pr_gate "octet-pr-gate",
    shell_node mneme_publish "mneme-publish",
  ],
  edges = [
    chain vein_drift_fix vein_consolidate,
    chain vein_consolidate compiler_lab_batch_audit,
    chain compiler_lab_batch_audit kamacite_evidence_chain,
    chain kamacite_evidence_chain octet_pr_gate,
    chain octet_pr_gate mneme_publish,
  ],
  configs = [
    nu_stage vein_drift_fix 1800 drift_fix_nu,
    nu_stage vein_consolidate 3600 consolidate_nu,
    nu_stage compiler_lab_batch_audit 1800 compiler_lab_nu,
    nu_stage kamacite_evidence_chain 1800 kamacite_nu,
    nu_stage octet_pr_gate 1800 octet_gate_nu,
    nu_stage mneme_publish 1800 mneme_publish_nu,
  ],
  triggers = [
    {
      id = "vein-fleet-convergence-6h",
      workflow_name = "vein-fleet-convergence",
      enabled = true,
      kind = "schedule",
      webhook_method = "",
      webhook_path = "",
      webhook_content_types = [],
      auth_kind = "none",
      auth_provider = "",
      auth_key = "",
      auth_field = [],
      auth_header = "",
      schedule_interval_secs = 21600,
      schedule_next_run_epoch_ms = 0,
      schedule_missed_run_policy = "skip",
      input_bindings = [],
      overlap_policy = "forbid",
      idempotency_policy = "none",
      idempotency_json_pointer = "",
    },
  ],
}
) | Workflow
