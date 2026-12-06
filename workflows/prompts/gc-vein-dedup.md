Read the run context passed to you (`RUN_DIR`, `RUN_ID`, `DECISIONS_TSV`, `TRUSTED_TOOLS_DIR`, `VEIN_BIN`). Inspect `$RUN_DIR/vein-report.json` and `$RUN_DIR/vein-extract-plan.txt` produced by the audit stage.

Goal: perform at most ONE small, behavior-preserving deduplication or shared-seam extraction in `OnixResearch/kiln`.

Refactoring discipline:
1. Pin the behavior contract before editing. Add or verify a focused characterization test or equivalence check that exercises the duplicated paths. Typechecking and linting do not pin behavior.
2. Take a fresh per-pass baseline before editing (keep `$RUN_DIR/score-before.json` untouched for the overall workflow gate):
   - `cargo check --locked --workspace --all-targets > "$RUN_DIR/cargo-check-pass-before.log" 2>&1`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" measure --repo /home/brittonr/git/OnixResearch/kiln --vein-bin "$VEIN_BIN" --cargo-log "$RUN_DIR/cargo-check-pass-before.log" --out "$RUN_DIR/score-pass-before.json"`
3. Subtract before adding. Move every caller to the shared helper or type and delete the old duplicate code and legacy APIs in the same pass. Leave zero compatibility shims or dead wrappers behind.
4. Measure reader load and score impact against your per-pass baseline using matching inputs:
   - `cargo check --locked --workspace --all-targets > "$RUN_DIR/cargo-check-vein.log" 2>&1`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" measure --repo /home/brittonr/git/OnixResearch/kiln --vein-bin "$VEIN_BIN" --cargo-log "$RUN_DIR/cargo-check-vein.log" --out "$RUN_DIR/score-vein-check.json"`
   - `"$TRUSTED_TOOLS_DIR/kiln-gc-score" compare "$RUN_DIR/score-pass-before.json" "$RUN_DIR/score-vein-check.json" --strict`
   Revert your edit in full if it adds indirection that hurts readability or fails strict score progress.
5. Lower ceilings in `crates/kiln-conformance/tests/repo_invariants.rs` when your change reduces tracked debt below a configured limit. Never relax a limit.
6. Record every kept decision, skipped candidate, or revert in `"$DECISIONS_TSV"` using:
   `"$TRUSTED_TOOLS_DIR/kiln-decision-log" append "$DECISIONS_TSV" vein-dedup "<decision>" "<why>" "<evidence>" "<result>"`

Boundary rules:
- Never modify anything under `tools/`, `workflows/`, `scripts/import-pinned-source.sh`, or `tests/import-pinned-source-pins.sh`.
- Keep all crate DAG boundaries and `#![no_std]` + `alloc` purity on core crates (`kiln-types`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`, `kiln-core`, `kiln-observe-core`). Never pull provider, I/O, or async crates into pure cores.
- Prefer one cohesive helper or shared type inside the owning crate or an existing dependency crate. Skip speculative or cosmetic extractions.
- Never add `#[allow(...)]` or `#[expect(...)]` for bug-class lints. Never introduce `unwrap()`, `expect()`, `panic!()`, `split_at()`, or `_ =>` catch-all arms on domain enums.
- Never edit `flake.lock`, run Radicle publication commands, or commit, push, or revert unrelated operator edits.
- If the Vein report shows no safe extraction above the threshold, make zero code edits, log the skip to `"$DECISIONS_TSV"`, and output `NO_SAFE_EXTRACTION`.

Run focused `cargo check` and `cargo test` on touched crates before stopping. Return a short summary of changed files, checks run, decision-log entries, and any blockers.
