---
name: index
summary: First-contact orientation for coding agents using Cairn.
sees_also: concepts, workflows, readiness, pitfalls
since: 0.2.1
---
# Cairn Agent Orientation

## What Cairn is

Cairn is a repository lifecycle and evidence ledger for requirement changes. It tracks specifications, change packages, stage gates, readiness, sync, and archive with deterministic receipts.

## When to use Cairn

- Use a **change** (`cairn change create` or `cairn new`) when behavior, policy, or a requirement in this repository will change.
- Use an **RFD** (`cairn collab rfd`) when a question is still open and needs structured discussion before a requirement exists.
- Use an **ADR** (`cairn collab adr`) when an architectural decision is made and needs explicit approvers and a supersession record.

## When not to use Cairn

- Do not use Cairn for typo, formatting, or comment-only fixes.
- Do not use Cairn for read-only questions, exploration, or explaining existing code.
- Do not initialize or create lifecycle state in a repository without `.cairn/` unless the operator explicitly asks.

## Invariants

- **Preview before `--execute`**: state-changing commands default to dry-run plans; inspect blockers before executing.
- **Explicit roots**: pass `--root` explicitly; never rely on implicit home-directory or ambient discovery.
- **No user-home writes**: Cairn operates on the declared project or store root only.
- **Envelope success is transport only**: `ok: true` or exit 0 from `cairn --machine` means the command ran, not that a gate passed or a change is ready.
- **Claims and pages grant no authority**: checked tasks, agent statements, and embedded `cairn agents` pages are never evidence and never satisfy gates, readiness, sync, or archive.

```sh
cairn status --root .
```
