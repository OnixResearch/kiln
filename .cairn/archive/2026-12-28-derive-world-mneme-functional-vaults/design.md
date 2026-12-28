## Purely Functional Knowledge Vaults (`drv-mneme`)

```text
source_notes_tree (human edits)
  --[hermetic_recipe: mneme-doc + structured extract]--> canonical_facts_preserves (BLAKE3)
  --[hermetic_recipe: mneme-datalog fixed-point]-------> belief_projection_tree (BLAKE3)
  --[hermetic_recipe: research-lab egglog reconcile]---> hypotheses_and_conflicts (BLAKE3)
  --[fod_inference: mneme-consolidation (pinned)]------> bounded_summaries (BLAKE3)
```

### Early Cutoff in `memory-ir-planner-core`
1. When a human edits a note in `source_notes_tree`, Mantle replays the extraction derivation to emit `canonical_facts_preserves`.
2. `memory-ir-planner-core` compares `BLAKE3(canonical_facts_preserves_new)` against `BLAKE3(canonical_facts_preserves_old)` per entity/scope partition.
3. Unchanged partitions hit **early cutoff** — `mneme-datalog`, `research-lab` reconciliation, and `mneme-recall` index partitions remain untouched cache hits.

### Counterfactual Retraction Rebasing
- Construct a branch parent vault `V_retracted` with a bitemporal retraction event inserted at checkpoint `t`.
- Rebase the downstream Datalog + Egglog + hypothesis derivation chain onto `V_retracted`.
- Compare resulting `active_claim`, `retracted_transitive`, and `novel_hypothesis` sets against `memory-lab`'s independent event-replay oracle to verify zero stale belief leakage.
