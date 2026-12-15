# Purely Functional Mneme Vaults Specification Delta

## Purpose

Turn Mneme vaults and Research Lab reconciliation graphs into content-addressed derivation chains with BLAKE3 early-cutoff invalidation and counterfactual retraction rebasing.

## ADDED Requirements

### Requirement: Mneme vault stages compile as typed Mantle derivations

r[derive.mneme.vault_drv] `mneme-doc` expansion, `mneme-datalog` projections, and `research-lab` reconciliation MUST run as floating `hermetic_recipe` derivations over source notes, while LLM-backed `mneme-consolidation` MUST run as an explicit `fod_inference` derivation with pinned BLAKE3 output hash.

#### Scenario: Non-semantic note edit triggers early cutoff in memory-ir-planner-core

r[derive.mneme.early_cutoff]
- GIVEN a vault with committed Datalog and Egglog projections
- WHEN a human fixes whitespace or punctuation in a source note without changing extracted canonical Preserves facts
- THEN `BLAKE3(canonical_facts)` matches the prior revision and `memory-ir-planner-core` MUST skip all downstream Datalog, Egglog, and recall rebuilds

### Requirement: Retractions rebase downstream belief and hypothesis derivations faithfully

r[derive.mneme.counterfactual_rebase] Rebasing a `research-lab` synthesis chain onto a parent vault with an inserted retraction MUST deterministically recompute transitive retractions and surviving hypotheses.

#### Scenario: Rebased retraction matches memory-lab independent replay oracle

r[derive.mneme.oracle_parity]
- GIVEN the `memory-lab` `rsi-parity-erratum-v1` and `bitemporal-valid-time-revision-v1` benchmark suites
- WHEN evaluated via `drv-mneme` derivation replay
- THEN all query verdicts MUST match the independent event-replay oracle with zero stale beliefs
