## Phase 1: Vault Derivation Schema & Early-Cutoff Invalidation

- [ ] [serial] Map `mneme-store` committed snapshots and `mneme-sync` Iroh BLAKE3 bundles onto `mantle.vcs.commit-derivation.v1` envelopes (`hermetic_recipe` for `mneme-doc`/`mneme-datalog`, `fod_inference` for `mneme-consolidation`). r[derive.mneme.vault_drv]
- [ ] [parallel] Integrate per-partition BLAKE3 fact-set early cutoff into `memory-ir-planner-core` and verify non-semantic note edits trigger zero downstream Datalog/recall rebuilds. r[derive.mneme.early_cutoff]

## Phase 2: Counterfactual Retraction Rebase & Oracle Parity

- [ ] [serial] Implement counterfactual retraction rebasing across `mneme-core` and `research-lab` (`reconcile` as a floating tip derivation). r[derive.mneme.counterfactual_rebase]
- [ ] [serial] Prove bit-exact parity against `memory-lab`'s `rsi-parity-erratum-v1` and `bitemporal-valid-time-revision-v1` event-replay oracles and pass `workflows/derive-world-wave2-semantics.ncl`. r[derive.mneme.oracle_parity]
