## Implementation Tasks

- [x] [serial] Define `LogChannel`, `LogOffset`, `LogChunk`, and bounded range/cursor query contracts in `crates/kiln-core` / `crates/kiln-observe-core`. r[kiln.ci.logs.indexed]
  - Shared pure core in `crates/kiln-ci-core/src/ci_scheduler/step_logs.rs` (`kiln_core::ci_scheduler::step_logs`), re-exported by the `kiln_observe_core::step_logs` facade: `LogOffset`, `LogSequence`, `LogChannel::{Stdout, Stderr, Header}`, sealed `RedactedPayload`/`RedactedChunk`, `LogRangeQuery`, `LogTailCursor`, `MAX_LOG_CHUNK_BYTES`/`MAX_LOG_READ_BYTES`, `SecretRedactor` + `StreamRedactor` (pre-persist redaction of declared literals, token prefixes, and PEM blocks), and the bounded segmented `StepLogBook`.
- [ ] [parallel] Implement decoupled append-only segmented log storage with pre-persist secret redaction and cursor/range HTTP+SSE endpoints in `crates/kiln-fleet` / `crates/kiln-web-service`. r[kiln.ci.logs.indexed]
  - Done: `crates/kiln-fleet/src/service/observe/step_log_store.rs` (`kiln_fleet::step_logs::StepLogStore`) — in-memory bounded segment ring indexed by `(attempt_id, step_id, channel, offset)`, non-blocking `watch` append notification, range and cursor-tail reads.
  - Open: on-disk segment persistence/recovery and the `kiln-web-service` HTTP+SSE range/tail endpoints (owned by another change's file set).
- [ ] [parallel] Wire `kiln-cockpit-gui` step-log viewer to range/cursor endpoints and add negative tests (secret redaction, slow/disconnected reader, out-of-range offset). r[kiln.ci.logs.indexed]
  - Negative tests done in kiln-ci-core (7), kiln-observe-core facade (1), and kiln-fleet store (2): secret redaction before persist (including split appends and forced flushes), disconnected reader resume with zero loss/duplication, out-of-range/evicted offsets and sequences, oversized/empty chunk rejection.
  - Open: `kiln-cockpit-gui` lives in a separate repository and is not wired by this change.
