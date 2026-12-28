## Phase 1: Vault Derivation Schema & Early-Cutoff Invalidation

- [x] [serial] Map `mneme-store` committed snapshots and `mneme-sync` Iroh BLAKE3 bundles onto `mantle.vcs.commit-derivation.v1` envelopes (`hermetic_recipe` for `mneme-doc`/`mneme-datalog`, `fod_inference` for `mneme-consolidation`). r[derive.mneme.vault_drv]
- [x] [parallel] Integrate per-partition BLAKE3 fact-set early cutoff into `memory-ir-planner-core` and verify non-semantic note edits trigger zero downstream Datalog/recall rebuilds. r[derive.mneme.early_cutoff]

## Phase 2: Counterfactual Retraction Rebase & Oracle Parity

- [x] [serial] Implement counterfactual retraction rebasing across `mneme-core` and `research-lab` (`reconcile` as a floating tip derivation). r[derive.mneme.counterfactual_rebase]
- [x] [serial] Prove bit-exact parity against `memory-lab`'s `rsi-parity-erratum-v1` and `bitemporal-valid-time-revision-v1` event-replay oracles and pass `workflows/derive-world-wave2-semantics.ncl` (added `crates/kiln-adapter-animus/tests/mneme_functional_vaults_parity.rs` [3/3 passed], `kiln-adapter-animus` 11/11, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave2-semantics-receipt.json`). r[derive.mneme.oracle_parity]
