# Deterministic Simulation Testing Specification Delta

## Purpose

Provide a single-process, seed-reproducible deterministic chaos simulator (`crates/kiln-sim`) over the pure `no_std + alloc` state machines in `kiln-core` to uncover multi-actor concurrency, expiry, quorum, eviction, and retry bugs before deployment.

## ADDED Requirements

### Requirement: Simulation execution is bit-for-bit deterministic from a single seed

r[kiln.sim.determinism] `kiln-sim` MUST drive all state transitions solely from a caller-supplied 64-bit seed (`XorShift64`), a virtual monotonic clock (`VirtualClock`), and ordered deterministic maps (`BTreeMap`/`BTreeSet`) without reading system clocks, OS entropy, environment-dependent hash seeds, or external I/O.

#### Scenario: Identical seeds produce identical event logs and final world digests

r[kiln.sim.reproduce]
- GIVEN a `SimConfig` and seed `S = 0x5EED_CAFE_0001`
- WHEN `SimRunner::run(S, &config)` executes twice in independent processes or threads
- THEN both runs produce identical step counts, identical `VirtualClock` timestamps, identical `WatchRing` head `rv` values, and identical BLAKE3 world state digests

### Requirement: Fault injection exercises fleet and implementation boundary conditions

r[kiln.sim.faults] `kiln-sim` MUST inject bounded adversarial faults across `fleet::claims`, `fleet::drift`, `fleet::scheduling`, `fleet::finalizers`, `fleet::watch`, `fleet::admission`, `fleet::swarm`, and `implementation::*`, including lease expirations, stale fence races, host degradation flapping, `FleetDisruptionBudget` boundary contention, `WatchRing` wrap-around evictions, and finalizer step failures.

#### Scenario: Slow watch follower hits ring eviction and converges via snapshot resync

r[kiln.sim.faults.watch_eviction]
- GIVEN a simulated watch follower pinned at `cursor_rv = 1` while the world commits more than `MAX_WATCH_RING_EVENTS` mutations
- WHEN the follower polls `WatchRing`
- THEN `WatchRing` returns `WatchError::TooOld`, the simulator triggers a snapshot resync for that follower, and the follower's reconstructed projection matches the canonical world state

### Requirement: Global safety invariant oracle evaluates every step and catches regressions

r[kiln.sim.oracle] After every simulated transition, the invariant oracle MUST verify claim mutual exclusion, monotonic `rv` and `spec_generation`, `FleetDisruptionBudget` quorum bounds, `Degraded` uncordon refusal, and finalizer/attempt consistency, halting immediately with a `SimFailureReport` containing the exact reproducing seed on any violation.

#### Scenario: Synthetic safety violation is caught and reported with its reproducing seed

r[kiln.sim.oracle.catch]
- GIVEN a fault-injected test harness that deliberately bypasses `admit_disruption` during a `MachineCordon` step
- WHEN `SimRunner` executes with seed `S`
- THEN the oracle halts on the violating step, reports the breached invariant ID and seed `S`, and re-running with seed `S` reproduces the exact same failing step index
