Read the run context passed to you (`RUN_DIR`, `RUN_ID`, `DECISIONS_TSV`, `TRUSTED_TOOLS_DIR`, `VEIN_BIN`). Inspect `$RUN_DIR/hygiene-audit.txt`, `$RUN_DIR/cargo-check-before.log`, and `$RUN_DIR/conformance-baseline.log` produced by the audit stage.

Goal: execute at most ONE small, low-risk garbage-collection cleanup in `OnixResearch/kiln`, in this priority order:
1. Dead code, unreachable modules, unused workspace or crate dependencies, or orphaned scripts, fixtures, and configs left behind by retired surfaces.
2. Stale documentation references or broken links without growing documentation byte budgets.
3. One bug-class lint suppression (Tier 1 or Tier 2 Octet or Clippy) removed with a typed root-cause fix rather than moving or widening `#[allow(...)]`.

Refactoring discipline:
1. Pin the behavior contract first. Verify or add a characterization test or equivalence check for the affected code path before changing or deleting symbols. Typechecking and linting do not pin behavior.
2. Take a fresh per-pass baseline before editing (keep `$RUN_DIR/score-before.json` untouched for the overall workflow gate):
   - `cargo check --locked --workspace --all-targets > "$RUN_DIR/cargo-check-pass-before.log" 2>&1`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" measure --repo /home/brittonr/git/OnixResearch/kiln --vein-bin "$VEIN_BIN" --cargo-log "$RUN_DIR/cargo-check-pass-before.log" --out "$RUN_DIR/score-pass-before.json"`
3. Subtract before adding. Migrate every remaining caller and delete the retired API, dead module, or unused helper in the same pass. Leave zero compatibility shims behind.
4. Check reader load and score impact against your per-pass baseline using matching inputs:
   - `cargo check --locked --workspace --all-targets > "$RUN_DIR/cargo-check-cleanup.log" 2>&1`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" measure --repo /home/brittonr/git/OnixResearch/kiln --vein-bin "$VEIN_BIN" --cargo-log "$RUN_DIR/cargo-check-cleanup.log" --out "$RUN_DIR/score-cleanup-check.json"`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" compare "$RUN_DIR/score-pass-before.json" "$RUN_DIR/score-cleanup-check.json" --strict`
   Revert the change in full if it increases reader load or fails strict score progress.
5. Lower ceilings in `crates/kiln-conformance/tests/repo_invariants.rs` whenever debt drops below a tracked limit. Never relax a limit.
6. Record every kept decision, skipped candidate, or revert in `"$DECISIONS_TSV"` using:
   `"$TRUSTED_TOOLS_DIR/kiln-decision-log" append "$DECISIONS_TSV" dead-code-cleanup "<decision>" "<why>" "<evidence>" "<result>"`

Boundary rules:
- Never modify anything under `tools/`, `workflows/`, `scripts/import-pinned-source.sh`, or `tests/import-pinned-source-pins.sh`.
- Preserve all external wire formats, authority boundaries, fail-closed semantics, and `crates/kiln-conformance/` invariant checks.
- Never add `unwrap()`, `expect()`, `panic!()`, `todo!()`, `split_at()`, or embedded `.js`, `.css`, or `.html` files under `crates/*/src/`.
- Never edit `flake.lock`, run Radicle publication commands, or commit, push, or revert unrelated operator edits.
- If no safe cleanup candidate is found, make zero code edits, log the skip to `"$DECISIONS_TSV"`, and output `NO_CLEANUP_NEEDED`.

Run focused `cargo check` and `cargo test` on touched crates before stopping. Return a short summary of changed files, checks run, decision-log entries, and any blockers.
