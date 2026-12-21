# Change: Derive-the-World Wave 11 — Proof-Carrying Language & Zero-Z3 Semantic Cutoff (Kiln)

## Why

Integrates Wave 11's proof-carrying semantic early cutoff across `noble` (`NobleRecipeV1`, 4-layer semantic early cutoff, `NobleRewriteTraceSem.lean` + CT gate), `brittonr/vermilion` (100% zero-Z3 kernel-checked Lean 4 obligations + `pvh_pt_audit`), `OnixResearch/kamacite` (`validate-vein-proof-cert --cert-logical-path`, `export-nickel-contracts`, `add-pinned-nickel-eval-and-pure-preserves-core`), and `OnixResearch/octet` (`cargo octet --diff-base --rust-nickel-drift --algo-equiv --fleet-index`) into Kiln's Derive-the-World DAG and Lattice orchestrator.

## What Changes

- Register `derive-world-proof-cutoff-continuum` in Kiln's `derive-world` Cairn DAG linked onto `derive-world-noble-proof-commits`, `derive-world-vein-convergence`, `derive-world-mantle-hyperstore`, and `derive-world-chaoscontrol-hypervisor`.
- Add 9-node typed Lattice workflow `workflows/derive-world-wave11-proof-cutoff.ncl` gated on `SEMANTIC_CUTOFF_PROOF=PASS`.
- Upstream peer change: `OnixResearch/kamacite/.cairn/changes/derive-world-proof-cutoff-continuum`.

## Impact

- **Repos**: `OnixResearch/kiln`, `OnixResearch/kamacite`, `OnixResearch/octet`, `brittonr/vermilion`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave11-proof-cutoff.ncl`.
