# Self-Healing CI Remediation Specification Delta

## Purpose

Replace passive CI failure notifications from static bots (`adeci/nixbot`) with an autonomous, bounded, deterministic self-healing remediation engine in pure `kiln-core`, verified by `kiln-sim` and exposed through `kiln-fleet` and `kiln-web-service`.

## ADDED Requirements

### Requirement: Pure core fingerprints Nix evaluation, build, and deploy-guard failures deterministically

r[kiln.sup.heal.fingerprint] `crates/kiln-core/src/fleet/remediation.rs` MUST deterministically normalize and compute a domain-tagged BLAKE3 `ContentId` fingerprint for `NixEval`, `DerivationBuild`, and `DeployGuardDegraded` failure observations while validating input bounds before planning remediation.

#### Scenario: Identical failure root causes produce identical fingerprints across runs

r[kiln.sup.heal.fingerprint.deterministic]
- GIVEN two `FailureObservation` inputs for the same repository, target attribute or host, `FailureClass`, and normalized diagnostic key differing only in ephemeral build timestamps or `/nix/store` temp paths
- WHEN `fingerprint_failure` computes each failure fingerprint
- THEN both inputs yield the exact same 32-byte BLAKE3 `ContentId`, whereas distinct failure classes or distinct diagnostic keys yield distinct `ContentId` values

#### Scenario: Empty or oversized failure inputs fail closed

r[kiln.sup.heal.fingerprint.bounds]
- GIVEN a `FailureObservation` with an empty repository/candidate identifier or an excerpt exceeding `MAX_FAILURE_EXCERPT_BYTES`
- WHEN `fingerprint_failure` validates the observation
- THEN it returns a structured `Diagnostic` error without mutating `RemediationLedger` or emitting work

### Requirement: Remediation ledger enforces retry budgets, cooldowns, and active deduplication

r[kiln.sup.heal.budget] `RemediationLedger` MUST enforce `max_retries`, `cooldown_ms`, `max_active_per_repo`, and single-active-attempt-per-fingerprint deduplication using explicit caller-supplied `now_ms: u64`.

#### Scenario: Active repair attempt suppresses duplicate remediation work

r[kiln.sup.heal.budget.dedup]
- GIVEN a `FailureObservation` whose computed fingerprint already has an active `ImplementationWork` recorded in `RemediationLedger`
- WHEN `plan_remediation` evaluates a repeated failure report for the same fingerprint
- THEN it returns `RemediationAction::Deduplicated` referencing the existing work identity and does not increment `attempt_count` or emit a second `ImplementationWork`

#### Scenario: Cooldown window defers premature retry emission

r[kiln.sup.heal.budget.cooldown]
- GIVEN a prior remediation attempt for a fingerprint completed at `last_attempt_ms` and `now_ms < last_attempt_ms + policy.cooldown_ms`
- WHEN `plan_remediation` evaluates a new failure observation for that fingerprint
- THEN it returns `RemediationAction::CooldownActive` with `ready_at_ms = last_attempt_ms + policy.cooldown_ms` and emits no new work

### Requirement: Bounded remediation emits ImplementationWork or escalates to operator Decision

r[kiln.sup.heal.plan] `plan_remediation` MUST emit a bounded `ImplementationWork` remediation request bound to the exact failing candidate revision when retry budget permits, and MUST escalate to an operator `Decision` once `max_retries` is exhausted.

#### Scenario: Eligible failure emits bounded ImplementationWork

r[kiln.sup.heal.plan.emit_work]
- GIVEN a `NixEval`, `DerivationBuild`, or `DeployGuardDegraded` failure for candidate revision `rev_1` with `attempt_count < policy.max_retries`, elapsed cooldown, and available repository capacity
- WHEN `plan_remediation` evaluates the failure
- THEN it increments `attempt_count`, records the active attempt in `RemediationLedger`, and returns `RemediationAction::EmitWork` containing an `ImplementationWork` bound to `base = Some(rev_1)`, `policy.permitted_paths`, `policy.remediation_budget`, and the failure fingerprint

#### Scenario: Exhausted retry budget escalates to operator decision

r[kiln.sup.heal.plan.escalate]
- GIVEN a failure fingerprint with `attempt_count >= policy.max_retries` and no active repair attempt
- WHEN `plan_remediation` evaluates the failure
- THEN it marks the fingerprint exhausted and returns `RemediationAction::EscalateToOperator` producing an operator `Decision` prompt naming the candidate, failure class, fingerprint, and attempt count without emitting further autonomous work

### Requirement: Pure no_std remediation engine is verified under deterministic chaos simulation

r[kiln.sup.heal.nostd_sim] `crates/kiln-core/src/fleet/remediation.rs` MUST build under `#![no_std]` + `alloc` with zero OS/I/O/provider imports and MUST be exercised by `crates/kiln-sim` deterministic simulation across multi-seed fault schedules.

#### Scenario: Multi-seed chaos simulation preserves remediation safety invariants

r[kiln.sup.heal.nostd_sim.invariants]
- GIVEN a `kiln-sim` schedule injecting repeated `NixEval`, `DerivationBuild`, and `DeployGuardDegraded` failures alongside clock advances and work outcomes
- WHEN `run_simulation` executes across multiple seeds and checks invariants after every step
- THEN active remediations never exceed `max_active_per_repo`, emitted repairs per fingerprint never exceed `max_retries`, duplicate concurrent repairs never occur, and identical seeds produce byte-identical `SimReport` digests

### Requirement: Remediation planning is exposed uniformly across Fleet API, CLI, MCP, authority, and web proxy

r[kiln.sup.heal.shell_rpc] `POST /v1/remediate/plan` MUST be registered in `FLEET_RPC_REGISTRY` and `ENTRY_POINTS` under `AccessTier::OperatorWrite` and exposed consistently by `kiln-fleet` HTTP, CLI (`remediate-plan`), MCP (`kiln_remediate_plan`), and `kiln-web-service` (`/api/fleet/remediate/plan`).

#### Scenario: Fleet RPC catalog, authority table, CLI, MCP, and web proxy remain in parity

r[kiln.sup.heal.shell_rpc.parity]
- GIVEN `fleet.remediate.plan` declared in `FLEET_RPC_REGISTRY` with `HttpMethod::Post`, `/v1/remediate/plan`, `AccessTier::OperatorWrite`, `cli_command = Some("remediate-plan")`, `mcp_tool = Some("kiln_remediate_plan")`, and `WebProxyPolicy::ExactPath`
- WHEN conformance tests validate `kiln-fleet/src/{api,cli,mcp}.rs`, `authority::ENTRY_POINTS`, and `kiln-web-service/src/fleet.rs`
- THEN every surface resolves `POST /v1/remediate/plan` identically, `GET /api/fleet/remediate/plan` or query-bearing proxy calls are rejected, and frozen `crates/kiln-web-service/src/*.js` files remain untouched

#### Scenario: Dry-run remediation planning leaves durable ledgers unchanged

r[kiln.sup.heal.shell_rpc.dry_run_vs_commit]
- GIVEN an operator request to `POST /v1/remediate/plan` with `dry_run = true`
- WHEN `kiln-fleet` evaluates the request
- THEN it returns the serialized `RemediationAction` plan with HTTP `200` without mutating `RemediationLedger`, `WorkLedger`, or `DecisionLedger`, whereas `dry_run = false` atomically commits the emitted work or escalation decision
