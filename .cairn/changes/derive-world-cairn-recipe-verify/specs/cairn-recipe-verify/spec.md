# Cairn Zero-Trust Recipe Verification Specification Delta

## Purpose

Enable reviewers and automated release gates to trust massive mechanical/generated commits via deterministic sandbox replay while isolating irreducible logic edits and FOD boundaries for mandatory inspection.

## ADDED Requirements

### Requirement: Cairn verifies hermetic recipe commits by clean sandbox replay

r[derive.cairn.verify_recipe] `cairn verify-recipe` MUST replay declared `hermetic_recipe` derivations in a clean Mantle sandbox and emit a BLAKE3-pinned `cairn.recipe-verification-receipt.v1` binding `(drv_id, tree_id, attestation_digest)`.

#### Scenario: Hidden edit smuggled inside a formatting commit fails closed

r[derive.cairn.tamper_fail_closed]
- GIVEN a commit claiming recipe `rustfmt --edition 2024` whose committed tree includes a 1-line manual backdoor
- WHEN `cairn verify-recipe` replays the recipe on the parent tree
- THEN `replayed_tree_id != committed_tree_id` MUST fail closed non-zero and block `cairn readiness`

### Requirement: Review surfaces separate verified derived deltas from irreducible deltas

r[derive.cairn.review_partition] `kiln-review-core` MUST partition every PR diff into `verified_derived`, `irreducible_delta`, and `fod_pinned_boundary`, ensuring `pijul_residual` and `fod_inference` commits can never be exempted from review.

#### Scenario: Octet and Kiln readiness bind verified recipe receipts

r[derive.cairn.octet_binding] r[derive.cairn.kiln_gate]
- GIVEN a change with both `cairn.recipe-verification-receipt.v1` and `cargo octet check` BLAKE3 evidence
- WHEN `kiln-review-service` evaluates readiness
- THEN readiness passes only when both receipts bind to the exact tip `tree_id`
