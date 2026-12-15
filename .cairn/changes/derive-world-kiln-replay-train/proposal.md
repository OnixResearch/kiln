## Why

Kiln's merge train currently rebases and tests static commits one after another, paying full rebase-conflict and rebuild costs whenever concurrent agents touch overlapping mechanical surfaces (formatting, policy JSON exports, identifier renames, lockfiles). Worse, agents spend dozens of exploratory shell/edit turns and discard the command history, leaving reviewers with bloated diffs.

Built on Wave 0 (`derive-world-mantle-vcs-core`), Kiln can replace its static merge train with a **Derivation Replay Train**, maintain **floating Guardrail Tip derivations** (`rustfmt`, `cargo octet check --fix`, `basalt` policy export, `cairn validate`) at the tip of every active branch, and run a **Recipe Distillation** pass that compresses messy agent trajectories into minimal replayable Mantle recipes + residual Pijul patches.

## What Changes

- Upgrade `kiln-core` merge-train admission (`kiln_merge_train_*`, `kiln-ci-core`, `kiln-adapter-jj`, `kiln-adapter-mantle`) to replay derivation commits sequentially onto the moving trunk head with BLAKE3 early cutoff.
- Support declared **floating tip derivations** per repository (`.cairn/floating-tips.ncl`) so work inserted before the tip automatically triggers sandboxed replay of formatters, policy exporters (`basalt` `contracts/generated/policy.json`), and `octet` mechanical fixers.
- Add a **Recipe Distiller** (`kiln-implementer` + `kiln-adapter-mantle`) that inspects an agent's session trace and resulting tree diff, factors out reproducible mechanical commands (AST codemods, `cargo fmt`, generated exports) into `hermetic_recipe` commits, and isolates only the irreducible hand-authored delta into a compact `pijul_residual` commit.

## Impact

- **Crates**: `crates/kiln-core`, `crates/kiln-ci-core`, `crates/kiln-implementer`, `crates/kiln-adapter-jj`, `crates/kiln-adapter-mantle`, `crates/kiln-adapter-pijul`, `crates/kiln-adapter-basalt`, `crates/kiln-adapter-valence`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave1-platform.ncl`.
