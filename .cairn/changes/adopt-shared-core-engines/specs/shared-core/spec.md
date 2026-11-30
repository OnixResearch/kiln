# Shared Core Engines Specification Delta

## Purpose

Consolidate Kiln's duplicated pure state machines, content framing, DAG scheduling, admission, reconciliation, and schema migration engines onto OnixResearch's shared `no_std + alloc` foundation crates without eroding Kiln's core/shell or provider boundaries.

## ADDED Requirements

### Requirement: Shared core engines preserve Kiln's no_std + alloc and provider-free boundary

r[kiln.eco.core.nostd_boundary] Every engine integrated into `kiln-core` (`campaign`, `transactional-reconciliation-core`, `content-identity-core`, `choregraph`, `execution-graph`, `runtime-admission-core`, `component-lifecycle`) MUST build with `#![no_std]` + `alloc` and MUST NOT import OS clocks, filesystem/network I/O, or provider crates.

#### Scenario: Core crate rejects provider or I/O dependencies at compile boundary

r[kiln.eco.core.nostd_boundary.provider_free]
- GIVEN `crates/kiln-core` compiled with `--no-default-features`
- WHEN `onix-kiln-core` links the adopted shared core engines
- THEN compilation succeeds with zero `std`, `rusqlite`, `reqwest`, or `kiln-adapter-*` symbols in the core dependency graph

### Requirement: Implementation campaigns delegate DAG and goal logic to campaign

r[kiln.eco.core.campaign] `kiln-core::implementation::campaign` MUST delegate member dependency resolution, completion-goal advancement, and bounded queue scheduling to the shared `campaign` crate while preserving `kiln.implementation-campaign.v1` wire compatibility.

#### Scenario: Shared campaign engine reproduces v1 selection and goal progression

r[kiln.eco.core.campaign.parity]
- GIVEN a `kiln.implementation-campaign.v1` fixture containing dependent `MemberSelector` units with `CompletionGoal::IntegratedChange`
- WHEN the campaign advances through verification and integration observations
- THEN `campaign` produces identical stage transitions, ready member sets, and canonical JSON serialization as the legacy implementation

#### Scenario: Oversized campaign manifest or dependency cycle fails closed

r[kiln.eco.core.campaign.bounds]
- GIVEN a campaign input exceeding `MAX_MEMBERS` (`1_000`) or `MAX_DEPENDENCIES` (`64`), or containing a member cycle
- WHEN campaign admission evaluates the manifest
- THEN it returns a typed `Diagnostic` error before mutating any ledger or scheduling work

### Requirement: Authority replay and revocation state uses durable-authority-state

r[kiln.eco.core.authority] `kiln-implementer/src/authority_state.rs` MUST execute consume-once replay validation, revocation-generation monotonicity, and grant-issuance slot binding via `durable-authority-state` inside separate SQLite `IMMEDIATE` transactions.

#### Scenario: Replayed invocation tuple is rejected after first consumption

r[kiln.eco.core.authority.replay]
- GIVEN an `(audience, generation, token_ref, nonce)` tuple previously committed to `authority_replay`
- WHEN the same invocation tuple is presented again for protected admission
- THEN `durable-authority-state` rejects the request as a replay before any downstream effect runs

#### Scenario: Stale revocation feed watermark cannot regress

r[kiln.eco.core.authority.revocation]
- GIVEN `authority_revocation_feed_view` records `revocation_generation = 9` for feed `"primary"`
- WHEN an observation arrives claiming `revocation_generation = 7`
- THEN `durable-authority-state` rejects the stale watermark and preserves `revocation_generation = 9`

### Requirement: Uncertain-outcome recovery and retries use transactional-reconciliation-core

r[kiln.eco.core.reconciliation] `publication_effects.rs`, `guest_move.rs`, and `kiln-core::fleet::reconciler` MUST share `transactional-reconciliation-core` for reserve-before-effect state transitions, uncertain-outcome read-only reconciliation, and bounded retry backoff.

#### Scenario: Crash recovery after uncertain dispatch enters ReconcileOnly

r[kiln.eco.core.reconciliation.recover]
- GIVEN a reserved `PublicationEffect` or `GuestMove` step whose prior dispatch crashed or timed out before acknowledgement
- WHEN reconciliation resumes on restart
- THEN `transactional-reconciliation-core` yields `ReconcileOnly` so the shell probes external state without issuing a duplicate mutation

#### Scenario: Repeated cleanup failures schedule bounded backoff and escalate

r[kiln.eco.core.reconciliation.backoff]
- GIVEN a finalizer cleanup obligation failing repeatedly past `DEFAULT_MAX_CLEANUP_ATTEMPTS`
- WHEN `transactional-reconciliation-core` computes the next state transition
- THEN retry delays remain bounded by `DEFAULT_CLEANUP_MAX_BACKOFF_MS` (`300_000` ms) and transition to terminal escalation at the attempt cap

### Requirement: Normalized SQLite migrations and tagged BLAKE3 framing use shared core engines

r[kiln.eco.core.schema_identity] `kiln-implementer` MUST plan and verify forward-only schema transitions using `schema-migration-core`, and `kiln-core`, `kiln-observe-core`, and `kiln-codec` MUST derive content digests through `content-identity-core` tagged BLAKE3 framing.

#### Scenario: Out-of-order or checksum-mismatched migration fails closed

r[kiln.eco.core.schema_identity.migration]
- GIVEN a SQLite database at schema version `3` whose recorded migration checksum differs from the compiled plan
- WHEN `schema-migration-core` validates the upgrade plan to version `4`
- THEN migration aborts before executing DDL and leaves the database untouched

#### Scenario: Domain-separated BLAKE3 framing prevents cross-domain collisions

r[kiln.eco.core.schema_identity.blake3]
- GIVEN identical canonical byte payloads hashed under domain tag `"kiln.claim.v1"` versus `"kiln.attempt.v1"`
- WHEN `content-identity-core` computes each `ContentId`
- THEN the resulting 32-byte BLAKE3 digests are distinct and deterministic across targets

### Requirement: Build, swarm, and rollout DAGs share execution-graph and choregraph

r[kiln.eco.core.execution_graph] `kiln-build-graph`, CI/swarm DAG schedulers, and rolling host rollout waves MUST construct and traverse dependency graphs via `execution-graph` and `choregraph`.

#### Scenario: Cyclic dependency graph is rejected deterministically

r[kiln.eco.core.execution_graph.cycle]
- GIVEN a package or rollout dependency graph containing cycle `A -> B -> A`
- WHEN `execution-graph` validates the topology
- THEN it returns an unavailable/diagnostic cycle error without emitting partial execution waves

#### Scenario: Rollout wave scheduler respects concurrency cap and halt gates

r[kiln.eco.core.execution_graph.waves]
- GIVEN 4 drifted hosts with `max_concurrent_rollouts = 1` and host-ordering edges
- WHEN `choregraph` plans the next wave
- THEN at most 1 unblocked host is scheduled per wave and any degraded host halts subsequent waves

### Requirement: Admission pipelines and provider lifecycles share runtime-admission-core and component-lifecycle

r[kiln.eco.core.admission_lifecycle] Admission gates (`kiln-core::fair_admission`, `kiln-core::fleet::admission`, `kiln-implementer/src/admission.rs`) MUST evaluate via `runtime-admission-core`, and long-lived provider/worker states MUST transition via `component-lifecycle`.

#### Scenario: Stale resource version or exhausted quota fails admission before effects

r[kiln.eco.core.admission_lifecycle.admit]
- GIVEN an admission request carrying `expected_rv = 12` against current state `rv = 14` or exceeding tenant queue bounds
- WHEN `runtime-admission-core` evaluates the request
- THEN admission rejects with a structured conflict/quota diagnostic before acquiring locks or dispatching effects

#### Scenario: Draining provider component completes finalizers before reaching Stopped

r[kiln.eco.core.admission_lifecycle.drain]
- GIVEN a `Ready` provider component holding one active finalizer obligation
- WHEN shutdown triggers a transition through `Draining`
- THEN `component-lifecycle` blocks transition to `Stopped` until the finalizer obligation settles or escalates
