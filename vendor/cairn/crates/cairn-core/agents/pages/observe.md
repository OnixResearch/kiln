---
name: observe
summary: Bounded read-only observation views for active work, readiness, and context.
sees_also: readiness, workflows, machine-mode, pitfalls
since: 0.2.1
---
# Cairn Bounded Observation

Use `cairn observe` when a repository has many changes or large artifacts and you need bounded, paginated, or diff-friendly read-only views instead of loading full trees into context.

## When to use

- `active`: inspect active changes within a page-entry and byte budget.
- `readiness`: inspect a specific change's readiness with bounded entries.
- `context`: inspect bounded project context.

```sh
cairn observe active --root .
cairn observe readiness demo --root .
```

## Reading the output

- Check truncation and pagination fields (`cursor`, `complete`, `mode`) before assuming you saw every entry.
- Use `cairn context` when you need declared project profile and workflow metadata for a specific artifact or operation.

```sh
cairn context --root .
```

## Non-claims

Bounded observation reports what fit inside the requested byte and entry budget; an empty or truncated page never implies absence of blockers elsewhere.
