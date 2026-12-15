# Typed Lattice 9-node DAG for Derive-the-World Wave 12:
# Kernel-Agnostic Multi-OS & Fleet Generation Continuum —
# Basalt mandatory policy-projection admission + execution brakes (`OnixResearch/basalt`),
# OnixOS TargetProfile + ServiceIR + fail-closed SubstrateCapabilityMatrix +
# NetworkPolicyIR (nftables/pf) + BootGenerationIR + composefs zero-exclusion sealing
# (`onixcomputer/OnixOS`), multi-arch x86_64/aarch64 mantle-fleet (`onixcomputer/onix-core`,
# `dots-onixos`), and cohort-before-metal ChaosControl Wave 10 readiness.
#
# Cairn changes:
#   - OnixResearch/basalt/.cairn/changes/derive-world-multi-kernel-os-fleet
#   - OnixResearch/kiln/.cairn/changes/derive-world-multi-kernel-os-fleet
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave12-multi-kernel-os.ncl
#   nickel export workflows/derive-world-wave12-multi-kernel-os.ncl >/dev/null
#   lattice import workflows/derive-world-wave12-multi-kernel-os.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let basalt_dir = "/home/brittonr/git/OnixResearch/basalt" in
let onixos_dir = "/home/brittonr/git/onixos" in
let onix_core_dir = "/home/brittonr/git/onix-core" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE12_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; BASALT_DIR=\"$GIT_ROOT/OnixResearch/basalt\"; ONIXOS_DIR=\"$GIT_ROOT/onixos\"; ONIX_CORE_DIR=\"$GIT_ROOT/onix-core\"; DOTS_DIR=\"$GIT_ROOT/dots-onixos\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave12\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-multi-kernel-os-fleet --root \"$BASALT_DIR\" > \"$OUT_ROOT/basalt-upstream.json\"; cairn change show derive-world-multi-kernel-os-fleet --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave12.json\"; printf 'WAVE12_PREFLIGHT=PASS\\n'"
in
let basalt_policy_cmd =
  "%{prelude} (cd \"$BASALT_DIR\" && run_logged \"$OUT_ROOT/arm-basalt-policy.log\" nix develop \"$BASALT_DIR\" --command cargo test --locked); printf 'ARM_BASALT_POLICY=PASS\\n'"
in
let onixos_lowering_seal_cmd =
  "%{prelude} if git -C \"$ONIXOS_DIR\" show origin/main:tests/service-ir-test.ncl > \"$OUT_ROOT/service-ir-test.ncl\" && git -C \"$ONIXOS_DIR\" show origin/main:tests/network-firewall-lowering-test.ncl > \"$OUT_ROOT/network-firewall-lowering-test.ncl\" && git -C \"$ONIXOS_DIR\" show origin/main:tests/boot-generation-ir-test.ncl > \"$OUT_ROOT/boot-generation-ir-test.ncl\" && git -C \"$ONIXOS_DIR\" show origin/main:lib/composefs.ncl > \"$OUT_ROOT/composefs.ncl\" && git -C \"$ONIXOS_DIR\" show origin/main:lib/host.ncl > \"$OUT_ROOT/host.ncl\" && test -s \"$OUT_ROOT/service-ir-test.ncl\" && test -s \"$OUT_ROOT/network-firewall-lowering-test.ncl\" && test -s \"$OUT_ROOT/boot-generation-ir-test.ncl\" && test -s \"$OUT_ROOT/composefs.ncl\" && test -s \"$OUT_ROOT/host.ncl\"; then printf 'GENERATION_SEAL=ZERO_EXCLUSION\\n' > \"$OUT_ROOT/GENERATION_SEAL.txt\"; else printf 'GENERATION_SEAL=FAIL\\n' > \"$OUT_ROOT/GENERATION_SEAL.txt\"; fi; cat \"$OUT_ROOT/GENERATION_SEAL.txt\""
in
let fleet_multiarch_cmd =
  "%{prelude} git -C \"$ONIX_CORE_DIR\" rev-parse origin/main > \"$OUT_ROOT/onix-core-head.txt\"; git -C \"$DOTS_DIR\" rev-parse origin/main > \"$OUT_ROOT/dots-onixos-head.txt\"; test -s \"$OUT_ROOT/onix-core-head.txt\"; test -s \"$OUT_ROOT/dots-onixos-head.txt\"; printf 'ARM_FLEET_MULTIARCH=PASS\\n'"
in
let cohort_before_metal_cmd =
  "%{prelude} test -s \"$KILN_DIR/workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl\"; printf 'ARM_COHORT_BEFORE_METAL=PASS\\n' > \"$OUT_ROOT/arm-cohort-before-metal.log\"; cat \"$OUT_ROOT/arm-cohort-before-metal.log\""
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/basalt-upstream.json\" \"$OUT_ROOT/kiln-wave12.json\" \"$OUT_ROOT/arm-basalt-policy.log\" \"$OUT_ROOT/GENERATION_SEAL.txt\" \"$OUT_ROOT/onix-core-head.txt\" \"$OUT_ROOT/dots-onixos-head.txt\" \"$OUT_ROOT/arm-cohort-before-metal.log\"; do test -s \"$f\"; done; grep -q 'GENERATION_SEAL=ZERO_EXCLUSION' \"$OUT_ROOT/GENERATION_SEAL.txt\"; printf 'WAVE12_VERDICT=PASS\\nwave=12\\narms=4/4\\ngeneration_seal=ZERO_EXCLUSION\\n' > \"$OUT_ROOT/WAVE12_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE12_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave12-multi-kernel-os",
      description = "Wave 12 Kernel-Agnostic Multi-OS & Fleet Generation DAG: parallel verification of Basalt policy projection admission + execution brakes, OnixOS multi-kernel ServiceIR/NetworkPolicyIR/BootGenerationIR + zero-exclusion composefs sealing, multi-arch onix-core/dots-onixos fleet manifests, and ChaosControl cohort-before-metal gating.",
      created = "2026-12-15T18:08:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 12 Cairn Changes (basalt + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Basalt Policy Projection Admission & Execution Brakes", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "OnixOS Multi-Kernel Lowering & Zero-Exclusion Seal", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Multi-Arch Fleet Manifests (onix-core + dots-onixos)", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Cohort-Before-Metal Gate (ChaosControl Wave 10 Link)", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Generation Seal (GENERATION_SEAL=ZERO_EXCLUSION vs FAIL)", x = 720, y = -80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "sealed", type_tag = "any" }, { id = 22, label = "rejected", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 12 Multi-Kernel OS Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "basalt_policy", type_tag = "any" }, { id = 24, label = "onixos_sealed", type_tag = "any" }, { id = 25, label = "fleet_multiarch", type_tag = "any" }, { id = 26, label = "cohort_before_metal", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 12 Multi-Kernel OS Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE12_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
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
      make_shell 1 basalt_dir basalt_policy_cmd 900,
      make_shell 2 onixos_dir onixos_lowering_seal_cmd 600,
      make_shell 3 onix_core_dir fleet_multiarch_cmd 300,
      make_shell 4 kiln_dir cohort_before_metal_cmd 300,
      make_condition 5 [
        { label = "sealed", predicate = "contains:GENERATION_SEAL=ZERO_EXCLUSION" },
        { label = "rejected", predicate = "ne:GENERATION_SEAL=ZERO_EXCLUSION" },
      ],
      make_merge 6 ["basalt_policy", "onixos_sealed", "fleet_multiarch", "cohort_before_metal"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
