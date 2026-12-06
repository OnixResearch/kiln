Read `RUN_DIR`, `WORKTREE_PATH`, `BASE_COMMIT`, and `DECISIONS_TSV` directly from the upstream prompt input.

Read `$RUN_DIR/before.json`, `$RUN_DIR/cargo-before.log`, `$RUN_DIR/conformance-before.log`, and the last 10 rows of `$DECISIONS_TSV`.

Goal: execute ONE grounded, verifiable deslopping hypothesis inside `$WORKTREE_PATH` that strictly improves at least one metric in `before.json` with zero regression on any other axis and full `kiln-conformance` preservation.

Protocol:
1. Check `$DECISIONS_TSV` first. If the last 2 attempts ended in `reverted` on the same premise, file, or debt axis, apply an attack-the-premise pivot: name the failed assumption explicitly, discard that premise, and pick a different root mechanism or debt axis.
2. Formulate ONE hypothesis before editing any file. Name the exact mechanism: target file, symbol or lint suppression or duplicated block, and which metric in `before.json` (`vein_matches`, `vein_dup_lines`, `prod_allow_suppressions`, `god_files_over_1500_loc`, `dead_code_warnings`, or `prod_loc`) will decrease.
3. Write a single non-empty line (plain UTF-8 text, 1 to 240 characters, no tabs or newlines) summarizing the hypothesis to `$RUN_DIR/hypothesis.txt`. The trusted gate rejects missing, empty, multi-line, or over-length hypothesis files.
4. Never stack untested edits. Apply only the single hypothesis for this attempt inside `$WORKTREE_PATH`. Do not bundle unrelated cleanups or cosmetic edits.

Hard Rules:
- Edit repository files ONLY inside `$WORKTREE_PATH`. Never modify `/home/brittonr/git/OnixResearch/kiln` directly.
- Never modify `crates/kiln-conformance/`, `tools/`, `workflows/`, `flake.lock`, `$RUN_DIR/trusted-tools/`, `$RUN_DIR/run.json`, `$RUN_DIR/verifier-hashes.sha256`, or `$DECISIONS_TSV`. Any verifier or harness tampering fails the gate.
- Preserve crate DAG boundaries and `#![no_std]` + `alloc` purity on core crates (`kiln-types`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`, `kiln-core`, `kiln-observe-core`).
- Preserve all external wire formats, authority boundaries, and fail-closed semantics.
- Never add `#[allow(...)]` for bug-class lints, and never introduce `unwrap()`, `expect()`, `panic!()`, `todo!()`, `split_at()`, or catch-all `_ =>` arms on domain enums.
- Never run Radicle mutation or publication commands, never create ad-hoc worktrees, and never run `git commit`, `jj commit`, or `push`. Leave `HEAD` at `BASE_COMMIT`.

Before finishing, run focused `cargo check --locked` and `cargo test --locked` on touched crates inside `$WORKTREE_PATH`. Report the hypothesis, files changed, checks run, and any blockers.
