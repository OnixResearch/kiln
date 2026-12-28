# Spec: Kiln Proof-Carrying Merge-Train Gate

## Purpose

Enforce fail-closed Octet/Vein/Kamacite proof-carrying admission in Kiln's merge-train and enroll the 6-stage `vein-fleet-convergence` Lattice workflow across all 14 OnixResearch/Kiln repositories.

## ADDED Requirements

### Requirement: Merge-train rejects strictly-weaker semantic drift and uncertified Lean certificates

r[kiln.merge_train.vein_gate] Kiln's merge-train MUST fail closed on PRs introducing high-confidence `strictly-weaker` semantic drift with concrete witness output, and MUST require a valid `kamacite` (`kamacite.vein-proof-cert-receipt.v1`) receipt chaining a strict 3-axiom `compiler-lab` audit whenever a PR adds or modifies Lean equivalence certificates (`EquivCerts.lean`, `RustNickelEquivCerts.lean`).

#### Scenario: High-confidence strictly-weaker drift fails closed

r[kiln.merge_train.vein_gate.weaker_drift]
- GIVEN a pull request with a high-confidence `strictly-weaker` semantic drift report carrying a concrete `full_input_witness`
- WHEN `MergeTrainState::evaluate_vein_gate` evaluates the admission gate
- THEN admission fails closed with `VeinGateRejectionReason::WeakerSemanticDrift` quoting the concrete witness

#### Scenario: Uncertified Lean equivalence certificate fails closed while chained receipt passes

r[kiln.merge_train.vein_gate.proof_cert_receipt]
- GIVEN a pull request modifying `EquivCerts.lean` or `RustNickelEquivCerts.lean`
- WHEN `MergeTrainState::evaluate_vein_gate` evaluates the admission gate without or with a valid chained `kamacite.vein-proof-cert-receipt.v1` + 3-axiom `compiler-lab` audit receipt
- THEN an uncertified PR fails closed with `MissingProofCertReceipt` and a properly chained receipt admits the PR

### Requirement: Fleet-convergence workflow is enrolled across all 14 Kiln repositories

r[kiln.merge_train.fleet_convergence] Kiln MUST enroll the 6-stage `vein-fleet-convergence` workflow (`workflows/vein-fleet-convergence.ncl`, pinned to upstream `OnixResearch/vein` `workflows/fleet-convergence.ncl` and zero-POSIX compliant) via a typed Nickel manifest (`config/vein-fleet-convergence-enrollment.ncl`) and verification receipt (`evidence/fleet-convergence/enrollment-receipt.json`) covering all 14 enrolled Kiln repositories.

#### Scenario: Enrollment manifest and conformance test fail closed on missing, unpinned, or unverified entries

r[kiln.merge_train.fleet_convergence.enrollment]
- GIVEN `workflows/vein-fleet-convergence.ncl`, `config/vein-fleet-convergence-enrollment.ncl`, and `evidence/fleet-convergence/enrollment-receipt.json`
- WHEN `crates/kiln-conformance/tests/fleet_convergence_enrollment.rs` validates the enrolled workflow, manifest, and receipt
- THEN all 14 enrolled repositories bind cleanly to the pinned workflow BLAKE3 digest and any missing, unpinned, or unverified entry fails closed
