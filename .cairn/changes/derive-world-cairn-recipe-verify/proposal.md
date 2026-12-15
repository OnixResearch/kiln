## Why

Human and agent reviewers waste hours scanning massive mechanical diffs (formatting sweeps, schema regenerations, cross-crate renames, `basalt` policy exports) where a single hidden malicious or buggy line can hide inside 10,000 mechanical lines. Conversely, Cairn (`OnixResearch/cairn`) already validates deterministic evidence bundles and Octet (`octet`) emits BLAKE3-pinned checked-Rust evidence, but neither currently separates **replay-verified derived changes** from **irreducible human-reviewable deltas**.

## What Changes

- Add `cairn verify-recipe` upstream in `OnixResearch/cairn` (`cairn-core`, `cairn-cli`, `cairn-gate-contract`) and wire it into `kiln-adapter-cairn` and `kiln-review-core`:
  - Replays each `hermetic_recipe` derivation referenced by a Cairn change in a clean Mantle sandbox via `crunch-attestation`.
  - Computes the exact **review surface partition**: `{verified_mechanical_drvs[], residual_review_patches[], fod_inference_drvs[]}` so reviewers inspect only the irreducible creative patch and FOD provenance.
- Extend `kiln-review-service` and `octet` (`kiln-adapter-valence`) so `cairn readiness` and `cairn release-readiness` require valid recipe-verification receipts for any change claiming mechanical/generated diff exemptions.
- Reject forged, stale, or mismatched receipts fail-closed (`EXIT != 0`) whenever a commit claims to be a `hermetic_recipe` whose sandbox replay diverges from the committed `tree_id`.

## Impact

- **Upstream Repos**: `OnixResearch/cairn` (`cairn-core`, `cairn-cli`, `cairn-gate-contract`), `octet` (checked-Rust evidence linkage).
- **Kiln Crates**: `crates/kiln-adapter-cairn`, `crates/kiln-cairn-service`, `crates/kiln-review-core`, `crates/kiln-review-service`, `crates/kiln-adapter-valence`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave1-platform.ncl`.
