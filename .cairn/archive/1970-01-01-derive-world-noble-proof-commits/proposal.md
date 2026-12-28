## Why

`OnixResearch/noble-lang` compiles small cryptographic/system kernels into reloc-free `.npkg` machine-code containers whose proofs are independently replayed across three Lean 4.35 kernels (`nanoda_bin`, `con-ron --verified --jobs=1`, `leanchecker-paranoid --fresh`) alongside 532 Verus-verified items, while `brittonr/vermilion` translates Verus Rust directly into interactive Lean 4 proof twins. Currently, source edits, Lean proof updates, `.npkg` builds, and LMS/HSS signing live as loosely coupled CI checks that can drift across commits, allowing unverified or broken proof states to enter repository history.

With purely functional `mantle-vcs` + `cairn verify-recipe` + Egglog semantic commits, we can make **broken proofs unrepresentable in the store**: every commit in `noble`/`vermilion` is a joint `(code_recipe, proof_tactic_recipe)` derivation whose materialization requires triple-kernel proof acceptance, topped by a floating `.npkg` + early-cutoff signing derivation.

## What Changes

- Define `mantle.vcs.proof-commit.v1` coupling a Rust/Noble kernel edit (`hermetic_recipe`, `egglog_recipe`, or `pijul_residual`) with its `vermilion` Lean 4 proof-tactic derivation (`bv_decide`, `nlinarith`, Mathlib lemma recipes, or interactive proof twin patch).
- Make proof checking an **admission gate of derivation materialization** inside Mantle: a proof-carrying commit cannot materialize a `tree_id` in `crunch-store` unless Verus (`verify-verus.sh`) and Lean 4.35 triple-kernel replay (`nanoda_bin` + `con-ron` + `leanchecker-paranoid --fresh`) succeed inside the pure offline sandbox.
- Maintain `noble-pack` + `noble-pinned-spec-manifest/v2` as a **floating tip derivation** over kernel commits: if a proof refactor or code cleanup produces an identical `.text` section BLAKE3 digest, **early cutoff** skips downstream `.npkg` repackaging and LMS/HSS re-signing ceremonies.
- Bind `noble-store-core` + `noble-iroh-store` (already Mantle/Snix/Casita compatible!) directly to `mantle-vcs` derivation IDs so every deployed `.npkg` has an unbroken BLAKE3 chain hash back to source, tactic recipe, and triple-kernel replay receipts.

## Impact

- **Repos**: `OnixResearch/noble-lang` (`noble-pcc-elf-core`, `noble-verify-core`, `noble-store-core`, `noble-iroh-store`, `noble-ci-gates`), `brittonr/vermilion`, `OnixResearch/mantle`, `OnixResearch/kiln`.
- **Dependencies**: Depends on `derive-world-cairn-recipe-verify`, `derive-world-egglog-commutative-commits`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave3-frontier.ncl`.
