## Context

Kiln's existing `supersede-trigger-runs` and `add-automatic-failed-node-retry` already own durable start origins and active-provider cancellation. We extend them with declarative Nickel schedulers.

## Decisions

- **Typed Scheduler Taxonomy**: Explicit enum variants in `kiln-core` with deterministic dedup keys (`(scheduler_id, window_or_rev)`). Missed nightly ticks follow explicit `Skip | CatchUpLatest` policy.
- **Rebuild vs Build-Head Semantics**: Rebuilding an exact candidate creates a new `AttemptId` on the same `CandidateId`; 'build current head' resolves the ref freshly and creates a new candidate if moved.
- **Typed Step I/O Properties**: Step graphs declare typed inputs/outputs checked at admission—no untyped global dict.
