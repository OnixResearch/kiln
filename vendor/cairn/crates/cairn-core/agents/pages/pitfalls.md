---
name: pitfalls
summary: Common mistakes agents make with Cairn flags, authority, and state.
sees_also: readiness, gate, conventions, machine-mode
since: 0.2.1
---
# Common Cairn Pitfalls

- **Confusing exit 0 with readiness or pass**: `cairn validate`, `cairn gate`, `cairn readiness`, and `cairn sync` print JSON receipts with exit 0 even when `valid: false`, `verdict: "FAIL"`, or `blocked: true`. Always inspect the JSON fields.
- **Inventing `.cairn/` where none exists**: never run `cairn init` or `cairn change create` in an uninitialized repo unless the user asked to adopt Cairn.
- **Skipping preview before `--execute`**: always run the dry-run preview first, read `reasons` / `blockers`, and pass the reviewed `plan_hash` when required.
- **Assuming checkbox tasks are evidence**: marking `- [x]` in `tasks.md` satisfies structure only when backed by real test, trace, and artifact checks.
- **Reading `docs/` instead of the binary**: installed or copied guides can drift from the running binary. Run `cairn agents` and `cairn agent workflow show` for the active CLI's own contract.

```sh
cairn status --root .
cairn validate --root .
```
