## Why

Even after Waves 0–4 make code, proofs, vaults, fleet configs, and Lattice workflows purely functional derivations, Kiln's factory lifecycle still pays avoidable cost and risk at the Cairn governance boundary:
- Verified test/proof evidence cannot yet transfer mathematically across observable-preserving rebased commits (`revision-classification.ncl` `transfer.enabled = false`).
- Parallel swarm agents can still introduce cross-file semantic interference (missed by path locks) before hitting the Replay Train.
- Spec contradictions are discovered during implementation rather than before dispatch; `.cairn/archive/` can bloat Git trees (`mantle#66`); ambient host `cairn` binaries drift behind repo policy (`kiln#111`); and concurrent `cairn sync`/`archive` operations contend on `.cairn/specs/`.

## What Changes

- Consume upstream `OnixResearch/cairn/.cairn/changes/derive-world-cairn-governance` across `kiln-adapter-cairn`, `kiln-cairn-service`, `kiln-review-service`, `kiln-adapter-lattice`, and `kiln-fleet`:
  1. Enable qualified `revision-classification.ncl` evidence transfer in Kiln's Derivation Replay Train for observable-preserving WASM/hermetic commits.
  2. Run `cairn check --merge-safety` + `concurrent-change-footprints.ncl` pre-dispatch to prove non-interference or emit Replay-Train ordering edges before spawning swarm agents.
  3. Run `typed-requirement-contracts.ncl` + `consistency-analysis.ncl` as a floating tip derivation on spec edits and upgrade Derive-the-World DAG edges to `refinement-typed-dependencies.ncl` (`verified_candidate` + Lean 4 / Egglog `proof_checkers`).
  4. Store compact `cairn.scoped-claim.v1` deductive proof trees + lossless-pack manifests in Git backed by the 5-host Iroh CAS (`mantle#66`).
  5. Wire AST-migrating `.qual` ambient annotations (`ANNOTATION_DRIFT=DRIFT_VETO`) into Wave 4's conditional Lattice `Approval` bypass.
  6. Execute `cairn` via pinned `b3:<64 hex>` WASM Operation Packs (`kiln#111`) and run `cairn sync`/`archive` as commutative floating-tip derivations.

## Impact

- **Upstream**: `OnixResearch/cairn/.cairn/changes/derive-world-cairn-governance`.
- **Kiln Crates**: `crates/kiln-adapter-cairn`, `crates/kiln-cairn-service`, `crates/kiln-review-service`, `crates/kiln-adapter-lattice`, `crates/kiln-adapter-iroh`, `crates/kiln-fleet`.
- **Dependencies**: Depends on `derive-world-cairn-recipe-verify`, `derive-world-lattice-wasm-memo`, `derive-world-lattice-self-deriving`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave5-cairn-governance.ncl` and `workflows/derive-world-master.ncl`.
