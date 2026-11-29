# Design: Egglog Semantic-Merge, Workflow Equivalence & Formal Proof Evidence

## Product Boundary & Pure Core

- `kiln-core` stays strictly provider-neutral and `no_std + alloc`: only adds the `ProofBackend::Egglog` enum variant so Egglog proof manifests participate in `kiln.proof-evidence.v1`.
- All e-graph / equality-saturation logic lives behind the adapter boundary in `crates/kiln-adapter-egglog`:
  - **Bounded E-Graph (`egraph.rs`)**: Union-find with path compression, hashconsed canonical `ENode`s, congruence closure (`rebuild`), and explicit named limits (`DEFAULT_MAX_ROUNDS = 16`, `DEFAULT_MAX_ENODES = 4_096`, `DEFAULT_MAX_ECLASSES = 2_048`, `MAX_EXPR_DEPTH = 64`). Exceeding any bound fails closed with `ExhaustionBound::Steps` or `ExhaustionBound::Memory`.
  - **Algebraic & Workflow IR (`ir.rs`)**: Typed `Expr` covering `ConstInt`, `ConstBool`, `ConstStr`, `Var`, `Not`, `And`, `Or`, `Add`, `Mul`, `Set(Vec<Expr>)`, `Wrapper(tag, inner)`, and `Record(BTreeMap<String, Expr>)`, plus JSON-to-IR lowering for evaluated Nickel/Lattice workflow & policy documents (`lower_workflow_json`).
  - **Rewrite Rules (`rules.rs`)**: Sound algebraic rewrite system applied in saturation rounds:
    - Boolean algebra: double negation, De Morgan's laws, commutativity/associativity/idempotence/identity/annihilation of `And`/`Or`.
    - Arithmetic: commutativity/associativity/identity/zero of `Add`/`Mul`.
    - Workflow/Nickel canonicalization: `depends_on` set commutativity/deduplication/flattening, no-op `Wrapper` elimination (`identity`, `group`, `let_pass`), record key-order invariance.
  - **Four-Version Semantic Merge Checker (`merge.rs`)**:
    - Evaluates exact quartet `(O, A, B, M)` under bounded saturation:
      - If `A ≡ O` -> requires `M ≡ B`; else `Counterexample` (dropped B edit).
      - If `B ≡ O` -> requires `M ≡ A`; else `Counterexample` (dropped A edit).
      - If `A ≡ B` -> requires `M ≡ A`; else `Counterexample` (diverged from agreed A/B).
      - For `Record`s, checks every union key independently so disjoint parallel edits in `A` and `B` prove `Verified` when `M` preserves both, while conflicting edits (`A[k] != O[k]`, `B[k] != O[k]`, `A[k] != B[k]`) fail closed with `Counterexample` unless algebraically proven equivalent!
    - Wraps results into `EgglogProofReceipt` (`schema = "kiln.egglog-proof-receipt.v1"`, BLAKE3 `proof_digest`) and `kiln_core::semantic_merge::CheckerObservation` (`EvidenceKind::SemanticCheckerReceipt`) with `BoundArtifact` bound via `kiln_core::semantic_merge::artifact_binding`.
  - **Workflow Equivalence Checker (`equivalence.rs`)**: Lowers two evaluated workflow/policy JSON documents (`old`, `new`), saturates within bounds, and returns `EquivalenceReport` (`Verified` / `Counterexample` / `Exhausted`) plus per-key counterexamples and BLAKE3 proof receipt.
- **Steering Cockpit (`tools/workbench-prototype/app.js`)**: Renders an **Egglog Formal Proof & Equivalence** panel inside **Review & Land** showing quartet binding, `eclasses`, `enodes`, `rounds`, BLAKE3 proof digest, non-claim boundary, and interactive **`Simulate Semantic Conflict`** (fail-closed `COUNTEREXAMPLE` blocking land) & **`Verify Refactor Equivalence`** controls.
