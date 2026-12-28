# Kiln Wave 6: Vein Proof-Carrying Semantic Convergence Specification Delta

## Purpose

Embed Vein's formally proved drift repair, algorithmic consolidation, anti-unification distillation, Rust↔Nickel zero-drift proofs, cross-repo `FleetLeafIndex`, Mneme v2/v3 tombstones, and monotonic Lyapunov ratchet across Kiln's Derivation Replay Train and fleet workflows.

## ADDED Requirements

### Requirement: Kiln Replay Train floats idempotent Vein tips and distills edits via anti-unification

r[derive.w6.floating_vein_distill] Kiln's Replay Train MUST support floating `vein --fix-all-drift` / `--consolidate-algo-equiv` tips emitting pure-kernel Lean 4 certs and Kamacite receipts, and its Recipe Distiller MUST run Vein's capture-avoiding anti-unifier (`VeinAntiUnifySound.lean`) before `pijul_residual` emission.

### Requirement: Vein equivalence certs drive algorithmic CAS dedup and Cairn evidence transfer

r[derive.w6.semantic_cutoff_transfer] Pure-kernel `EquivCerts.lean` witnesses MUST qualify Cairn `revision-classification.ncl` evidence transfer across refactored `tree_id`s and deduplicate algorithmically equivalent branches in `campaign`.

### Requirement: Cross-repo fleet convergence enforces zero Rust↔Nickel drift, Kiln claims, and Mneme tombstones

r[derive.w6.fleet_mneme_convergence] Cross-repo `FleetLeafIndex` convergence MUST enforce `--fail-on-weaker-rust-nickel-drift`, respect live Kiln claims (`--respect-kiln-claims`), and atomically publish Mneme v2 `record_with_predecessor` tombstones + v3 epistemic records.

### Requirement: Replay Train enforces a monotonic Lyapunov ratchet with bisection-proved rollback

r[derive.w6.lyapunov_bisect] Every trunk merge MUST satisfy Vein's monotonic duplication/drift ratchet (`RATCHET_STATUS=MONOTONIC`), and partial multi-hunk verification failures MUST be isolated via `VeinEditsAndScanner.lean` bisection rollback.

#### Scenario: Regression fails closed under monotonic Lyapunov ratchet

- GIVEN a candidate batch that increases duplication or introduces strictly-weaker semantic drift
- WHEN the Replay Train evaluates Vein's monotonic ratchet
- THEN the batch fails closed and triggers bisection rollback without advancing the trunk
