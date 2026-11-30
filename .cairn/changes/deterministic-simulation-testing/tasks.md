## Phase 1: Deterministic Core Harness

- [x] [serial] Scaffold `crates/kiln-sim` in workspace `Cargo.toml` (`members` and `default-members`) depending on `onix-kiln-core`, `serde`, and `serde_json` with zero provider or network dependencies. r[kiln.sim.determinism]
- [x] [serial] Implement `XorShift64`, `VirtualClock`, `SimConfig`, `SimProfile`, and `SimWorld` using ordered `BTreeMap`/`BTreeSet` collections only. r[kiln.sim.determinism] r[kiln.sim.reproduce]

## Phase 2: Fault Injection & Safety Oracle

- [x] [parallel] Implement fault and schedule generators covering `fleet::claims`, `fleet::drift`, `fleet::scheduling`, `fleet::finalizers`, `fleet::watch`, `fleet::admission`, `fleet::swarm`, and `implementation::*`. r[kiln.sim.faults]
- [x] [parallel] Implement `check_invariants` oracle asserting claim exclusivity, monotonic `rv`/`spec_generation`, disruption budget preservation, watch resync convergence, and finalizer/ledger consistency. r[kiln.sim.oracle]

## Phase 3: Verification & Negative Fault Tests

- [x] [serial] Add positive multi-seed chaos suites (`KILN_SIM_SEED` override + fixed CI seed set) verifying zero invariant violations across `Nominal`, `Chaos`, `WatchEviction`, and `QuorumBoundary` profiles. r[kiln.sim.determinism] r[kiln.sim.reproduce]
- [x] [serial] Add negative oracle tests injecting synthetic safety bugs (bypassed fence, skipped `admit_disruption`, non-monotonic `rv`) to verify the oracle catches and deterministically reproduces each violation from its 1-seed report. r[kiln.sim.oracle.catch] r[kiln.sim.faults.watch_eviction]
