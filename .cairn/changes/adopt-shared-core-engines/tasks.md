## Phase 1: Workspace Wiring & Identity / Graph / Campaign Cores

- [ ] [serial] Add `campaign`, `durable-authority-state`, `transactional-reconciliation-core`, `schema-migration-core`, `content-identity-core`, `choregraph`, `execution-graph`, `runtime-admission-core`, and `component-lifecycle` to `Cargo.toml` and verify `#![no_std]` + `alloc` build hygiene for `onix-kiln-core`. r[kiln.eco.core.nostd_boundary] r[kiln.eco.core.nostd_boundary.provider_free]
  - [x] [serial] Wire `transactional-reconciliation-core`, `replay-ledger-core`, and `revocation-view-core` into `crates/kiln-core/Cargo.toml` (`#![no_std]` + `alloc`). r[kiln.eco.core.nostd_boundary]
- [ ] [parallel] Adopt `content-identity-core` in `crates/kiln-core/src/types.rs`, `crates/kiln-observe-core/src/identity.rs`, and `crates/kiln-codec` with golden digest compatibility checks. r[kiln.eco.core.schema_identity] r[kiln.eco.core.schema_identity.blake3]
- [ ] [parallel] Refactor `crates/kiln-core/src/implementation/campaign.rs` onto `campaign` while preserving `kiln.implementation-campaign.v1` JSON schema parity and golden tests. r[kiln.eco.core.campaign] r[kiln.eco.core.campaign.parity] r[kiln.eco.core.campaign.bounds]
- [ ] [parallel] Unify `crates/kiln-build-graph`, CI/swarm DAG scheduling, and rolling rollout wave planning on `execution-graph` and `choregraph`. r[kiln.eco.core.execution_graph] r[kiln.eco.core.execution_graph.cycle] r[kiln.eco.core.execution_graph.waves]

## Phase 2: Authority, Reconciliation, Migration & Lifecycles

- [ ] [parallel] Back `crates/kiln-implementer/src/authority_state.rs` with `durable-authority-state` while preserving separate `.authority` SQLite `IMMEDIATE` transactions and consume-once replay semantics. r[kiln.eco.core.authority] r[kiln.eco.core.authority.replay] r[kiln.eco.core.authority.revocation]
  - [x] [parallel] Integrate `replay-ledger-core` (`evaluate_mutation_replay`) and `revocation-view-core` (`evaluate_operator_revocation`) into `crates/kiln-core/src/fleet/admission.rs` with positive and negative unit tests. r[kiln.eco.core.authority.replay] r[kiln.eco.core.authority.revocation]
- [ ] [parallel] Unify `crates/kiln-implementer/src/publication_effects.rs`, `crates/kiln-fleet/src/guest_move.rs`, and `crates/kiln-core/src/fleet/reconciler.rs` on `transactional-reconciliation-core`. r[kiln.eco.core.reconciliation] r[kiln.eco.core.reconciliation.recover] r[kiln.eco.core.reconciliation.backoff]
  - [x] [parallel] Integrate `transactional-reconciliation-core` (`plan_reserve_before_deploy`, `classify_rollout_publication`, `classify_rollout_cas_and_recovery`) into `crates/kiln-core/src/fleet/reconciler.rs` with positive and negative unit tests. r[kiln.eco.core.reconciliation] r[kiln.eco.core.reconciliation.recover]
- [ ] [parallel] Wire `schema-migration-core` into `crates/kiln-implementer` for normalized SQLite schema planning and checksum verification. r[kiln.eco.core.schema_identity] r[kiln.eco.core.schema_identity.migration]
- [ ] [parallel] Unify admission pipelines (`kiln-core::fair_admission`, `kiln-core::fleet::admission`, `kiln-implementer/src/admission.rs`) and provider/worker lifecycles onto `runtime-admission-core` and `component-lifecycle`. r[kiln.eco.core.admission_lifecycle] r[kiln.eco.core.admission_lifecycle.admit] r[kiln.eco.core.admission_lifecycle.drain]

## Phase 3: Cross-Crate Parity & Verification

- [ ] [serial] Verify zero OS/I/O/provider imports in `onix-kiln-core` (`cargo check -p onix-kiln-core --no-default-features`) and run negative conformance tests for replay, uncertain-outcome recovery, cycle rejection, and migration mismatch. r[kiln.eco.core.nostd_boundary] r[kiln.eco.core.authority.replay] r[kiln.eco.core.reconciliation.recover] r[kiln.eco.core.execution_graph.cycle]
- [ ] [serial] Run `cargo test -p onix-kiln-core -p kiln-build-graph -p kiln-observe-core -p kiln-codec -p kiln-implementer -p kiln-fleet` and verify zero regressions across all existing golden fixtures. r[kiln.eco.core.campaign.parity] r[kiln.eco.core.schema_identity.migration]
