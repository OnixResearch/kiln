---
name: readiness
summary: When to ask for readiness, how to read blockers, and what it never proves.
sees_also: gate, observe, workflows, pitfalls
since: 0.2.1
---
# Cairn Readiness

`cairn readiness` summarizes whether a change is ready for its next lifecycle transition by combining stage state, dependency blockers, and sync/archive preflight checks in one read-only view.

## When to run

Run `cairn readiness <change> --root PATH` before starting implementation on a change, and again before running `cairn sync` or `cairn archive`.

```sh
cairn readiness demo --root .
cairn readiness demo --root . --format summary
```

## How to read blockers

- Inspect `classification`, `stages`, `blockers`, and `actions` to find the exact missing prerequisite.
- For large changes, pass `--view agent --max-bytes N` to keep the response within your context budget.

## What readiness never proves

- Readiness is a local preflight view over declared artifacts and receipts; it does not prove code correctness, security, test adequacy, or release eligibility.
- An unblocked readiness state does not execute `cairn sync` or `cairn archive`; preview and execute those explicitly.
