## Why

`kiln-core` implements pure `no_std + alloc` state machines for claims, machine drift, disruption-budget scheduling, lifecycle finalizers, `resourceVersion` watch rings, validating admission, swarm runs, and implementation ledgers, but current tests exercise those modules primarily via isolated single-step unit cases. Multi-actor interleavings—simultaneous lease expiries, stale fence races, cascading host degradations, disruption-budget boundaries, watch-ring wrap-around evictions, and finalizer retries—lack an adversarial deterministic simulation harness capable of exploring thousands of randomized schedules and reproducing any invariant failure from a single 64-bit seed.

## What Changes

- Add a new workspace crate `crates/kiln-sim` providing a single-process deterministic chaos simulator over the pure `no_std + alloc` state machines in `kiln-core` (`fleet::claims`, `fleet::drift`, `fleet::scheduling`, `fleet::finalizers`, `fleet::watch`, `fleet::admission`, `fleet::swarm`, and `implementation::*`).
- Implement a self-contained deterministic `XorShift64` PRNG and virtual monotonic millisecond clock (`VirtualClock`) with zero OS randomness, zero wall-clock reads, and zero network or filesystem I/O inside simulation runs.
- Implement configurable fault and schedule injection: claim lease expiration, stale-fence renewal/release races, host `Degraded`/`SmokePassed=False` flapping, `FleetDisruptionBudget` quorum boundaries, `WatchRing` eviction (`MAX_WATCH_RING_EVENTS` wrap-around / `TooOld` resync), admission version conflicts, and finalizer retry/escalation loops.
- Implement a global safety invariant oracle evaluated after every simulated step, asserting mutual-exclusion of active overlapping claims, monotonic `rv` and `spec_generation`, disruption-budget `min_available`/`max_unavailable` preservation, bounded ring and finalizer growth, and pure determinism across repeated runs of the same seed.
- Support 1-seed failure reproduction and optional trace dumping via a `kiln-sim` test/CLI entry point (`KILN_SIM_SEED`), plus bounded regression seeds run in CI.

## Impact

- **Crates**: New `crates/kiln-sim` crate added to workspace `Cargo.toml` (`members` and `default-members`), depending only on `onix-kiln-core` (and `serde`/`serde_json` for optional failure trace serialization).
- **Core/Shell boundary**: `kiln-sim` drives pure `kiln-core` state machines deterministically with injected virtual time and faults; zero production code paths or provider adapters are modified.
- **Testing**: Positive and negative simulation suites verifying invariant preservation across multi-seed chaos campaigns and verifying that deliberate invariant violations (e.g., bypassed fence check or breached disruption budget) are caught and deterministically replayed from the printed seed.
