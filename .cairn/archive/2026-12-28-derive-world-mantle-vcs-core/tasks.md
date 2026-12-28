## Phase 1: Canonical Commit-Derivation Contract & Upstream Mantle Core

- [x] [serial] Author `mantle.vcs.commit-derivation.v1` Nickel contract and canonical Preserves/BLAKE3 hash framing (`drv_id`, `tree_id`, `hermetic_recipe`, `pijul_residual`, `fod_inference`) upstream in `OnixResearch/mantle` (`crunch-source-core`, `mantle-build-contract`). r[derive.vcs.schema] r[derive.vcs.fod]
- [x] [parallel] Implement sandboxed commit-derivation materializer and `crunch-attestation` receipt emission in `OnixResearch/mantle` (`crunch-build`, `crunch-store`, `crunch-attestation-core`). r[derive.vcs.sandbox] r[derive.vcs.verify]
- [x] [parallel] Implement content-addressed early-cutoff lookup and causal-trace indexing in `OnixResearch/mantle` (`crunch-delta-core`, `mantle-causal-trace-core`). r[derive.vcs.early_cutoff]

## Phase 2: Kiln `jj` + `pijul` + `iroh` Backend Integration

- [x] [serial] Implement `kiln-adapter-jj` + `kiln-adapter-mantle` custom commit backend supporting `drv` recording, intent-preserving rebase replay, and early-cutoff short-circuiting. r[derive.vcs.rebase_replay] r[derive.vcs.early_cutoff]
- [x] [parallel] Wire `kiln-adapter-pijul` to emit compact `pijul_residual` derivations for hand-edited working-copy snapshots instead of raw full-file copies. r[derive.vcs.pijul_residual]
- [x] [parallel] Wire `kiln-adapter-iroh` to replicate derivation graphs and lazily fetch/serve materialized trees by BLAKE3 `tree_id` as a peer binary cache. r[derive.vcs.iroh_cache]

## Phase 3: Negative Fault Tests & Wave 0 Gate

- [x] [serial] Add negative conformance tests verifying tampered `tree_id` receipts, undeclared network/ambient filesystem access, and unpinned FOD outputs fail closed. r[derive.vcs.sandbox] r[derive.vcs.verify] r[derive.vcs.fod]
- [x] [serial] Run `workflows/derive-world-wave0-mantle-vcs.ncl` and record Wave 0 pass receipt (`nickel typecheck` + `nickel export` PASS, `cairn change show` + `cairn validate` 0 findings, `cargo test --locked -p kiln-adapter-mantle -p kiln-adapter-jj -p kiln-adapter-pijul -p kiln-adapter-iroh -p kiln-workspace-branchfs` 225 passed / 0 failed; receipt recorded at `evidence/derive-world/wave0-mantle-vcs-receipt.json`). r[derive.vcs.schema] r[derive.vcs.rebase_replay]
