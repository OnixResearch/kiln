---
name: conventions
summary: Repository layout, explicit roots, preview-first mutations, and pointers.
sees_also: concepts, workflows, machine-mode, pitfalls
since: 0.2.1
---
# Cairn Conventions

## Native layout and explicit roots

Cairn uses `.cairn/` (`specs/`, `changes/`, `archive/`) as its native layout. Pass `--root PATH` explicitly on lifecycle commands instead of guessing from ambient directories.

## Preview-first mutations

Commands that write lifecycle state (`cairn sync`, `cairn archive`, `cairn agent workflow pointer`) emit a deterministic plan and `plan_hash` by default without mutating files. Inspect the preview plan and pass `--execute` only when the plan is unblocked and reviewed.

```sh
cairn validate --root .
cairn doctor --root .
```

## Repository pointer line

When an operator wants repository instruction files (`AGENTS.md`, `CLAUDE.md`, `GEMINI.md`) to point agents at `cairn agents`, use the preview-first pointer helper:

```sh
cairn agent workflow pointer --root .
```

The pointer helper inspects existing files only, never creates new files, skips symlinked candidates, and grants no lifecycle authority.
