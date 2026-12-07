## Context

Headless clients (web and API) tail and range-read CI step logs. Backing them with an indexed append-only step-log store gives instant history and live tailing; the former Cockpit GUI log viewer was retired with the UI nuke.

## Decisions

- **Distinct Newtypes**: `LogOffset(u64)`, `LogChannel::{Stdout, Stderr, Header}`, bounded chunk size.
- **Redaction Before Persist**: Secret redaction runs at ingestion before any chunk touches disk or streams.
- **Decoupled Backpressure**: Readers pull by cursor/range; builders append to bounded ring/segment storage without waiting on subscribers.
