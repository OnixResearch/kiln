## Phase 1: Replay-Train Evidence Transfer & Pre-Dispatch Non-Interference

- [x] [serial] Wire qualified `revision-classification.ncl` evidence transfer into `kiln-adapter-cairn` and `kiln-ci-core` Replay Train admission. r[derive.w5.evidence_transfer]
- [x] [parallel] Run `cairn check --merge-safety` + `concurrent-change-footprints.ncl` before parallel swarm dispatch in `kiln-fleet` / `kiln-cairn-service`, emitting Replay-Train ordering edges on semantic invalidation. r[derive.w5.non_interference]

## Phase 2: Floating Consistency Specs, Typed Refinement, Iroh Archives & Annotation Veto

- [x] [parallel] Wire floating `consistency-analysis.ncl`, `refinement-typed-dependencies.ncl` (`verified_candidate` + Lean 4 / Egglog `proof_checkers`), and zero-bloat Iroh-CAS `scoped-claim` lossless-pack archiving into `kiln-cairn-service` and `kiln-adapter-iroh`. r[derive.w5.specs_refinement_archive]
- [x] [parallel] Wire AST-migrating `.qual` annotation drift (`ANNOTATION_DRIFT=DRIFT_VETO`) into `kiln-review-service` and Wave 4's conditional Lattice `Approval` bypass. r[derive.w5.annotation_veto]

## Phase 3: Pinned WASM Cairn & Floating `cairn sync` Gate

- [x] [serial] Switch `kiln-adapter-cairn` and `kiln-adapter-lattice` to repo-pinned `b3:<64 hex>` WASM Cairn Operation Packs (`kiln#111`) and commutative floating-tip `cairn sync`, then pass `workflows/derive-world-wave5-cairn-governance.ncl` and `workflows/derive-world-master.ncl`. r[derive.w5.wasm_cairn_sync] (Verified: `RepoPinnedWasmCairnLock`, `resolve_repo_pinned_wasm_cairn_pack`, `evaluate_floating_cairn_sync_with_cutoff`, `verify_commutative_floating_cairn_sync` in `crates/kiln-adapter-cairn/src/governance_fabric.rs` and `PinnedWasmCairnInvocation::verify_pinned_pack_bytes` in `crates/kiln-adapter-lattice/src/wave4_fabric.rs` + negative digest/pin/ambient/non-commutativity tests, `nickel typecheck` PASS on `workflows/derive-world-wave5-cairn-governance.ncl` & `workflows/derive-world-master.ncl`.)
