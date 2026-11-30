## Why

Currently `kiln-web-service`'s `/api/events` SSE stream triggers full snapshot re-fetches in `kiln-cockpit-gui` and agents, and admission checks (claim invariants, disruption budgets, Egglog policy checks) are wired ad-hoc per endpoint instead of passing through one uniform pure validating admission pipeline with monotonic `resourceVersion` CAS.

## What Changes

- Assign every fleet mutation (claims, machines, work items, attempts, rollout specs) a monotonic `resource_version: u64` in `kiln-core::fleet` with optimistic CAS (`If-Match` / `expected_resource_version`).
- Upgrade `GET /api/events` (and `GET /v1/watch`) to Kubernetes-style List-Watch SSE supporting `?since=<rv>` resume, typed delta events (`Added`, `Modified`, `Deleted`), periodic `Bookmark` frames, and `410 Gone` (`resync_required`) when a client cursor falls behind the bounded ring buffer.
- Introduce a single synchronous pure validating admission pipeline in `kiln-core::fleet::admission` (combining claim invariants, Fleet Disruption Budgets, and optional Egglog policy verdicts) that runs before any shell persistence or external side effect.
- Update `kiln-cockpit-gui` and `kiln cockpit` TUI to consume incremental List-Watch deltas + `Bookmark` cursors for O(1) 60 FPS state updates.

## Impact

- **Crates**: `crates/kiln-core/src/fleet/`, `crates/kiln-fleet/src/`, `crates/kiln-web-service/src/server.rs`, `crates/kiln-cli/src/cockpit.rs`, `OnixResearch/kiln-cockpit-gui`.
- **Vanilla-JS freeze**: Zero edits to frozen `crates/kiln-web-service/src/*.js`.
- **Core/Shell boundary**: `resource_version` sequencing, bounded delta log ring buffer, and validating admission rules are pure `no_std + alloc`; shells own HTTP SSE framing and SQLite transactions.
- **Testing**: Positive/negative tests for monotonic `rv` ordering, `?since=<rv>` replay without gaps, `410 Gone` on evicted cursor, `Bookmark` emission, `If-Match` CAS rejection, and admission denial preventing state mutation.
