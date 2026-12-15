## Phase 1: Egglog Recipe Contract & Bounded Saturation

- [ ] [serial] Define `mantle.vcs.egglog-recipe.v1` contract and integrate `onix_egglog` bounded saturation + `CostModel` extraction into `kiln-adapter-egglog`. r[derive.egglog.recipe]
- [ ] [parallel] Implement pairwise commutativity & `diff_eclasses` conflict-witness verification for concurrent Egglog commits. r[derive.egglog.commutativity]

## Phase 2: `compiler-lab` Rebaseable Reductions & Gate

- [ ] [parallel] Represent `compiler-lab` scalar-64 IR differential cases and failure reductions as replayable `mantle-vcs` derivations with early cutoff. r[derive.egglog.compiler_repro]
- [ ] [serial] Add negative non-confluent ruleset and saturation-budget-exhaustion fail-closed tests, then pass `workflows/derive-world-wave2-semantics.ncl`. r[derive.egglog.commutativity] r[derive.egglog.budget_fail_closed]
