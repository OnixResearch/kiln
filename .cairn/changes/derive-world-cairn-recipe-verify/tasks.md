## Phase 1: Cairn Recipe-Verification Core & CLI

- [x] [serial] Add `cairn.recipe-verification-receipt.v1` contract and `cairn verify-recipe` command upstream in `OnixResearch/cairn` (`cairn-core`, `cairn-cli`, `cairn-gate-contract`). r[derive.cairn.verify_recipe]
- [x] [parallel] Implement review-surface partitioning (`verified_derived`, `irreducible_delta`, `fod_pinned_boundary`) and bind `octet` BLAKE3 check bundles. r[derive.cairn.review_partition] r[derive.cairn.octet_binding]

## Phase 2: Kiln Review Service Integration & Tamper Controls

- [x] [serial] Wire `cairn verify-recipe` receipts into `kiln-adapter-cairn`, `kiln-review-core`, and `kiln-review-service` readiness gates. r[derive.cairn.kiln_gate]
- [x] [serial] Add negative smuggled-edit test (1-byte backdoor hidden inside a `rustfmt` commit) proving `cairn verify-recipe` fails closed, and validate via `workflows/derive-world-wave1-platform.ncl` (added `crates/kiln-conformance/tests/cairn_recipe_verify_wave1.rs` [3/3 passed], `kiln-adapter-cairn` 65/65, `kiln-review-core` 297/297, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave1-platform-receipt.json`). r[derive.cairn.tamper_fail_closed]
