## Phase 1: Egglog Recipe Contract & Bounded Saturation

- [x] [serial] Define `mantle.vcs.egglog-recipe.v1` contract and integrate `onix_egglog` bounded saturation + `CostModel` extraction into `kiln-adapter-egglog`. r[derive.egglog.recipe]
- [x] [parallel] Implement pairwise commutativity & `diff_eclasses` conflict-witness verification for concurrent Egglog commits. r[derive.egglog.commutativity]

## Phase 2: `compiler-lab` Rebaseable Reductions & Gate

- [x] [parallel] Represent `compiler-lab` scalar-64 IR differential cases and failure reductions as replayable `mantle-vcs` derivations with early cutoff. r[derive.egglog.compiler_repro]
- [x] [serial] Add negative non-confluent ruleset and saturation-budget-exhaustion fail-closed tests, then pass `workflows/derive-world-wave2-semantics.ncl` (added `crates/kiln-adapter-egglog/tests/commutative_commit_negative_fixtures.rs` [4/4 passed], `kiln-adapter-egglog` 15/15, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave2-semantics-receipt.json`). r[derive.egglog.commutativity] r[derive.egglog.budget_fail_closed]
