# Commutative E-Graph Commits Specification Delta

## Purpose

Replace fragile order-dependent text scripts with declarative Egglog rewrite-rule commits backed by `onix_egglog`, enabling algebraically commutative merges and rebaseable `compiler-lab` reductions.

## ADDED Requirements

### Requirement: Egglog commits execute bounded equality saturation deterministically

r[derive.egglog.recipe] `mantle.vcs.egglog-recipe.v1` commits MUST run `onix_egglog` inside a Mantle sandbox with explicit iteration/e-node bounds and a deterministic `CostModel`, producing byte-identical `tree_id` outputs across hosts.

#### Scenario: Budget exhaustion fails closed without partial extraction

r[derive.egglog.budget_fail_closed]
- GIVEN an Egglog commit ruleset that exceeds its declared e-node or iteration cap
- WHEN materialized by `kiln-adapter-egglog`
- THEN the derivation MUST fail closed rather than emitting a nondeterministic partial extraction

### Requirement: Concurrent confluent Egglog commits commute algebraically

r[derive.egglog.commutativity] Merging two confluent Egglog commits `R_A` and `R_B` MUST yield the identical canonical `tree_id` regardless of merge order (`A then B` vs `B then A` vs `A ∪ B`), and non-confluent clashes MUST fail closed with a minimal `diff_eclasses` witness.

#### Scenario: Compiler-lab failure reductions rebase cleanly onto new compiler revisions

r[derive.egglog.compiler_repro]
- GIVEN a `compiler-lab` differential failure encoded as a derivation chain `(seed -> reduction -> oracle)`
- WHEN rebased onto an updated compiler backend derivation
- THEN replay deterministically classifies the bug as `repro_persists` or `repro_eliminated` with BLAKE3 provenance
