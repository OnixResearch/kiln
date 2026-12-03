## Implementation Tasks

- [ ] [serial] Define `LogChannel`, `LogOffset`, `LogChunk`, and bounded range/cursor query contracts in `crates/kiln-core` / `crates/kiln-observe-core`. r[kiln.ci.logs.indexed]
- [ ] [parallel] Implement decoupled append-only segmented log storage with pre-persist secret redaction and cursor/range HTTP+SSE endpoints in `crates/kiln-fleet` / `crates/kiln-web-service`. r[kiln.ci.logs.indexed]
- [ ] [parallel] Wire `kiln-cockpit-gui` step-log viewer to range/cursor endpoints and add negative tests (secret redaction, slow/disconnected reader, out-of-range offset). r[kiln.ci.logs.indexed]
