# Noble + Vermilion Proof-Carrying Commits Specification Delta

## Purpose

Make broken proofs unrepresentable in `mantle-vcs` history by fusing code edits with Vermilion Lean 4 proof-tactic derivations, offline triple-kernel verification, and early-cutoff `.npkg` packaging.

## ADDED Requirements

### Requirement: Proof-carrying commits materialize only after triple-kernel Lean + Verus acceptance

r[derive.noble.proof_commit] Every `mantle.vcs.proof-commit.v1` derivation MUST execute `vermilion` VC translation, Verus checking, and triple-kernel Lean 4.35 replay (`nanoda_bin`, `con-ron --verified --jobs=1`, `leanchecker-paranoid --fresh`) inside an offline Mantle sandbox before materializing a verified `tree_id`.

### Requirement: Broken or incomplete proofs fail closed before tree publication

r[derive.noble.unrepresentable_broken] Any `sorry`, unproved verification condition, or Lean kernel rejection in a `mantle.vcs.proof-commit.v1` derivation MUST fail closed and prevent `tree_id` publication in `crunch-store` and `noble-store-core`.

### Requirement: Proof-only refactors trigger early cutoff on `.npkg` packaging and LMS/HSS signing

r[derive.noble.floating_npkg_cutoff]
- GIVEN a proof-carrying commit that refactors Lean tactics or Rust comments without altering the compiled `.text` bytes or `noble-pinned-spec-manifest/v2`
- WHEN the floating `noble-pack` tip derivation evaluates
- THEN `BLAKE3(.text + manifest)` matches the prior tip and early cutoff MUST reuse the existing `.npkg` and LMS/HSS signature without triggering a new key ceremony

### Requirement: `noble-iroh-store` preserves full derivation-to-`.npkg` BLAKE3 chain provenance

r[derive.noble.iroh_chain] Every `.npkg` stored in `noble-store-core` / `noble-iroh-store` MUST record its producing `drv_id`, `vermilion` tactic digest, and triple-kernel attestation digest without conflating package authentication with theorem replay.

#### Scenario: Unchanged floating noble-pack tip hits early cutoff

- GIVEN an existing signed `.npkg` whose `BLAKE3(.text + manifest)` matches the new floating tip
- WHEN the `noble-pack` tip derivation evaluates
- THEN early cutoff reuses the existing `.npkg` and signature without invoking a new signing ceremony
