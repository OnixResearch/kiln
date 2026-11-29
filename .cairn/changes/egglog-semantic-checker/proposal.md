# Proposal: Egglog Semantic-Merge, Workflow Equivalence & Formal Proof Evidence

## Why

Kiln already owns a four-version semantic merge contract (`kiln_core::semantic_merge`) and a backend-neutral proof evidence contract (`kiln_core::implementation::proof_evidence`), but has no concrete equality-saturation checker adapter yet. Three high-leverage gaps follow:

1. Parallel Cairn waves and stacked `jj` changes (`O, A, B -> M`) rely on textual diffs and tests instead of bounded algebraic/semantic-merge equivalence checking.
2. Pure Nickel/workflow refactors (reordered declarations, normalized `depends_on` sets, algebraic boolean/policy simplifications, no-op wrappers) cannot be formally proven semantically equivalent to avoid redundant CI work or flag unintended drift.
3. `ProofBackend` only enumerates `Lean` and `Mm0`, leaving Egglog saturation proof receipts out of Kiln's verification evidence and operator Review & Land view.

## What Changes

- Add `ProofBackend::Egglog` in `crates/kiln-core/src/implementation/proof_evidence.rs` (preserving `no_std + alloc` purity with zero new dependencies in `kiln-core`).
- Create `crates/kiln-adapter-egglog` implementing a deterministic, bounded e-graph + equality-saturation engine (`no_std + alloc` compatible core with `std` shell helpers) providing:
  1. **Four-version `(O, A, B, M)` semantic merge checker** producing BLAKE3-bound `EgglogProofReceipt` and `kiln_core::semantic_merge::CheckerObservation` (`Verified`, `Counterexample`, `Exhausted(ExhaustionBound::Steps | Memory)`, `Unsupported`).
  2. **Workflow / evaluated-Nickel equivalence checker** (`check_workflow_equivalence`) canonicalizing workflow graphs and boolean/policy expressions under explicit rewrite rules (set commutativity/associativity/idempotence, boolean algebra, identity/wrapper elimination, key-order invariance) with fail-closed exhaustion bounds.
  3. **Proof-evidence receipt builder** binding e-classes, e-nodes, saturation rounds, fired rules, and explicit non-claims to BLAKE3 digests.
- Surface Egglog formal proof & semantic-merge / refactor-equivalence status (with interactive conflict/equivalence simulation) inside the **Review & Land** sheet of the live Steering Cockpit (`tools/workbench-prototype/`).

## Impact

`Cargo.toml`, `crates/kiln-core/src/implementation/proof_evidence.rs`, `crates/kiln-adapter-egglog/*`, `tools/workbench-prototype/app.js`.
