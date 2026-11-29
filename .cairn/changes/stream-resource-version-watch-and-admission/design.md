## Monotonic ResourceVersion & Bounded Delta Ring (`kiln-core::fleet`)

- Maintain a single monotonic `head_rv: u64` per fleet state machine and a bounded ring buffer (`WATCH_RING_CAPACITY = 4096`) of `WatchEvent { rv: u64, kind: Added | Modified | Deleted | Bookmark, resource: ResourceKind, payload }`.
- Pure query `watch_since(cursor_rv: u64) -> WatchSlice`:
  - If `cursor_rv < oldest_retained_rv`: returns `WatchSlice::TooOld { current_head_rv }` (shell emits HTTP `410 Gone` / SSE `event: resync_required` so client executes a clean list + resume).
  - Otherwise returns the exact ordered slice `(cursor_rv, head_rv]` with zero gaps and zero duplicates.
- Shell emits periodic `Bookmark { rv: head_rv }` SSE frames every `WATCH_BOOKMARK_INTERVAL_SECS` (30s) so quiet clients advance their cursor and never hit spurious `410 Gone` on reconnect.

## Synchronous Pure Validating Admission (`kiln-core::fleet::admission`)

- Every mutating command enters `admit_mutation(state, cmd, egglog_verdict_opt) -> Result<AdmittedMutation, AdmissionRejection>` before any state reducer or SQLite write executes.
- Ordered admission stages:
  1. Structural & bounds validation (lease caps, scope normalization, holder caps).
  2. Optimistic CAS (`expected_resource_version` match when supplied).
  3. Safety predicates (claim conflict/overclaim, Fleet Disruption Budgets, cordon/finalizer guards).
  4. Policy gate (optional deterministic Egglog verification verdict digest when policy enforcement is enabled).
- Any rejection returns a structured machine-readable `AdmissionRejection { stage, code, message, conflict }` and guarantees zero state mutation and zero emitted shell effects.
