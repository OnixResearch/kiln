# Tasks

- [x] [serial] Triage live high-confidence weaker drifts between `OnixResearch/kiln` and `OnixResearch/cairn` and fix all genuine weaker validator bugs in `OnixResearch/kiln` (see triage summary below; remaining `OnixResearch/cairn` sites tracked in Cairn). r[kiln.merge_train.vein_gate] r[kiln.merge_train.vein_gate.weaker_drift]
- [x] [parallel] Add `cargo-octet seams --diff-base origin/main --fail-on-weaker-drift` merge-train gate configuration & pure evaluator (`ProofCertGateConfig`, `VeinMergeTrainGate`, `OctetSeamDriftReport`) to `kiln-review-core::merge_train::vein_gate`, `MergeTrainPolicy`, `MergeTrainState`, `VerificationProfile`, and `kiln-fleet::config::render_proof_carrying_verification_profile`. r[kiln.merge_train.vein_gate] r[kiln.merge_train.vein_gate.weaker_drift]
- [x] [parallel] Add `compiler-lab` + `kamacite` (`kamacite.vein-proof-cert-receipt.v1`) receipt verification check for PRs touching Lean proof certificates (`EquivCerts.lean`, `RustNickelEquivCerts.lean`) with strict 3-axiom + `cert_blake3`/`audit_blake3` chaining. r[kiln.merge_train.vein_gate] r[kiln.merge_train.vein_gate.proof_cert_receipt]
- [x] [serial] Enroll `vein/workflows/fleet-convergence.ncl` in Kiln across all 14 enrolled OnixResearch/Kiln repositories (`workflows/vein-fleet-convergence.ncl` pinned to upstream commit `63e4a9008b6b2ad82050c88a89796ecb95ef5be5`, declarative manifest `config/vein-fleet-convergence-enrollment.ncl` + contract `config/vein-fleet-convergence-enrollment-contracts.ncl`, verification receipt `evidence/fleet-convergence/enrollment-receipt.json`, and fail-closed conformance suite `crates/kiln-conformance/tests/fleet_convergence_enrollment.rs`). r[kiln.merge_train.fleet_convergence] r[kiln.merge_train.fleet_convergence.enrollment]
- [x] [parallel] Add unit and integration tests verifying a weaker-drift PR with a concrete witness is rejected by merge-train, an uncertified Lean cert PR fails closed, and a proof-carrying fix with a chained `kamacite` + `compiler-lab` receipt passes (`crates/kiln-review-core/tests/vein_merge_train_gate.rs` and `crates/kiln-conformance/tests/fleet_convergence_enrollment.rs`). r[kiln.merge_train.vein_gate.weaker_drift] r[kiln.merge_train.vein_gate.proof_cert_receipt] r[kiln.merge_train.fleet_convergence.enrollment]

## Live `kiln <-> cairn` Semantic Drift Triage Summary (Wave 41)

Scanned `OnixResearch/kiln` (`w41-merge-gate` worktree) vs `OnixResearch/cairn` with `vein --no-cache --find-semantic-drift --json`:

### Fixed in `OnixResearch/kiln` (verified 0 remaining hex/digest drifts on re-scan)
1. **`verification/chaoscontrol/src/fleet_cas_and_liveness_chaos.rs::is_valid_b3_digest`** (high-confidence `strictly-weaker`, witness `"b3:AAAA...AAAA"`): accepted uppercase hex for `b3:` BLAKE3 digests. Tightened to canonical lowercase 64-hex (`b.is_ascii_digit() || matches!(b, b'a'..=b'f')`) with regression test `uppercase_b3_digest_is_rejected_as_non_canonical`.
2. **`crates/kiln-adapter-github/src/landing.rs::commit`** (`strictly-weaker`, witness `"AAAA...AAAA"`): accepted uppercase hex for 40/64-char git commit SHAs. Tightened to canonical lowercase hex with regression test `uppercase_commit_sha_is_rejected_as_non_canonical`.

### Intentional Domain Differences in `OnixResearch/kiln` (kept as-is)
- **`crates/kiln-radicle-ci/src/patch.rs::label`** (witness `"D"`): Radicle CI patch/profile labels intentionally permit ASCII alphanumeric `[A-Za-z0-9._-]` (unlike Cairn lowercase-only check-evidence labels).
- **`crates/kiln-web-service/src/accessmod/mod.rs::label`** (witness `"?"`): Tailnet principal display labels and login names intentionally permit printable ASCII (`b' '..=b'~'`).
- **`crates/kiln-web-service/src/runbooks/policy/syntax.rs::valid_description_text`** (witness `""`): optional runbook description text intentionally permits empty strings.

### Remaining High-Confidence Weaker Drifts in `OnixResearch/cairn` (outside `kiln` repo)
- `is_blake3_hex` (11 sites in `cairn-cli` / `cairn-core`, witness `"AAAA...AAAA"`): uppercase hex accepted.
- `digest` (2 sites in `cairn-core`, witness `"b3:AAAA...AAAA"`): uppercase hex accepted.
- `is_stable_id` (1 site in `cairn-core/src/verified/structured_lifecycle.rs`, witness `""`): missing non-empty guard.
