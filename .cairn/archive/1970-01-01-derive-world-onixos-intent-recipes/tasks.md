## Phase 1: Fleet-Intent Nickel Contract & Sandbox Evaluator

- [x] [serial] Author `onixos.intent-recipe.v1` Nickel contract and selector/transform evaluator in `onixcomputer/OnixOS` and `kiln-onixos-pilot`. r[derive.onixos.intent_contract]
- [x] [parallel] Wire Mantle commit-derivation replay for `onix-core` host inventories so newly added matching hosts inherit rebased fleet transforms automatically. r[derive.onixos.rebase_coverage]

## Phase 2: Per-Host Early Cutoff & Pre-Deploy Gate

- [x] [serial] Compute per-host BLAKE3 closure digests and skip unchanged hosts via early cutoff in `kiln-onixos-worker` rollout plans. r[derive.onixos.per_host_cutoff]
- [x] [serial] Add negative selector-drift / invalid-contract fixture tests (purely offline/sandboxed) and pass `workflows/derive-world-wave1-platform.ncl` (added `crates/kiln-onixos-pilot/tests/intent_recipe_negative_fixtures.rs` [3/3 passed], `kiln-onixos-pilot` 28/28, `kiln-onixos-worker` 15/15, fixed `spec.md` normative strength for 0 `cairn validate` findings, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave1-platform-receipt.json`). r[derive.onixos.intent_contract] r[derive.onixos.rebase_coverage]
