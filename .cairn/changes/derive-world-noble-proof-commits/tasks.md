## Phase 1: Joint Code + Proof-Tactic Commit Derivation

- [x] [serial] Author `mantle.vcs.proof-commit.v1` pairing Rust/Noble edits with `vermilion` Lean 4 proof-tactic recipes and offline triple-kernel replay gates (`nanoda_bin`, `con-ron`, `leanchecker-paranoid`). r[derive.noble.proof_commit]
- [x] [parallel] Ensure broken/sorry/failing-kernel commits fail closed before `tree_id` publication in `crunch-store` and `noble-store-core`. r[derive.noble.unrepresentable_broken]

## Phase 2: Floating `.npkg` Tip & Early-Cutoff Ceremony Skip

- [x] [serial] Wire `noble-pack` + `noble-pinned-spec-manifest/v2` as a floating tip derivation with `.text` BLAKE3 early cutoff so proof-only refactors reuse prior `.npkg` + LMS/HSS signatures. r[derive.noble.floating_npkg_cutoff]
- [x] [serial] Link `noble-iroh-store` newline-aligned chunked `leanexport` dedup to `mantle-vcs` `drv_id`s and pass `workflows/derive-world-wave3-frontier.ncl`. r[derive.noble.iroh_chain] (Verified: `LeanexportChunkStore`, `chunk_leanexport_newline_aligned`, `reassemble_leanexport_verified`, `NobleProofCommitChainLink`, `record_noble_proof_chain_link`, `verify_noble_proof_chain_link`, `verify_floating_npkg_early_cutoff` + positive/negative tamper tests in `crates/kiln-adapter-mantle/src/noble_proof_chain.rs`, `nickel typecheck` PASS on `workflows/derive-world-wave3-frontier.ncl`.)
