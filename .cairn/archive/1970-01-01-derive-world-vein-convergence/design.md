## Kiln Integration of Wave 6 Vein Semantic Convergence Backbone

1. **Floating Proof-Carrying Tips**: `.cairn/floating-tips.ncl` supports `vein --fix-all-drift --consolidate-algo-equiv --respect-kiln-claims` with `VeinAcyclicity.lean` idempotency and BLAKE3 early cutoff.
2. **Semantic Dedup & Evidence Transfer**: `EquivCerts.lean` witnesses feed both `campaign` algorithmic CAS deduplication and Cairn `revision-classification.ncl` cross-revision receipt transfer.
3. **Anti-Unification Distillation & Lyapunov Ratchet**: Kiln's Recipe Distiller runs Vein's `--parameterize` pass before `pijul_residual` emission; Kiln's Replay Train enforces `ratchet.rs` monotonicity (`RATCHET_STATUS=MONOTONIC`) and isolates partial multi-hunk failures using Vein's formally proved bisector (`VeinEditsAndScanner.lean`).
4. **Atomic Epistemic Publication**: `workflows/fleet-convergence.ncl` chains `vein-drift-fix -> vein-consolidate -> compiler-lab-batch-audit -> kamacite-evidence-chain -> octet-pr-gate -> mneme-publish` into one linked BLAKE3 receipt.
