## Phase 1: Pure Remediation State Machine (`kiln-core`)

- [ ] [serial] Create `crates/kiln-core/src/fleet/remediation.rs` (`#![no_std]` + `alloc`) implementing `FailureClass`, `FailureObservation`, `RemediationPolicy`, `RemediationLedger`, `RemediationAction`, canonical diagnostic normalization, and domain-tagged BLAKE3 failure fingerprinting. r[kiln.sup.heal.fingerprint] r[kiln.sup.heal.fingerprint.deterministic] r[kiln.sup.heal.fingerprint.bounds]
- [ ] [serial] Implement `plan_remediation` in `crates/kiln-core/src/fleet/remediation.rs` enforcing active-attempt deduplication, cooldown windows, per-repo concurrency caps, bounded `ImplementationWork` emission, and operator `Decision` escalation on retry exhaustion. r[kiln.sup.heal.budget] r[kiln.sup.heal.budget.dedup] r[kiln.sup.heal.budget.cooldown] r[kiln.sup.heal.plan] r[kiln.sup.heal.plan.emit_work] r[kiln.sup.heal.plan.escalate]
- [ ] [parallel] Add positive and negative `no_std` unit tests covering deterministic fingerprinting across `NixEval` / `DerivationBuild` / `DeployGuardDegraded`, oversized input refusal, active deduplication, cooldown deferral, `ImplementationWork` emission, and `max_retries` escalation. r[kiln.sup.heal.fingerprint.deterministic] r[kiln.sup.heal.fingerprint.bounds] r[kiln.sup.heal.budget.dedup] r[kiln.sup.heal.budget.cooldown] r[kiln.sup.heal.plan.emit_work] r[kiln.sup.heal.plan.escalate]

## Phase 2: Deterministic Simulation (`kiln-sim`)

- [ ] [serial] Integrate `RemediationLedger` and `plan_remediation` into `crates/kiln-sim/src/{world.rs,runner.rs}` with fault injection for `NixEval`, `DerivationBuild`, and `DeployGuardDegraded` failures plus global safety invariants and multi-seed parity tests. r[kiln.sup.heal.nostd_sim] r[kiln.sup.heal.nostd_sim.invariants]

## Phase 3: Fleet API, CLI, MCP, Authority & Web Proxy Integration

- [ ] [parallel] Register `fleet.remediate.plan` (`POST /v1/remediate/plan`) in `crates/kiln-core/src/fleet/rpc_registry.rs` and `crates/kiln-core/src/implementation/authority/entry_points.rs` (`ENTRY_POINTS`) with `OperatorWrite` access tier. r[kiln.sup.heal.shell_rpc] r[kiln.sup.heal.shell_rpc.parity]
- [ ] [parallel] Implement `POST /v1/remediate/plan` (supporting both `dry_run` preview and atomic commit), `kiln-fleet remediate-plan` in `cli.rs`, and `kiln_remediate_plan` in `mcp.rs`. r[kiln.sup.heal.shell_rpc] r[kiln.sup.heal.shell_rpc.dry_run_vs_commit]
- [ ] [parallel] Add `POST /api/fleet/remediate/plan` to the explicit proxy allowlist in `crates/kiln-web-service/src/fleet.rs` without modifying any frozen `crates/kiln-web-service/src/*.js` files. r[kiln.sup.heal.shell_rpc.parity]
- [ ] [serial] Add end-to-end conformance and negative tests across `kiln-core`, `kiln-sim`, `kiln-fleet`, and `kiln-web-service` verifying `FLEET_RPC_REGISTRY` / `ENTRY_POINTS` parity, `dry_run` non-mutation, and `no_std` core build hygiene. r[kiln.sup.heal.nostd_sim] r[kiln.sup.heal.shell_rpc.parity] r[kiln.sup.heal.shell_rpc.dry_run_vs_commit]
