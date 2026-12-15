## Zero-Trust Recipe Verification & Review Surface Partitioning

### Verification Flow (`cairn verify-recipe`)
1. Read a Cairn change's `recipe-manifest.json` linking each commit `drv_id` in the change range to its Mantle `crunch-attestation` receipt and optional `octet` BLAKE3 check bundle.
2. For every `hermetic_recipe` commit:
   - Re-execute `(parent_tree_ids, recipe_digest, tool_closure_digest)` in an isolated Mantle sandbox.
   - Assert `replayed_tree_id == committed_tree_id`.
   - On match: mark the commit's file delta as **machine-verified mechanical** (`review_class = "verified_derived"`).
   - On mismatch: **fail closed** (detects hidden edits smuggled inside a formatting or codemod commit).
3. For every `pijul_residual` and `fod_inference` commit:
   - Keep 100% of its delta in the mandatory human/audit review queue (`review_class = "irreducible_delta"` or `"fod_pinned_boundary"`), including full FOD provenance `(prompt_digest, model_weights_blake3, seed)`.
4. Emit a canonical BLAKE3-pinned `cairn.recipe-verification-receipt.v1` consumed by `cairn readiness` and `kiln-review-core`.
