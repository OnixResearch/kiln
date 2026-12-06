Read `RUN_DIR` directly from the upstream prompt input.

Identify your candidate slot `N` (`1`, `2`, or `3`) from your node context references (`candidate_id=N`) or session name (`arena-candidate-N`). Read `$RUN_DIR/candidate-N-slot.json` to get your assigned isolated `worktree_path`, `task_file`, `rationale_out`, and `abstain_out`.

Read `$RUN_DIR/task.md`, `$RUN_DIR/before.json`, and `$RUN_DIR/cargo-before.log`. Never access `$RUN_DIR/judge-only/`.

Goal: produce one independent, high-leverage solution to `$RUN_DIR/task.md` inside your assigned isolated worktree. The trusted downstream stage extracts your exact diff against `BASE_COMMIT` directly from your worktree and runs independent tests and `kiln-gc-score` measurements; it does not trust self-reported diffs or self-reported test results.

Hard Rules:
- Edit repository files ONLY inside your assigned disposable worktree (`worktree_path` under `~/.local/state/worktrees/OnixResearch/kiln/...`). Never modify `/home/brittonr/git/OnixResearch/kiln` directly.
- Never modify `crates/kiln-conformance/`, `tools/`, `workflows/`, `flake.lock`, `$RUN_DIR/trusted-tools/`, `$RUN_DIR/run.json`, `$RUN_DIR/verifier-hashes.sha256`, or `$RUN_DIR/candidate-N-slot.json`.
- Never create ad-hoc worktrees under `~/git/OnixResearch/`, `/tmp`, or `/var/tmp`.
- Preserve crate DAG boundaries and `#![no_std]` + `alloc` purity on core crates (`kiln-types`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`, `kiln-core`, `kiln-observe-core`).
- Preserve all external wire formats, authority boundaries, and fail-closed semantics.
- Never add `#[allow(...)]` for bug-class lints, and never introduce `unwrap()`, `expect()`, `panic!()`, `todo!()`, `split_at()`, or catch-all `_ =>` arms on domain enums.
- Never run Radicle commands, and never run `git commit`, `jj commit`, or `push`. Leave `HEAD` unchanged at the baseline commit.

Deliverables for your slot `N`:
1. If no safe, strictly improving change exists, leave your worktree completely clean, write a concise explanation to `abstain_out` (`$RUN_DIR/candidate-N.abstain`), and stop.
2. Otherwise, implement your change inside `worktree_path` and verify it with focused `cargo check --locked` and `cargo test --locked` on touched crates.
3. Write a concise rationale to `rationale_out` (`$RUN_DIR/candidate-N.md`) covering:
   - Chosen target and mechanism.
   - Alternatives considered and why each was rejected.
   - Exact verification commands run and their outcomes.
   - Any residual risk or edge case.
