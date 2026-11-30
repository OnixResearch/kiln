## Why

Kiln's pure domain logic (`crates/kiln-core`, `crates/kiln-build-graph`, `crates/kiln-observe-core`) and durable control-plane glue (`crates/kiln-implementer`, `crates/kiln-fleet`) currently carry thousands of lines of bespoke state-machine and identity-framing code that overlaps with OnixResearch's shared `no_std + alloc` foundation crates. In particular, `crates/kiln-core/src/implementation/campaign.rs` alone spans 3,007 lines, `crates/kiln-implementer/src/authority_state.rs` spans 1,257 lines, and reserve-before-effect / uncertain-outcome recovery is implemented three separate ways across `crates/kiln-fleet/src/guest_move.rs`, `crates/kiln-implementer/src/publication_effects.rs`, and `crates/kiln-core/src/fleet/reconciler.rs`.

## What Changes

- Back `crates/kiln-core/src/implementation/campaign.rs` with the shared `no_std + alloc` `campaign` crate, keeping `kiln.implementation-campaign.v1` wire compatibility while shrinking duplicated DAG/goal-progression logic in `kiln-core`.
- Back `crates/kiln-implementer/src/authority_state.rs` consume-once replay, monotonic revocation feeds, and grant-issuance slot transitions with `durable-authority-state`, preserving the SQLite `IMMEDIATE` transaction shell boundary.
- Unify reserve-before-effect (`FirstDispatch` vs `ReconcileOnly`) and uncertain-outcome recovery across `crates/kiln-fleet/src/guest_move.rs`, `crates/kiln-implementer/src/publication_effects.rs`, and `crates/kiln-core/src/fleet/reconciler.rs` on `transactional-reconciliation-core`.
- Adopt `schema-migration-core` to govern the normalized SQLite WAL migration in `kiln-implementer`, and adopt `content-identity-core` to unify domain-tagged BLAKE3 framing across `kiln-core::types::ContentId`, `kiln-observe-core::identity`, and `kiln-codec`.
- Unify DAG validation, topological wave scheduling, and cycle rejection across `kiln-build-graph`, CI DAGs, swarm DAGs (`kiln-core::fleet::swarm`), and rolling rollout waves (`kiln-core::fleet::reconciler`) using `choregraph` / `execution-graph`.
- Standardize admission validation (`kiln-core::fair_admission`, `kiln-core::fleet::admission`, `kiln-implementer/src/admission.rs`) and long-lived provider/worker lifecycles on `runtime-admission-core` and `component-lifecycle`.

## Impact

- **Crates**: `Cargo.toml`, `crates/kiln-core`, `crates/kiln-build-graph`, `crates/kiln-observe-core`, `crates/kiln-codec`, `crates/kiln-implementer`, `crates/kiln-fleet`, `crates/kiln-provider-api`.
- **Core/Shell boundary**: Every shared core engine remains `no_std + alloc` with zero OS clocks, files, sockets, or provider imports; imperative shells continue to own SQLite transactions, network calls, and process execution.
- **Line-count & duplication reduction**: Eliminates duplicated campaign progression, reserve-before-effect state machines, ad-hoc BLAKE3 domain-tag concatenation, and bespoke DAG/admission logic while preserving exact serialization schemas.
- **Testing**: Positive and negative pure `no_std` unit tests plus golden parity tests verifying exact compatibility with `kiln.implementation-campaign.v1`, `kiln.implementation-authority-state.v1`, `kiln.fleet-guest-move-journal.v1`, and `publication_effects` recovery.
