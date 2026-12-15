# Design: Wave 11 Kiln Orchestration — Proof-Carrying Language & Zero-Z3 Semantic Cutoff

## Wave 11 Lattice Workflow (9 Nodes, 4 Parallel Arms)

`workflows/derive-world-wave11-proof-cutoff.ncl` executes 4 arms in parallel:
1. **Arm 1 — Noble `NobleRecipeV1` & 4-Layer Semantic Early Cutoff**: `noble-verify-core`, `noble-store-core`, `noble-lower` (`mantle_recipe_cutoff`, `recipe_standing_replay`, CT separation).
2. **Arm 2 — Kamacite Proof-Cert & Pinned Preserves Interchange**: `kamacite-core`, `kamacite-cli` (`validate-vein-proof-cert`, `export-nickel-contracts`) — emits `SEMANTIC_CUTOFF_PROOF=PASS|FAIL`, routed through native Lattice `Condition`.
3. **Arm 3 — Vermilion 100% Zero-Z3 Lean 4 Proof Obligations**: verifies `vermilion` zero-Z3 core proofs & `pvh_pt_audit` axiom ceiling (`<= [propext, Classical.choice, Quot.sound]`).
4. **Arm 4 — Octet Diff-Time Drift & Algorithmic Equivalence Gate**: `octet-standards`, `valence-core` (`--diff-base`, `--rust-nickel-drift`, `--algo-equiv`, `--fleet-index`).

All 4 arms converge into `Merge(collect)` -> `Seal WAVE11_VERDICT` -> `S.make_verdict_condition`.
