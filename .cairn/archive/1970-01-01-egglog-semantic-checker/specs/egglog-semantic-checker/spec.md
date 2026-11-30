# Egglog Semantic-Merge, Workflow Equivalence & Formal Proof Evidence Specification Delta

## Purpose

Provide a deterministic, bounded equality-saturation adapter (`kiln-adapter-egglog`) and `ProofBackend::Egglog` integration so Kiln can verify four-version semantic merges `(O, A, B, M)`, prove evaluated-Nickel/workflow refactor equivalence, and emit BLAKE3-bound proof receipts without adding provider dependencies to `kiln-core`.

## ADDED Requirements

### Requirement: Kiln core registers Egglog as a backend-neutral proof evidence backend

r[kiln.egglog.proof_backend] `crates/kiln-core/src/implementation/proof_evidence.rs` MUST include `ProofBackend::Egglog` under `#![no_std]` + `alloc` with zero new dependencies in `kiln-core`, allowing Egglog proof manifests to participate in `kiln.proof-evidence.v1`.

### Requirement: Bounded e-graph saturation enforces explicit step, node, class, and depth limits

r[kiln.egglog.egraph_bounds] `crates/kiln-adapter-egglog` MUST implement deterministic e-graph union-find and congruence closure guarded by explicit named bounds (`DEFAULT_MAX_ROUNDS`, `DEFAULT_MAX_ENODES`, `DEFAULT_MAX_ECLASSES`, `MAX_EXPR_DEPTH`), failing closed with `ExhaustionBound::Steps` or `ExhaustionBound::Memory` when any limit is exceeded.

### Requirement: Four-version semantic merge checker produces BLAKE3-bound observations and receipts

r[kiln.egglog.semantic_merge] `crates/kiln-adapter-egglog` MUST evaluate `(O, A, B, M)` quartets under bounded equality saturation and emit a BLAKE3-bound `EgglogProofReceipt` (`kiln.egglog-proof-receipt.v1`) and `kiln_core::semantic_merge::CheckerObservation` (`Verified`, `Counterexample`, `Exhausted`, `Unsupported`).

#### Scenario: Dropped or conflicting edits fail closed with Counterexample

r[kiln.egglog.semantic_merge.conflict]
- GIVEN a four-version quartet `(O, A, B, M)` where `M` drops a non-trivial edit from `A` or `B`, or where `A` and `B` modify the same record key to non-equivalent values
- WHEN the Egglog semantic merge checker evaluates the quartet
- THEN it returns `Counterexample` with an explicit key/mismatch witness rather than `Verified`

### Requirement: Workflow and evaluated-Nickel equivalence checker proves refactor preservation

r[kiln.egglog.workflow_equiv] `check_workflow_equivalence` MUST lower evaluated workflow/policy JSON documents into the algebraic IR, apply sound rewrite rules (boolean algebra, arithmetic, `depends_on` set normalization, no-op wrapper elimination, record key-order invariance), and return `EquivalenceReport` with a BLAKE3 proof receipt.

#### Scenario: Behavioral workflow drift returns Counterexample and bound overflow fails closed

r[kiln.egglog.workflow_equiv.drift]
- GIVEN two workflow JSON documents whose policy expressions or dependency sets are not algebraically equivalent (or whose saturation exceeds configured bounds)
- WHEN `check_workflow_equivalence` runs
- THEN semantic drift yields `Counterexample` with per-key witnesses and limit overflow yields `Exhausted` without fabricating equivalence

### Requirement: Steering Cockpit surfaces Egglog formal proof and equivalence status

r[kiln.egglog.cockpit_surface] `tools/workbench-prototype/app.js` MUST display an Egglog Formal Proof & Equivalence panel inside Review & Land showing quartet binding, e-graph metrics (`eclasses`, `enodes`, `rounds`), BLAKE3 proof digest, non-claim boundary, and interactive semantic-conflict / refactor-equivalence controls.
