## Context

Kiln Cockpit already has a virtualized ANSI log viewer (`#L` permalinks, collapsible sections). Backing it with an indexed append-only step-log store gives instant history and live tailing.

## Decisions

- **Distinct Newtypes**: `LogOffset(u64)`, `LogChannel::{Stdout, Stderr, Header}`, bounded chunk size.
- **Redaction Before Persist**: Secret redaction runs at ingestion before any chunk touches disk or streams.
- **Decoupled Backpressure**: Readers pull by cursor/range; builders append to bounded ring/segment storage without waiting on subscribers.
