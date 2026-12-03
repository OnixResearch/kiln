## Implementation Tasks

- [ ] [serial] Define typed scheduler variants, dedup keys, missed-tick policies, `TryPatchDigest`, and typed step DAG I/O schemas in `crates/kiln-core` and Nickel contracts. r[kiln.ci.sched.taxonomy] r[kiln.ci.sched.try_isolation]
- [ ] [parallel] Wire persistent-cursor change pollers, webhook convergence, Force param validation, and Dependent parent-result triggers in `crates/kiln-fleet`. r[kiln.ci.sched.taxonomy]
- [ ] [serial] Add unit and integration tests for missed nightlies, duplicate poll+webhook delivery, rebuild-same-candidate vs build-head, and Try/fork privilege denial. r[kiln.ci.sched.taxonomy] r[kiln.ci.sched.try_isolation]
