# Kiln Wave 5: Cairn Formal Governance Fabric Specification Delta

## Purpose

Integrate Cairn's qualified cross-revision evidence transfer, formal concurrent-footprint non-interference, floating consistency analysis, typed refinement proof checkers, Iroh-CAS lossless-pack archives, AST-migrating `.qual` annotation drift vetoes, pinned WASM Cairn packs, and floating-tip `cairn sync` into Kiln's factory control plane.

## ADDED Requirements

### Requirement: Kiln transfers verified evidence across qualified observable-preserving rebases

r[derive.w5.evidence_transfer] `kiln-ci-core` MUST honor qualified `cairn-policy/revision-classification.ncl` transfer rules for observable-preserving WASM/hermetic commits and fail closed on any unqualified transform.

### Requirement: Pre-dispatch footprint checks prevent cross-file semantic swarm collisions

r[derive.w5.non_interference] Before launching concurrent swarm authors, `kiln-cairn-service` MUST run `concurrent-change-footprints.ncl` and convert any interface invalidation into an explicit Replay-Train ordering edge.

### Requirement: Specs, refinement chains, archives, and annotations operate as content-addressed governance derivations

r[derive.w5.specs_refinement_archive] Spec edits MUST pass floating `consistency-analysis.ncl`, Derive-the-World DAG edges MUST support `verified_candidate` + Lean 4/Egglog `proof_checkers`, and archives MUST store compact `scoped-claim` deductive trees backed by Iroh CAS.

r[derive.w5.annotation_veto] Any semantic mutation inside an open `.qual` concern/decision span MUST emit `ANNOTATION_DRIFT=DRIFT_VETO` and prevent Wave 4's `Approval` fast-path bypass.

### Requirement: Pinned WASM Cairn packs and floating `cairn sync` eliminate host drift and spec merge conflicts

r[derive.w5.wasm_cairn_sync] Kiln MUST invoke repo-pinned `b3:<64 hex>` WASM Cairn packs (never ambient `$PATH` `cairn`) and execute `cairn sync` as a commutative floating-tip derivation with BLAKE3 early cutoff.

#### Scenario: Semantic edit inside open concern span emits drift veto

- GIVEN an open `.qual` concern or decision span covering a requirement
- WHEN a candidate mutates semantics inside the covered span
- THEN governance evaluation emits `ANNOTATION_DRIFT=DRIFT_VETO` and blocks fast-path approval
