## Purely Functional Chain-Hash Model (`mantle-vcs`)

Every revision in `mantle-vcs` separates **recipe identity** (`drv_id`) from **materialized tree identity** (`tree_id`):

```text
drv_id  = BLAKE3("mantle.vcs.drv.v1" || sorted(parent_tree_ids) || recipe_digest || tool_closure_digest || mode_tag)
tree_id = BLAKE3("mantle.vcs.tree.v1" || canonical_nar_or_preserves_tree(output_files))
```

### Early Cutoff Law
Given a derivation chain `D_0 -> D_1 -> ... -> D_k` rebased onto a new base `B'`:
1. Replay `D_0` on `B'` inside a Mantle Linux sandbox (network disabled, pinned `$PATH` closure) to obtain `tree_0'`.
2. If `tree_0' == tree_0` (byte-identical canonical BLAKE3 tree hash), then `D_1(tree_0')` has the exact same `(parent_tree_ids, recipe_digest, tool_closure_digest)` key as before; **early cutoff** reuses cached `tree_1 .. tree_k` from `crunch-store` / Casita without re-executing `D_1 .. D_k`.
3. If `tree_0' != tree_0`, continue replaying `D_1` on `tree_0'` until either a cutoff occurs or the tip materializes.

### Three Derivation Modes & Honest Determinism Boundaries
1. **Hermetic (`hermetic_recipe`)**: Pure function in a network-isolated Mantle sandbox. Re-executable anywhere; `verify` replays from scratch and asserts `replayed_tree_id == claimed_tree_id`.
2. **Algebraic Residual (`pijul_residual`)**: Used for hand-authored edits. Stores canonical Pijul patch hunks + parent context via `kiln-adapter-pijul`, preserving commutativity where hunks are independent while keeping storage tiny.
3. **Fixed-Output Inference (`fod_inference`)**: Explicitly marks non-hermetic generation boundaries (LLM inference, external fetch, nondeterministic synthesis). Pins `expected_tree_id` alongside `(prompt_digest, model_weights_blake3, sampler_config, seed)` so ordinary builds/verifications trust the pinned hash (never pretending stochastic GPU inference is pure), while explicit `--re-infer` re-executes against a new parent or model and emits a new `drv_id`.

### Iroh CAS Transport ("Forge as Binary Cache")
- Primary exchange unit between `kiln-fleet` nodes and developer workstations is the compact Nickel/Preserves commit derivation graph (`kiln-adapter-iroh`).
- Materialized output trees are fetched lazily by `tree_id` from Harmonia/Casita/Iroh peers or rebuilt locally via Mantle when missing.
- Non-claim: `mantle-vcs` proves exact derivation replay under declared inputs and sandbox bounds; it does not eliminate OS kernel bugs or make `fod_inference` steps bit-reproducible across different GPU kernels unless `inference-lab` proves determinism for that backend.
