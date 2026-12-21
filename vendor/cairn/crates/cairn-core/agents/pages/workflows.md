---
name: workflows
summary: Routing from current project state to exact stage instructions and drain plans.
sees_also: concepts, readiness, gate, conventions
since: 0.2.1
---
# Cairn Workflows

Do not guess stage rules from memory. Ask Cairn for the active change's workflow state and current stage instructions, and consult installed entry guides when present.

## Routing to exact current instructions

1. Inspect overall workflow status for a change:

```sh
cairn workflow status demo --root .
```

2. Request exact instructions for the active artifact (`proposal`, `design`, `tasks`, or `spec`):

```sh
cairn workflow instructions proposal --change demo --root .
```

3. Inspect generated workflow descriptors or entry guides shipped by policy:

```sh
cairn agent workflow show apply
```

4. Before landing a completed change, preview `cairn sync` and `cairn archive` (which require passing readiness and gates):

- Preview sync: `cairn sync CHANGE --root PATH`
- Preview archive: `cairn archive CHANGE --root PATH`

## Non-claims

Workflow instructions tell you the current policy's routes and required evidence; reading them does not satisfy any stage gate or completion check.
