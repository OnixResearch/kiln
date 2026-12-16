# Typed Lattice 9-node DAG for Derive-the-World Wave 7:
# Adversarially-Proved Quorum-Attested FastCDC/ABI Hyper-Store —
# multi-builder Ed25519 quorum receipts (quorum.rs), adversarial perturb-check
# + DWARF5 entropy gate (repro_diff.rs), zero-compile .rmeta ABI early cutoff
# (early_cutoff.rs), 5-format #![no_std] auto-canonicalizers (ELF/Mach-O/ar/tar/zip/gzip),
# Ed25519 QUIC FastCDC + Bao delta sync (ALPN /onix/mantle-delta/1), persistent
# incremental Nickel eval-daemon + CatalogLock, and #![no_std] Noble/SpaceWasm
# trust kernel (mantle-store-contract).
#
# Cairn changes:
#   - OnixResearch/mantle/.cairn/changes/derive-world-mantle-hyperstore
#   - OnixResearch/kiln/.cairn/changes/derive-world-mantle-hyperstore
#
# Validate with:
#   nickel typecheck workflows/derive-world-wave7-mantle-hyperstore.ncl
#   nickel export workflows/derive-world-wave7-mantle-hyperstore.ncl >/dev/null
#   lattice import workflows/derive-world-wave7-mantle-hyperstore.ncl
let S = import "./shared_contracts.ncl" in
let Workflow = S.Workflow in
let kiln_dir = "/home/brittonr/git/OnixResearch/kiln" in
let mantle_dir = "/home/brittonr/git/OnixResearch/mantle" in
let make_shell = S.make_shell_in_dir_no_pipe in
let make_merge = S.make_merge in
let make_condition = S.make_condition in
let make_verdict_condition = fun id => S.make_verdict_condition id "WAVE7_VERDICT" in
let prelude =
  "set -eu; GIT_ROOT=\"${ONIX_GIT_ROOT:-/home/brittonr/git}\"; KILN_DIR=\"$GIT_ROOT/OnixResearch/kiln\"; MANTLE_DIR=\"$GIT_ROOT/OnixResearch/mantle\"; OUT_ROOT=\"${DERIVE_WORLD_OUT_ROOT:-/tmp/derive-world}/wave7\"; run_logged() { log=\"$1\"; shift; if ! \"$@\" >\"$log\" 2>&1; then tail -n 80 \"$log\" >&2; exit 1; fi; tail -n 10 \"$log\"; };"
in
let preflight_cmd =
  "%{prelude} rm -rf \"$OUT_ROOT\"; mkdir -p \"$OUT_ROOT\"; cairn change show derive-world-mantle-hyperstore --root \"$MANTLE_DIR\" > \"$OUT_ROOT/mantle-upstream.json\"; cairn change show derive-world-mantle-hyperstore --root \"$KILN_DIR\" > \"$OUT_ROOT/kiln-wave7.json\"; printf 'WAVE7_PREFLIGHT=PASS\\n'"
in
let quorum_perturb_cmd =
  "%{prelude} if (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-quorum-perturb.log\" nix develop \"$MANTLE_DIR\" --command cargo test --locked -p crunch-rust-cache-core -p crunch-rustc-wrapper -- quorum repro_diff canonical_remap) && grep -q 'test result: ok\\.' \"$OUT_ROOT/arm-quorum-perturb.log\"; then printf 'QUORUM_STATUS=ATTESTED\\n' > \"$OUT_ROOT/QUORUM_STATUS.txt\"; else printf 'QUORUM_STATUS=DIVERGED\\n' > \"$OUT_ROOT/QUORUM_STATUS.txt\"; fi; cat \"$OUT_ROOT/QUORUM_STATUS.txt\""
in
let abi_canon_cmd =
  "%{prelude} (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-abi-canon.log\" nix develop \"$MANTLE_DIR\" --command cargo test --locked -p crunch-rust-cache-core -- early_cutoff canonical_elf canonical_macho canonical_ar canonical_tar canonical_zip canonical_gzip canonical_archive); printf 'ARM_ABI_CANON=PASS\\n'"
in
let fastcdc_quic_cmd =
  "%{prelude} (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-fastcdc-quic.log\" nix develop \"$MANTLE_DIR\" --command cargo test --locked -p crunch-delta-core -p crunch-delta -p mantle-store-contract -p crunch-store); printf 'ARM_FASTCDC_QUIC=PASS\\n'"
in
let eval_nostd_kernel_cmd =
  "%{prelude} (cd \"$MANTLE_DIR\" && run_logged \"$OUT_ROOT/arm-eval-nostd-kernel.log\" nix develop \"$MANTLE_DIR\" --command cargo test --locked -p crunch-eval -p crunch-spacewasm-core -p crunch-spacewasm); (cd \"$KILN_DIR\" && run_logged \"$OUT_ROOT/arm-kiln-mantle.log\" nix develop \"$KILN_DIR\" --command cargo test --locked -p kiln-adapter-mantle); printf 'ARM_EVAL_NOSTD_KERNEL=PASS\\n'"
in
let verdict_cmd =
  "%{prelude} for f in \"$OUT_ROOT/mantle-upstream.json\" \"$OUT_ROOT/kiln-wave7.json\" \"$OUT_ROOT/arm-quorum-perturb.log\" \"$OUT_ROOT/QUORUM_STATUS.txt\" \"$OUT_ROOT/arm-abi-canon.log\" \"$OUT_ROOT/arm-fastcdc-quic.log\" \"$OUT_ROOT/arm-eval-nostd-kernel.log\" \"$OUT_ROOT/arm-kiln-mantle.log\"; do test -s \"$f\"; done; grep -q 'QUORUM_STATUS=ATTESTED' \"$OUT_ROOT/QUORUM_STATUS.txt\"; printf 'WAVE7_VERDICT=PASS\\nwave=7\\narms=4/4\\nquorum=ATTESTED\\n' > \"$OUT_ROOT/WAVE7_VERDICT.txt\"; cat \"$OUT_ROOT/WAVE7_VERDICT.txt\""
in
(
  {
    meta = {
      name = "derive-world-wave7-mantle-hyperstore",
      description = "Wave 7 Mantle Hyper-Store DAG: parallel verification of Ed25519 N-of-M quorum receipts + adversarial perturb-check/DWARF5 entropy gate, zero-compile .rmeta ABI early cutoff + 5-format #![no_std] canonicalizers, Ed25519 QUIC FastCDC+Bao delta sync, and persistent Nickel eval-daemon + #![no_std] Noble/SpaceWasm trust kernel.",
      created = "2026-12-15T09:33:00+00:00",
      modified = "2026-12-15T18:22:00+00:00",
    },
    nodes = [
      { id = 0, label = "Preflight Wave 7 Cairn Changes (mantle + kiln)", x = 0, y = 0, input_ports = [{ id = 0, label = "stdin", type_tag = "string" }], output_ports = [{ id = 1, label = "stdout", type_tag = "string" }, { id = 2, label = "stderr", type_tag = "string" }, { id = 3, label = "exit", type_tag = "exitcode" }] },
      { id = 1, label = "Ed25519 Quorum Receipts & Adversarial perturb-check + DWARF5 Gate", x = 360, y = -240, input_ports = [{ id = 4, label = "stdin", type_tag = "string" }], output_ports = [{ id = 5, label = "stdout", type_tag = "string" }, { id = 6, label = "stderr", type_tag = "string" }, { id = 7, label = "exit", type_tag = "exitcode" }] },
      { id = 2, label = "Zero-Compile .rmeta ABI Cutoff & 5-Format #![no_std] Canonicalizers", x = 360, y = -80, input_ports = [{ id = 8, label = "stdin", type_tag = "string" }], output_ports = [{ id = 9, label = "stdout", type_tag = "string" }, { id = 10, label = "stderr", type_tag = "string" }, { id = 11, label = "exit", type_tag = "exitcode" }] },
      { id = 3, label = "Ed25519 QUIC FastCDC + Bao Peer Delta Sync (/onix/mantle-delta/1)", x = 360, y = 80, input_ports = [{ id = 12, label = "stdin", type_tag = "string" }], output_ports = [{ id = 13, label = "stdout", type_tag = "string" }, { id = 14, label = "stderr", type_tag = "string" }, { id = 15, label = "exit", type_tag = "exitcode" }] },
      { id = 4, label = "Persistent Nickel eval-daemon & #![no_std] Noble/SpaceWasm Trust Kernel", x = 360, y = 240, input_ports = [{ id = 16, label = "stdin", type_tag = "string" }], output_ports = [{ id = 17, label = "stdout", type_tag = "string" }, { id = 18, label = "stderr", type_tag = "string" }, { id = 19, label = "exit", type_tag = "exitcode" }] },
      { id = 5, label = "Gate Multi-Builder Ed25519 Quorum (ATTESTED vs DIVERGED)", x = 720, y = -240, input_ports = [{ id = 20, label = "value", type_tag = "any" }], output_ports = [{ id = 21, label = "attested", type_tag = "any" }, { id = 22, label = "diverged", type_tag = "any" }] },
      { id = 6, label = "Collect All 4 Wave 7 Mantle Hyper-Store Arms", x = 1040, y = 0, input_ports = [{ id = 23, label = "quorum_attested", type_tag = "any" }, { id = 24, label = "abi_canon", type_tag = "any" }, { id = 25, label = "fastcdc_quic", type_tag = "any" }, { id = 26, label = "eval_nostd_kernel", type_tag = "any" }], output_ports = [{ id = 27, label = "merged", type_tag = "any" }] },
      { id = 7, label = "Seal Wave 7 Mantle Hyper-Store Verdict", x = 1340, y = 0, input_ports = [{ id = 28, label = "stdin", type_tag = "string" }], output_ports = [{ id = 29, label = "stdout", type_tag = "string" }, { id = 30, label = "stderr", type_tag = "string" }, { id = 31, label = "exit", type_tag = "exitcode" }] },
      { id = 8, label = "Gate WAVE7_VERDICT (PASS vs FAIL)", x = 1640, y = 0, input_ports = [{ id = 32, label = "value", type_tag = "any" }], output_ports = [{ id = 33, label = "pass", type_tag = "any" }, { id = 34, label = "fail", type_tag = "any" }] },
    ],
    edges = [
      { source = 1, target = 4 },
      { source = 1, target = 8 },
      { source = 1, target = 12 },
      { source = 1, target = 16 },
      { source = 5, target = 20 },
      { source = 21, target = 23 },
      { source = 9, target = 24 },
      { source = 13, target = 25 },
      { source = 17, target = 26 },
      { source = 27, target = 28 },
      { source = 29, target = 32 },
    ],
    configs = [
      make_shell 0 kiln_dir preflight_cmd 60,
      make_shell 1 mantle_dir quorum_perturb_cmd 900,
      make_shell 2 mantle_dir abi_canon_cmd 900,
      make_shell 3 mantle_dir fastcdc_quic_cmd 900,
      make_shell 4 mantle_dir eval_nostd_kernel_cmd 900,
      make_condition 5 [
        { label = "attested", predicate = "contains:QUORUM_STATUS=ATTESTED" },
        { label = "diverged", predicate = "contains:QUORUM_STATUS=DIVERGED" },
      ],
      make_merge 6 ["quorum_attested", "abi_canon", "fastcdc_quic", "eval_nostd_kernel"],
      make_shell 7 kiln_dir verdict_cmd 60,
      make_verdict_condition 8,
    ],
    triggers = [],
  }
) | Workflow
