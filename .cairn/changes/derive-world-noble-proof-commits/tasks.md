## Phase 1: Joint Code + Proof-Tactic Commit Derivation

- [ ] [serial] Author `mantle.vcs.proof-commit.v1` pairing Rust/Noble edits with `vermilion` Lean 4 proof-tactic recipes and offline triple-kernel replay gates (`nanoda_bin`, `con-ron`, `leanchecker-paranoid`). r[derive.noble.proof_commit]
- [ ] [parallel] Ensure broken/sorry/failing-kernel commits fail closed before `tree_id` publication in `crunch-store` and `noble-store-core`. r[derive.noble.unrepresentable_broken]

## Phase 2: Floating `.npkg` Tip & Early-Cutoff Ceremony Skip

- [ ] [serial] Wire `noble-pack` + `noble-pinned-spec-manifest/v2` as a floating tip derivation with `.text` BLAKE3 early cutoff so proof-only refactors reuse prior `.npkg` + LMS/HSS signatures. r[derive.noble.floating_npkg_cutoff]
- [ ] [serial] Link `noble-iroh-store` newline-aligned chunked `leanexport` dedup to `mantle-vcs` `drv_id`s and pass `workflows/derive-world-wave3-frontier.ncl`. r[derive.noble.iroh_chain]
