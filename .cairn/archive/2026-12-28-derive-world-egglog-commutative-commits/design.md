## Algebraic E-Graph Commutative Commits

### Confluence-Based Semantic Merging
Given parent AST/IR `T` and two concurrent Egglog commit recipes `R_A` and `R_B` (bounded `.egg` rewrite rulesets under shared deterministic `CostModel` `M`):
1. Saturation `sat(T, R_A ∪ R_B)` runs under strict bounded step/node budgets in `onix_egglog` inside a Mantle sandbox.
2. Check confluence / order-independence: verify `extract_M(sat(extract_M(sat(T, R_A)), R_B))` and `extract_M(sat(extract_M(sat(T, R_B)), R_A))` belong to the same e-class as `extract_M(sat(T, R_A ∪ R_B))` via `diff_eclasses`.
3. If equivalent: emit a single merged derivation whose `tree_id` is independent of branch merge order.
4. If non-confluent or budget-exceeded: fail closed with the minimal `diff_eclasses` conflict witness so a human or agent resolves the genuine semantic clash explicitly.

### `compiler-lab` Rebaseable Reductions
- Every reduced miscompilation case is stored as `(seed_derivation -> reduction_recipe_chain -> differential_oracle_gate)`.
- Rebasing onto a newer compiler revision replays the differential oracle directly against the reduced case; if fixed, the gate records `repro_eliminated`; if still failing, it replays reduction with early cutoff when the minimized IR digest matches.
