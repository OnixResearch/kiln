# Spec: Kiln Proof-Carrying Merge-Train Gate

### Requirement: Merge-train rejects strictly-weaker semantic drift and uncertified Lean certificates

- PRs introducing high-confidence `strictly-weaker` semantic drift MUST be rejected by Kiln merge-train with concrete witness output.
- PRs adding or modifying Lean equivalence certificates MUST carry a valid `kamacite` receipt chaining a strict 3-axiom `compiler-lab` audit.

#### Scenario: High-confidence strictly-weaker drift fails closed

- GIVEN a pull request with a high-confidence `strictly-weaker` semantic drift report or missing `kamacite` receipt
- WHEN `MergeTrainState::evaluate_vein_gate` evaluates the admission gate
- THEN admission fails closed with the concrete drift witness or missing-receipt diagnostic
