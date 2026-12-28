## Rebaseable Fleet-Intent Nickel Derivations

```text
inventory_tree_0 + intent_recipe.ncl  --[Mantle sandbox]-->  inventory_tree_1 + per_host_closure_hashes
```

### Mechanics
1. **Typed Selector Evaluation**: Each `onixos.intent-recipe.v1` declares a Nickel predicate over host records (e.g., `host.arch == "x86_64-linux" && std.array.elem "builder" host.tags`) and a pure Nickel patch function `transform : HostRecord -> HostRecord`.
2. **Automatic Coverage on Rebase**: If host `aspen4` is added on `main` concurrently with a hardening branch, rebasing the intent recipe re-evaluates `transform` across all matching hosts including `aspen4`.
3. **Per-Host Early Cutoff**: After re-evaluating the fleet inventory, Mantle hashes each host's lowered system derivation. Hosts whose closure BLAKE3 digest is unchanged are marked `early_cutoff_noop` so `onix-deploy` skips touching them completely.
4. **Deploy Safety**: Pre-deploy checks run hermetically in Mantle; live fleet rollout continues to run strictly from `onix-core` `main` via `onix-deploy <host>` with host smoke checks and automatic `$PREV_GEN` rollback.
