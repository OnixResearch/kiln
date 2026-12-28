## Why

Imperative shell recipes (`sed`, ad-hoc Python scripts) are order-dependent and fragile: applying commit `A` then `B` can yield a different file tree than `B` then `A`, causing spurious conflicts or subtle semantic bugs when parallel swarm agents refactor the same crate. Meanwhile, `OnixResearch/research-lab` already exposes a pure-Rust zero-dependency Egglog engine (`onix_egglog`) and `kiln` already owns `kiln-adapter-egglog`, while `OnixResearch/compiler-lab` owns differential IR/MIR testing and bug reduction.

Representing semantic refactors and IR transformations as **declarative Egglog rewrite-rule commits** leverages e-graph equality saturation's algebraic confluence so independent concurrent refactors **commute mathematically** (`apply(A, apply(B, T)) == apply(B, apply(A, T))`).

## What Changes

- Define `mantle.vcs.egglog-recipe.v1` as a typed subtype of `hermetic_recipe` carrying a canonical `.egg` rewrite ruleset + deterministic `CostModel` extraction policy backed by `onix_egglog` (`research-lab`) and `kiln-adapter-egglog`.
- Support AST/IR round-trip lifting for Rust/Nickel/scalar-IR (`compiler-lab`) into e-graph terms, bounded equality saturation (strict iteration & e-node caps), and canonical minimal-cost extraction with `diff_eclasses` witnesses.
- Add a **commutativity verifier** inside `kiln-adapter-egglog` proving whether two concurrent Egglog commits commute cleanly (merge via union of rulesets + single saturation) or collide on a true semantic contradiction (fail closed with minimal `diff_eclasses` counterexample).
- Wire `compiler-lab` failure reductions as rebaseable derivation chains so rebasing a reduced miscompilation repro onto a new Cranelift/compiler revision automatically re-validates or re-minimizes with early-cutoff caching.

## Impact

- **Repos**: `OnixResearch/research-lab` (`onix_egglog`), `OnixResearch/kiln` (`kiln-adapter-egglog`, `kiln-adapter-mantle`), `OnixResearch/compiler-lab`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`, `derive-world-kiln-replay-train`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave2-semantics.ncl`.
