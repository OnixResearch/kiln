## Core / Shell Preservation Invariant

All adopted core crates (`campaign`, `durable-authority-state` core module, `transactional-reconciliation-core`, `schema-migration-core`, `content-identity-core`, `choregraph` / `execution-graph`, `runtime-admission-core`, `component-lifecycle`) MUST compile under `#![no_std]` + `alloc` without `std::fs`, `std::net`, `std::time::SystemTime`, or any provider adapter crate (`kiln-adapter-*`, `git2`, `rusqlite`, `reqwest`). Kiln wrapper types in `kiln-core` remain thin domain bindings preserving existing `serde` wire schemas (`deny_unknown_fields`).

## 1. Campaign Engine (`campaign`)

- **Target**: `crates/kiln-core/src/implementation/campaign.rs` (3,007 LOC) and thin shell drivers in `crates/kiln-implementer/src/{campaign,campaign_consumer,campaign_operator}.rs`.
- **Mapping**:
  - `kiln-core` maps `MemberSelector`, `CompletionGoal`, `WorkflowProfile`, `MAX_MEMBERS` (`1_000`), `MAX_DEPENDENCIES` (`64`), and `MAX_OUTSTANDING_DECISIONS` (`256`) onto `campaign`'s generic DAG campaign engine.
  - Pure `campaign` functions return ordered coordination intents (never direct claim creation, verification execution, or Cairn lifecycle mutation), preserving `kiln.implementation-campaign.v1`.

## 2. Authority Replay & Revocation (`durable-authority-state`)

- **Target**: `crates/kiln-implementer/src/authority_state.rs` (1,257 LOC).
- **Split**:
  - Pure transition & validation kernel from `durable-authority-state` decides consume-once nonce/token replay admission (`(audience, generation, token_ref, nonce)`), monotonic `revocation_generation` watermark advancement, and grant-issuance slot binding.
  - `kiln-implementer` retains the separate `.authority` SQLite database and `IMMEDIATE` transaction boundary so replay commits never contend with the main ledger writer lock.

## 3. Transactional Reconciliation (`transactional-reconciliation-core`)

- **Targets**: `crates/kiln-implementer/src/publication_effects.rs`, `crates/kiln-fleet/src/guest_move.rs`, `crates/kiln-core/src/fleet/reconciler.rs`.
- **Unified Protocol**:
  - Models every external side effect as `Reserved -> Dispatched -> Uncertain | Succeeded | Failed -> Reconciling -> Settled`.
  - Recovery after process crash or ambiguous timeout transitions strictly to `EffectDispatch::ReconcileOnly` (read-only status probe) rather than re-issuing a blind external mutation.
  - Retry scheduling uses shared deterministic exponential backoff (`base_ms`, `max_ms`, `max_attempts`) feeding `HostReconcileInput` and `FinalizerState` escalation.

## 4. Schema Migration & Tagged BLAKE3 (`schema-migration-core`, `content-identity-core`)

- **Schema Migration (`schema-migration-core`)**:
  - Drives forward-only migration plans for `kiln-implementer` (from single-blob `implementation_state` `"fleet"` rows to normalized WAL tables) with BLAKE3-checksummed migration steps, dual-write state tracking, and downgrade/mismatch refusal.
- **Content Identity (`content-identity-core`)**:
  - Replaces hand-rolled `blake3::Hasher` length-prefixing across `kiln-core::types::ContentId`, `kiln-observe-core::identity`, and `kiln-codec` with `TaggedDigest::hash(domain_tag, &canonical_bytes)`, guaranteeing unambiguous domain separation.

## 5. Execution Graph & Rollout Waves (`choregraph`, `execution-graph`)

- **Targets**: `crates/kiln-build-graph/src/lib.rs`, `crates/kiln-core/src/fleet/swarm/`, `crates/kiln-core/src/fleet/reconciler.rs`.
- **Design**:
  - `execution-graph` provides bounded `no_std + alloc` topological sorting, transitive impact slicing, and cycle detection (`MAX_GRAPH_PACKAGES`, `MAX_GRAPH_EDGES`).
  - `choregraph` schedules ready nodes in deterministic waves honoring `max_concurrent` budgets, `FleetDisruptionBudget` predicates, and halt-on-degraded gates.

## 6. Admission & Provider Lifecycles (`runtime-admission-core`, `component-lifecycle`)

- **Admission (`runtime-admission-core`)**:
  - Unifies validating/mutating admission checks, bounded payload validation, resource-version CAS checks, and tenant fairness hooks across `kiln-core::fair_admission`, `kiln-core::fleet::admission`, and `kiln-implementer/src/admission.rs`.
- **Lifecycle (`component-lifecycle`)**:
  - Standardizes provider/worker/sandbox phase transitions (`Initializing -> Ready -> Cordoned/Draining -> Finalizing -> Terminated | Faulted`) with mandatory finalizer drain hooks before terminal retirement.
