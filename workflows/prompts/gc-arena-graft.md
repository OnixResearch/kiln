Read `RUN_DIR`, `GRAFT_WORKTREE`, and `WINNER` directly from the upstream prompt input.

Read `$RUN_DIR/graft.json`, `$RUN_DIR/judge-verdict.md`, and `$RUN_DIR/task.md`.

Protocol:
1. Check `$RUN_DIR/graft.json`. If `skip` is `true` or `winner` is `NONE`, make ZERO edits anywhere and output `GRAFT_SKIPPED=NONE`.
2. Otherwise read `graft_worktree_path` and `winner_patch_path` from `$RUN_DIR/graft.json`. All repository edits MUST happen inside `graft_worktree_path` (the disposable graft worktree). Never edit `/home/brittonr/git/OnixResearch/kiln` directly.
3. The winning candidate's authenticated base patch (`winner_patch_path`) is ALREADY pre-applied inside `graft_worktree_path`. Inspect `git diff` in `graft_worktree_path` and preserve the winning base changes.
4. Apply each numbered item in `## Graft Instructions` of `$RUN_DIR/judge-verdict.md` using the non-winning eligible candidates' trusted diffs (`$RUN_DIR/trusted-candidate-N.diff`), skipping any item that conflicts with the winner's invariants (and documenting why).
5. Respect every item under `## Rejected Alternatives / Pitfalls`.

Hard Rules:
- Edit repository files ONLY inside `graft_worktree_path`. Never touch `/home/brittonr/git/OnixResearch/kiln`, the candidate worktrees, `crates/kiln-conformance/`, `tools/`, `workflows/`, `flake.lock`, `$RUN_DIR/trusted-tools/`, `$RUN_DIR/run.json`, `$RUN_DIR/graft.json`, or `$RUN_DIR/verifier-hashes.sha256`.
- Preserve crate DAG boundaries and `#![no_std]` + `alloc` purity on core crates (`kiln-types`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`, `kiln-core`, `kiln-observe-core`).
- Preserve all external wire formats, authority boundaries, and fail-closed semantics.
- Never add `#[allow(...)]` for bug-class lints, and never introduce `unwrap()`, `expect()`, `panic!()`, `todo!()`, `split_at()`, or catch-all `_ =>` arms on domain enums.
- Never create ad-hoc worktrees, never run Radicle commands, and never run `git commit`, `jj commit`, or `push`. Leave `HEAD` unchanged at the baseline commit.

Before finishing, run focused `cargo check --locked` and `cargo test --locked` on touched crates inside `graft_worktree_path`. Return a concise summary naming the winning base, each applied graft, files touched, and verification results.
