## Phase 1: Replay Train & Floating Tip Contract

- [x] [serial] Define `.cairn/floating-tips.ncl` contract and wire floating-tip auto-replay into `kiln-adapter-jj` + `kiln-adapter-mantle`. r[derive.train.floating_tips]
- [x] [serial] Upgrade Kiln merge train (`kiln-core`, `kiln-ci-core`) to replay candidate derivation chains onto moving trunk with BLAKE3 early-cutoff CI reuse. r[derive.train.replay_merge] r[derive.train.early_cutoff_ci]

## Phase 2: Agent Session Recipe Distillation

- [x] [parallel] Implement `kiln-implementer` Recipe Distiller factoring reproducible mechanical transforms out of agent trajectories into `hermetic_recipe` + minimal `pijul_residual` commits. r[derive.train.distill]
- [x] [parallel] Add equivalence gate asserting `materialize(base, distilled_chain) == raw_final_tree_id` before candidate submission. r[derive.train.distill_equiv]

## Phase 3: Conformance & Negative Tests

- [x] [serial] Add multi-agent concurrent-rename replay tests and failing floating-tip dequeue tests in `kiln-conformance`, then pass `workflows/derive-world-wave1-platform.ncl` (added `crates/kiln-conformance/tests/replay_train_wave1.rs` [3/3 passed], `kiln-conformance` 97/97, `kiln-ci-core --lib` 298/298, `kiln-implementer --lib` 105/105, `nickel typecheck`+`export` PASS; receipt at `evidence/derive-world/wave1-platform-receipt.json`). r[derive.train.replay_merge] r[derive.train.floating_tips]
