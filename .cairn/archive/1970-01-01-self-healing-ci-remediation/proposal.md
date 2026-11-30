## Why

Static CI bots such as `adeci/nixbot` only post status comments or rerun whole jobs when Nix evaluation, derivation builds, or post-deploy host health checks fail. In OnixResearch's factory control plane, failed candidates—whether a broken flake evaluation, a failing Nix derivation, or a `MachineDriftState::Degraded` host flagged by `deploy-guard`—still require manual triage to decide whether to launch a bounded repair attempt or escalate to an operator, risking either infinite retry loops on deterministic failures or silent stalls across the fleet.

## What Changes

- Add a pure `no_std + alloc` autonomous remediation state machine in `crates/kiln-core/src/fleet/remediation.rs` that classifies `NixEval`, `DerivationBuild`, and `DeployGuardDegraded` failures, computes deterministic domain-tagged BLAKE3 failure fingerprints, enforces bounded retry budgets, cooldown windows, and active-attempt deduplication, and either emits a bounded `ImplementationWork` remediation request or escalates to a fleet operator `Decision` once budgets are exhausted.
- Exercise multi-actor remediation scheduling, deduplication, cooldown enforcement, retry exhaustion, and escalation invariants inside `crates/kiln-sim` under seeded deterministic chaos simulation.
- Wire shell execution and API surface across `crates/kiln-fleet` (`POST /v1/remediate/plan`, CLI `kiln-fleet remediate-plan`, MCP `kiln_remediate_plan`), `crates/kiln-core/src/implementation/authority/entry_points.rs` (`ENTRY_POINTS`), `crates/kiln-core/src/fleet/rpc_registry.rs` (`FLEET_RPC_REGISTRY`), and `crates/kiln-web-service/src/fleet.rs` (`/api/fleet/remediate/plan` proxy allowlist).

## Impact

- **Crates**: `crates/kiln-core`, `crates/kiln-sim`, `crates/kiln-fleet`, `crates/kiln-web-service` (zero changes to frozen `crates/kiln-web-service/src/*.js`).
- **Core / Shell boundary**: All fingerprinting, budget accounting, deduplication, cooldown gating, `ImplementationWork` construction, and operator escalation decisions remain pure `no_std + alloc` without clocks, SQLite, or provider imports; `kiln-fleet` owns durable persistence, wall-clock `now_ms`, and effect dispatch.
- **Safety & determinism**: Bounded `MAX_RETRIES`, `MAX_ACTIVE_PER_REPO`, and cooldown windows prevent runaway repair loops; identical seeds in `kiln-sim` produce identical state digests.
- **Testing**: Pure unit tests (positive and negative), `kiln-sim` multi-seed invariant sweeps, `FLEET_RPC_REGISTRY` / `ENTRY_POINTS` parity conformance tests, and `kiln-fleet` + `kiln-web-service` route tests.
