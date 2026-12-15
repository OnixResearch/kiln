## Why

Traditional version control systems (Git, and snapshot-backed Jujutsu) record only derived file trees or static line diffs while discarding the exact commands, AST transforms, and tool closures that produced them—equivalent to committing `a.out` and deleting the `Makefile`. As coding-agent swarms execute high-volume mechanical refactors, schema migrations, and code generation across Onix repositories, discarding edit intent causes silent semantic merge hazards (e.g., concurrent new callers missed by a renamed parameter), expensive manual review of giant mechanical diffs, and wasted re-execution when rebasing long commit stacks.

`OnixResearch/mantle` already owns Nickel-typed derivations, BLAKE3 content addressing, bounded Linux sandboxes, delta encoding (`crunch-delta`), causal traces (`mantle-causal-trace-core`), and structured attestation receipts (`crunch-attestation`), while `OnixResearch/kiln` already owns `kiln-adapter-jj`, `kiln-adapter-pijul`, `kiln-adapter-mantle`, and `kiln-adapter-iroh`. Unifying these into a purely functional version control substrate (`mantle-vcs`) turns commit history into a content-addressed Merkle-DAG of reproducible derivations.

## What Changes

- Define the canonical `mantle.vcs.commit-derivation.v1` Nickel contract and Preserves/BLAKE3 envelope modeling every commit as `commit_id = BLAKE3(parent_tree_hashes, recipe_hash, tool_closure_hash, mode)` producing a deterministic `output_tree_hash`.
- Implement three first-class commit derivation classes inside `mantle` (`crunch-source-core`, `crunch-delta`, `crunch-attestation`) and `kiln` (`kiln-adapter-mantle`, `kiln-adapter-jj`, `kiln-adapter-pijul`):
  1. **Hermetic Recipe Derivation**: executes a pinned command/AST transform inside a Mantle sandbox against declared parent tree inputs and pinned tool closures.
  2. **Residual Pijul Patch Derivation**: encodes irreducible hand-authored edits as compact, algebraic Pijul patches (`kiln-adapter-pijul`) instead of raw whole-file copies.
  3. **Fixed-Output Inference Derivation (FOD)**: records non-hermetic or stochastic model generations with declared provenance `(parent_tree_hash, prompt_hash, model_weights_blake3, sampler_params, seed)` and an explicit pinned `output_tree_hash` boundary so verification checks the hash while `jj rebase --re-infer` can opt-in to re-evaluation.
- Implement **early-cutoff rebase** in `kiln-adapter-jj` + `kiln-adapter-mantle`: rebasing a derivation chain re-executes recipes on the new parent tree and immediately short-circuits to cached store outputs the moment a replayed node produces a BLAKE3 `output_tree_hash` identical to its prior materialization.
- Wire `kiln-adapter-iroh` + Mantle/Casita CAS so peers exchange compact recipe derivations over Iroh while treating materialized source trees as a verifiable binary cache.

## Impact

- **Upstream Mantle**: `OnixResearch/mantle` (tracked identically in `mantle/.cairn/changes/derive-world-mantle-vcs-core`, touching `crunch-source-core`, `crunch-delta-core`, `crunch-store`, `crunch-attestation-core`, `mantle-causal-trace-core`).
- **Kiln Adapters**: `crates/kiln-adapter-mantle`, `crates/kiln-adapter-jj`, `crates/kiln-adapter-pijul`, `crates/kiln-adapter-iroh`, `crates/kiln-workspace-branchfs`, `crates/kiln-types`.
- **Downstream Unlocks**: Foundation for Waves 1–3 (`derive-world-kiln-replay-train`, `derive-world-cairn-recipe-verify`, `derive-world-onixos-intent-recipes`, `derive-world-mneme-functional-vaults`, `derive-world-egglog-commutative-commits`, `derive-world-aspen-policy-rebase`).
- **Workflow Gate**: Validated by `workflows/derive-world-wave0-mantle-vcs.ncl` inside `workflows/derive-world-master.ncl`.
