# Proposal: Gate Kiln Merge-Train with Octet/Vein/Kamacite and Burn Down Live Kiln<->Cairn Drift

## Why
Live Wave 40 dogfooding of `OnixResearch/kiln` + `OnixResearch/cairn` detected **605 semantic drift findings (23 high-confidence weaker)**. Currently merge-train does not reject PRs introducing weaker validators or unverified duplicates, nor does it verify chained `kamacite` proof receipts.

## What Changes
- Add a merge-train verification gate running `cargo-octet seams --diff-base origin/main --fail-on-weaker-drift` on every PR.
- When a PR touches `EquivCerts.lean` or `RustNickelEquivCerts.lean`, require passing `compiler-lab validate vein-equiv` (strict 3 axioms) chained into `kamacite-validate validate-vein-proof-cert --compiler-lab-audit`.
- Enroll `vein/workflows/fleet-convergence.ncl` as a scheduled fleet workflow and burn down all 23 live `kiln <-> cairn` high-confidence weaker drifts to 0.

## Impact

- **Repos**: `OnixResearch/kiln` (`kiln-review-core::merge_train::vein_gate`, `kiln-fleet`), `OnixResearch/cairn`, `OnixResearch/vein`.
- **Verification**: Enforced via `MergeTrainState::evaluate_vein_gate` and `cargo-octet seams --fail-on-weaker-drift`.
