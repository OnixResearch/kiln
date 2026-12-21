---
name: gate
summary: When to run stage gates, how to read verdicts, and what they omit.
sees_also: readiness, traceability, workflows, pitfalls
since: 0.2.1
---
# Cairn Stage Gates

Stage gates check structural completeness, substance thresholds, traceability markers, and policy rules for a change stage (`proposal`, `design`, or `tasks`).

## When to run

Run `cairn gate <stage> <change> --root PATH` before moving to the next authoring stage and before attempting `cairn sync` or `cairn archive`.

```sh
cairn gate proposal demo --root .
cairn gate tasks demo --root .
```

## How to read the receipt

- Inspect `verdict` (`PASS` vs `FAIL`), `issues`, and `evidence_summary` rather than assuming exit 0 means pass.
- In `tasks` stage, Cairn also inspects probe evidence bindings declared by policy without running arbitrary shell commands inline.

## What a gate does not prove

- A passing `proposal` or `design` gate checks structure and policy bounds; it does not evaluate whether the design is sound.
- A passing `tasks` gate does not prove that code compiles, tests pass, or runtime behavior matches requirements. Run the project's test suite and checks separately.
