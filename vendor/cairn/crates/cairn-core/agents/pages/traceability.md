---
name: traceability
summary: Checking requirement-to-implementation and verification markers.
sees_also: gate, readiness, workflows, concepts
since: 0.2.1
---
# Cairn Traceability

Cairn links normative `r[...]` requirement identifiers in specs to `r[impl ...]` and `r[verify ...]` annotations in source and test files.

## When to run

Run `cairn traceability coverage --root PATH` after adding or editing requirements or tests to verify that no requirement is uncovered and no marker references a missing requirement ID.

```sh
cairn traceability coverage --root .
cairn traceability coverage --root . --json
```

## How to read results

- Check `covered`, `uncovered`, and `dangling` counts in the report.
- Fix dangling references before running `cairn sync` or `cairn archive`.

## What traceability does not prove

- A `r[verify ...]` marker links a requirement ID to a test location; it does not prove that the test thoroughly tests every edge case or that the implementation is bug-free.
