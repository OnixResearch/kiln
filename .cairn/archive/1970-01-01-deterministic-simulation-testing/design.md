## Deterministic Engine (`crates/kiln-sim`)

- **Seeded PRNG (`XorShift64`)**: Rejects seed `0` or remaps `0` to a named non-zero constant (`DEFAULT_FALLBACK_SEED`), never reads `/dev/urandom`, `getrandom`, or `HashMap` random state (`BTreeMap`/`BTreeSet` only for ordered iteration).
- **Virtual Clock (`VirtualClock`)**: Monotonic `now_ms: u64` starting at a fixed epoch (`SIM_EPOCH_MS`), advancing by bounded PRNG-chosen step deltas `[MIN_TICK_STEP_MS..=MAX_TICK_STEP_MS]`.
- **Simulated World State**: Holds in-memory pure `kiln-core` ledgers:
  - `FleetClaimRegistry`, `SessionLedger`, `DecisionLedger`, `SwarmLedger`
  - `BTreeMap<String, MachineSpec>`, `BTreeMap<String, MachineObservedStatus>`, `BTreeMap<String, CordonState>`, `BTreeMap<String, Vec<MachineTaint>>`, `Vec<FleetDisruptionBudget>`
  - `BTreeMap<String, FinalizerState>`, `WatchRing`, `WorkLedger`, `AttemptLedger`
  - Tracked watch subscribers holding `last_seen_rv: u64` and materialized projection state to verify lossless catch-up and `WatchError::TooOld` full-resync recovery.

## Fault Injection & Action Schedule

Each simulation step draws an action weighted by `SimProfile` (`Nominal`, `Chaos`, `WatchEviction`, `QuorumBoundary`):
- **Claims & Leases**: Acquire overlapping/non-overlapping claims, renew with valid or stale fence, release with stale or current fence, advance clock past `expires_ms`.
- **Drift & Disruption**: Submit `SpecUpdateRequest` with valid or stale `expected_generation`, report `ObservedStatus` flipping `Ready`/`SmokePassed`/`Degraded`, attempt `MachineCordon`/`MachineUncordon` against `FleetDisruptionBudget` (`admit_disruption`, `can_uncordon`).
- **Admission & Watch Ring**: Route every mutation through `admit_mutation` (`AdmissionRequest`, `AdmissionContext`), advance `rv`, push `WatchEvent` into `WatchRing`, and step watch followers (including intentionally slow followers that trigger `WatchError::TooOld` when `MAX_WATCH_RING_EVENTS` wraps).
- **Finalizers & Swarm**: Advance terminating attempt finalizers (`step_finalizers`), inject cleanup failures to test backoff and escalation, and post/read/verdict swarm board messages.

## Global Safety Invariant Oracle (`check_invariants`)

Evaluated after every state transition (`step_idx`, `seed`, `now_ms`):
1. **Claim Mutual Exclusion**: No two `Active` claims hold overlapping scopes at `now_ms` without explicit release or expiry.
2. **Monotonic Ordering**: `WatchRing` head `rv` strictly increases by `+1` per committed event; `MachineSpec.spec_generation` never decreases.
3. **Disruption Budget Safety**: No admitted `MachineCordon` or `system` claim violates `FleetDisruptionBudget` bounds unless explicitly marked `force` where permitted; `Degraded` hosts cannot be uncordoned (`can_uncordon` contract).
4. **Watch Consistency**: Any subscriber that does not hit `WatchError::TooOld` reconstructs a state equivalent to the canonical world state; any subscriber hitting `TooOld` converges after snapshot resync.
5. **Implementation & Finalizer Bounds**: No `AttemptLedger` entry leaves orphaned active work after finalizer completion, and bounded collections respect `kiln-core` capacity constants.

## 1-Seed Reproduction

- On any invariant violation or unexpected panic, `SimRunner` emits a structured `SimFailureReport` containing `seed`, `step_index`, `now_ms`, `invariant_id`, and a bounded tail of the action log (`MAX_FAILURE_TRACE_STEPS`).
- Re-running `SimRunner::run(seed, config)` reproduces the exact action sequence, `now_ms` progression, and failure bit-for-bit.
