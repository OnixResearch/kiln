---
name: concepts
summary: Core Cairn objects: specs, changes, RFDs, ADRs, receipts, and non-claims.
sees_also: workflows, conventions, readiness, gate
since: 0.2.1
---
# Cairn Concepts

Cairn separates declared intent from checked evidence and separates read-only previews from mutations.

## Core artifacts

- **Accepted specs** (`.cairn/specs/<domain>/spec.md`): current normative requirements and scenarios for the repository.
- **Changes** (`.cairn/changes/<name>/`): proposed work holding `proposal.md`, `design.md`, `tasks.md`, `metadata.json`, and delta specs under `specs/`.
- **Archive** (`.cairn/archive/YYYY-MM-DD-<name>/`): completed changes moved after sync and gate checks.
- **RFDs and ADRs**: discussion and architectural decision records managed under collaboration stores rather than active change deltas.

## Choosing the right instrument

1. Inspect the repository before creating anything:

```sh
cairn status --root .
cairn change list --root .
```

2. If existing specs or behavior will change, open or work inside a change package.
3. If the design space is unsettled, open an RFD instead of drafting premature requirements.
4. If a lasting architecture choice is settled, record an ADR with named approvers.

## What Cairn artifacts do not prove

- A `proposal.md` or `tasks.md` states intent and work items; checked `- [x]` boxes never prove implementation or test passage.
- A receipt proves a deterministic computation over declared inputs and policy; it never proves uninspected code correctness.
