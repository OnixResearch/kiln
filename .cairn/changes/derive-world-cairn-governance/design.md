## Kiln Integration of Wave 5 Cairn Governance Fabric

1. **Replay-Train Evidence Transfer**: When a queued candidate rebases via an observable-preserving WASM pack (`revision-classification.ncl` qualified rule), `kiln-ci-core` + `kiln-adapter-cairn` transfer valid `octet`, test, and `noble` receipts directly onto the rebased `tree_id`.
2. **Pre-Dispatch Semantic Non-Interference**: Before `kiln_swarm_spawn` or `kiln_slurm_cairn_dag_launch` fires parallel authors, `kiln-cairn-service` invokes `concurrent-change-footprints.ncl` to detect interface invalidations and insert Replay-Train ordering dependencies automatically.
3. **Annotation Drift Veto into Wave 4 Approval**: `kiln-review-service` projects `.qual` open concerns onto each candidate's semantic delta; `ANNOTATION_DRIFT=DRIFT_VETO` overrides `REVIEW_CLASS=verified_derived` and forces Wave 4's durable Lattice `Approval` checkpoint to suspend.
4. **Zero-Drift WASM Cairn + Floating `cairn sync`**: Kiln invokes each repo's pinned `b3:<64 hex>` Cairn WASM pack (never ambient `$PATH` `cairn`), persists deductive `scoped-claim` archives via Iroh CAS, and computes `.cairn/specs/` as a commutative floating-tip derivation.
