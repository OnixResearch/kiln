## Phase 1: Fleet-Intent Nickel Contract & Sandbox Evaluator

- [ ] [serial] Author `onixos.intent-recipe.v1` Nickel contract and selector/transform evaluator in `onixcomputer/OnixOS` and `kiln-onixos-pilot`. r[derive.onixos.intent_contract]
- [ ] [parallel] Wire Mantle commit-derivation replay for `onix-core` host inventories so newly added matching hosts inherit rebased fleet transforms automatically. r[derive.onixos.rebase_coverage]

## Phase 2: Per-Host Early Cutoff & Pre-Deploy Gate

- [ ] [serial] Compute per-host BLAKE3 closure digests and skip unchanged hosts via early cutoff in `kiln-onixos-worker` rollout plans. r[derive.onixos.per_host_cutoff]
- [ ] [serial] Add negative selector-drift / invalid-contract fixture tests (purely offline/sandboxed) and pass `workflows/derive-world-wave1-platform.ncl`. r[derive.onixos.intent_contract] r[derive.onixos.rebase_coverage]
