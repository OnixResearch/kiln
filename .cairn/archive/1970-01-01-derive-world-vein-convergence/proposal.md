## Why

Waves 0–5 establish purely functional derivations across Mantle, Kiln, Cairn, Mneme, OnixOS, Aspen, Noble, Campaign, and Lattice — yet floating tips still rely on syntactic formatters/linters rather than proof-carrying semantic convergence, early cutoff is purely syntactic, Rust-vs-Nickel contracts lack formal equivalence proofs at merge time, and swarm merges can still accumulate copy-paste debt.

`OnixResearch/vein` (`3bf59aa`, Wave 40) already provides Lean-4-proved idempotent refactoring (`VeinAcyclicity.lean`, `VeinAlgoEquivSound.lean`, `VeinAntiUnifySound.lean`, `VeinEditsAndScanner.lean`, `VeinRatchetAndCalls.lean`), `--fix-all-drift` / `--consolidate-algo-equiv`, Rust↔Nickel formal equivalence (`nickel_rust_equiv.rs`), 3-tier structural fingerprints (`ratchet.rs`), cross-repo `FleetLeafIndex` with `--respect-kiln-claims`, Kamacite audit chains, `compiler-lab` MIR batch audits, and Mneme v2/v3 epistemic tombstones (`mneme.rs`). Wiring `vein` into Kiln completes **Wave 6: Proof-Carrying Self-Converging Codebases**.

## What Changes

- Consume upstream `OnixResearch/vein/.cairn/changes/derive-world-vein-convergence` across Kiln's Derivation Replay Train, Recipe Distiller, Campaign frontier, Cairn evidence transfer, and Mneme convergence loop:
  1. Float `vein --fix-all-drift --consolidate-algo-equiv --respect-kiln-claims` as formally terminating, idempotent tip derivations emitting `EquivCerts.lean`, `RustNickelEquivCerts.lean`, and Kamacite receipts.
  2. Feed Vein's `EquivCerts.lean` + `strict_blake3`/`literal_blake3`/`shape_blake3` fingerprints into `campaign` CAS frontier collapse and Cairn `revision-classification.ncl` qualified evidence transfer.
  3. Wire `vein`'s capture-avoiding anti-unifier (`--parameterize`, `--parameterize-closures`) into Kiln's Recipe Distiller to compress multi-file agent diffs.
  4. Enforce `--fail-on-weaker-rust-nickel-drift` across Nickel+Rust repos, run cross-repo `workflows/fleet-convergence.ncl` with `--respect-kiln-claims`, publish atomic Mneme v2 predecessor tombstones (`mneme.rs`), and enforce Vein's monotonic Lyapunov ratchet + bisection rollback in the Replay Train.

## Impact

- **Upstream**: `OnixResearch/vein/.cairn/changes/derive-world-vein-convergence`.
- **Kiln Crates & Workflows**: `crates/kiln-ci-core`, `crates/kiln-implementer`, `crates/kiln-adapter-cairn`, `crates/kiln-adapter-lattice`, `workflows/kiln-vein-org.ncl`, `workflows/derive-world-wave6-vein-convergence.ncl`, `workflows/derive-world-master.ncl`.
- **Dependencies**: Depends on `derive-world-kiln-replay-train`, `derive-world-mneme-functional-vaults`, `derive-world-egglog-commutative-commits`, `derive-world-campaign-frontier-fod`, `derive-world-cairn-governance`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave6-vein-convergence.ncl` and `workflows/derive-world-master.ncl`.
