---
name: machine-mode
summary: Structured JSON envelopes, exit classes, and machine-mode guarantees.
sees_also: conventions, readiness, pitfalls, workflows
since: 0.2.1
---
# Cairn Machine Mode

Prefix any admitted command with `--machine` (`cairn --machine <command> [args]`) to receive one versioned JSON envelope on stdout with `schema_version`, `ok`, `command`, `exit_class`, `result`, `diagnostics`, and `non_claims`.

## Selecting machine output vs `--format json`

- Default mode `cairn agents <topic> --format json` prints a single `cairn.agents.page.v1` JSON object directly and requires no project policy.
- Machine mode `cairn --machine agents [topic]` wraps the same object in the machine envelope (`result`), using the loadable machine-contract policy.

```sh
cairn agents readiness --format json
```

## Exit classes and failure handling

- `ok: true` means the CLI executed the command and produced a structured result; always inspect fields inside `result` (such as `valid`, `verdict`, or `blocked`).
- Exit status `2` with `exit_class: "invalid_arguments"` means the command, topic, or options failed admission. Run `cairn agents --format json` to inspect valid topics from the `topics` array.
- Never combine `--machine` with `--format markdown`, `--interactive`, or `--help`; Cairn rejects incompatible presentation flags.
