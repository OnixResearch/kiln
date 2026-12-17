# Typed Lattice 9-node DAG for Derive-the-World Wave 15:
# Zero-Trust P2P Nix/Mantle Builder Pool (fzakaria/potluck adaptation) —
# dynamic build-hook + builders-use-substitutes = true + N-of-M quorum admission
# (`crunch-nix-gateway-core::build_hook`, `mantle-p2p-hook` binary + `p2p_hook_runtime` E2E),
# stateless speed-normalized decaying-credit + `built_by` cache-warmth scheduler
# (`crunch-remote-core::p2p_pool`), relay-first Iroh NAT dialer + 2s liveness eviction +
# 10m single-use link codes + live Iroh ALPN transport (`kiln-adapter-iroh::{nat_dialer,p2p_pool_transport}`,
# `p2p_pool_iroh_e2e`) + `kiln pool` CLI (`onix-kiln-cli`), `#![no_std]` lending caps &
# equivocation quarantine (`kiln-fleet-core::p2p_builder_pool`), and `onix-core` NixOS Clan
# cgroup-capped `p2p-builder-pool` module.
#
# Cairn changes:
#   - OnixResearch/mantle/.cairn/changes/derive-world-p2p-builder-pool
#   - OnixResearch/kiln/.cairn/changes/derive-world-p2p-builder-pool
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave15-p2p-builder-pool.ncl
#   nickel export workflows/derive-world-wave15-p2p-builder-pool.ncl >/dev/null
#   lattice import workflows/derive-world-wave15-p2p-builder-pool.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let onix_core_dir = "/home/brittonr/git/onix-core" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE15_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; MANTLE_DIR=\"$GIT_ROOT/OnixResearch/mantle\"; ONIX_CORE_DIR=\"$GIT_ROOT/onix-core\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave15\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-p2p-builder-pool --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-wave15.json\"; cairn change show derive-world-p2p-builder-pool --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave15.json\"; printf 'WAVE15_PREFLIGHT=PASS\\n'"
in
let mantle_hook_pool_cmd =
  "%{prelude} (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-mantle-hook-pool.log\" nix develop \"$MANTLE_DIR\" --command bash -lc 'set -euo pipefail; cargo test --locked -p crunch-nix-gateway-core -p crunch-remote-core -- build_hook p2p_pool; cargo build --locked -p crunch-nix-gateway --bin mantle-p2p-hook; cargo test --locked -p crunch-nix-gateway --test p2p_hook_runtime'); printf 'ARM_MANTLE_HOOK_POOL=PASS\\n'"
in
let kiln_nat_dialer_cmd =
  "%{prelude} (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-nat-dialer.log\" nix develop \"$KILN_DIR\" --command bash -lc 'set -euo pipefail; cargo test --locked -p kiln-adapter-iroh --lib -- nat_dialer p2p_pool_transport; cargo test --locked -p kiln-adapter-iroh --test p2p_pool_iroh_e2e; cargo test --locked -p onix-kiln-cli --bin kiln -- pool::tests'); printf 'ARM_KILN_NAT_DIALER=PASS\\n'"
in
let kiln_fleet_quarantine_cmd =
  "%{prelude} if (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-fleet-quarantine.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-fleet-core -- p2p_builder_pool) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-kiln-fleet-quarantine.log\"; then printf 'EQUIVOCATION_GUARD=ENFORCED\\n' > \"$OUT_ROOT/EQUIVOCATION_GUARD.txt\"; else printf 'EQUIVOCATION_GUARD=BYPASSED\\n' > \"$OUT_ROOT/EQUIVOCATION_GUARD.txt\"; fi; cat \"$OUT_ROOT/EQUIVOCATION_GUARD.txt\""
in
let onix_core_module_cmd =
  "%{prelude} (cd \"$ONIX_CORE_DIR\" && run_logged \"$OUT_ROOT/arm-onix-core-module.log\" nix develop \"$KILN_DIR\" --command bash -lc 'set -euo pipefail; nix-instantiate --parse modules/p2p-builder-pool/default.nix >/dev/null; nix-instantiate --parse modules/default.nix >/dev/null; nickel typecheck modules/p2p-builder-pool/schema.ncl; nickel export modules/p2p-builder-pool/schema.ncl >/dev/null; grep -q \"p2p-builder-pool\" modules/default.nix; printf \"ONIX_CORE_MODULE=OK\\n\"'); printf 'ARM_ONIX_CORE_MODULE=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/mantle-wave15.json\" \"$OUT_ROOT/kiln-wave15.json\" \"$OUT_ROOT/arm-mantle-hook-pool.log\" \"$OUT_ROOT/arm-kiln-nat-dialer.log\" \"$OUT_ROOT/arm-kiln-fleet-quarantine.log\" \"$OUT_ROOT/EQUIVOCATION_GUARD.txt\" \"$OUT_ROOT/arm-onix-core-module.log\"; do test -s \"$f\"; done; grep -q 'EQUIVOCATION_GUARD=ENFORCED' \"$OUT_ROOT/EQUIVOCATION_GUARD.txt\"; printf 'WAVE15_VERDICT=PASS\\nwave=15\\narms=4/4\\nequivocation_guard=ENFORCED\\n' > \"$OUT_ROOT/WAVE15_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE15_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave15-p2p-builder-pool",
      description = "Wave 15 Zero-Trust P2P Builder Pool (Potluck adaptation) DAG: verifies Mantle build-hook wire/quorum admission, mantle-p2p-hook runtime binary E2E & built_by credit scheduler, Kiln relay-first NAT Iroh dialer + live Iroh ALPN transport E2E + kiln pool CLI + #![no_std] lending caps & equivocation quarantine, and onix-core Clan NixOS cgroup-capped builder-pool module.",
      created = "2026-12-16T21:05:00+00:00",
      modified = "2026-12-17T02:50:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 15 Cairn Changes (mantle + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Mantle mantle-p2p-hook Runtime Binary, Quorum Admission & built_by Credit Scheduler", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Kiln Iroh NAT Dialer, Live ALPN Pool Transport E2E & kiln pool CLI", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Kiln #![no_std] Lending Caps & Bit-for-Bit Equivocation Quarantine", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "onix-core Clan/NixOS Cgroup-Capped p2p-builder-pool Module", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Equivocation Quarantine (ENFORCED vs BYPASSED)", x = 720, y = 80, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "enforced", type_tag = "any" }, { id = 22, label = "bypassed", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 15 P2P Builder Pool Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "mantle_hook_pool", type_tag = "any" }, { id = 24, label = "kiln_nat_dialer", type_tag = "any" }, { id = 25, label = "equivocation_enforced", type_tag = "any" }, { id = 26, label = "onix_core_module", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 15 P2P Builder Pool Verdict", x = 1360, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE15_VERDICT (PASS vs FAIL)", x = 1660, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 23 },
      { source = 9, target = 24 },
      { source = 13, target = 20 },
      { source = 21, target = 25 },
      { source = 17, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 mantle_dir mantle_hook_pool_cmd 600,
      make_shell 2 kiln_dir kiln_nat_dialer_cmd 600,
      make_shell 3 kiln_dir kiln_fleet_quarantine_cmd 600,
      make_shell 4 onix_core_dir onix_core_module_cmd 120,
      make_condition 5 [
        { label = "enforced", predicate = "contains:EQUIVOCATION_GUARD=ENFORCED" },
        { label = "bypassed", predicate = "contains:EQUIVOCATION_GUARD=BYPASSED" },
      ],
      make_merge 6 ["mantle_hook_pool", "kiln_nat_dialer", "equivocation_enforced", "onix_core_module"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
