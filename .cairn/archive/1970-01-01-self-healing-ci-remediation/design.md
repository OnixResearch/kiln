## Core / Shell Preservation Invariant

`crates/kiln-core/src/fleet/remediation.rs` MUST compile under `#![no_std]` + `alloc` with zero OS clocks, filesystem/network I/O, or provider crate dependencies. Every planning function takes explicit state, policy bounds, and `now_ms: u64` as inputs and returns deterministic `RemediationPlan` intents without mutating external systems.

## 1. Deterministic BLAKE3 Failure Fingerprinting

- **Module**: `crates/kiln-core/src/fleet/remediation.rs`.
- **Failure Classes**:
  - `FailureClass::NixEval`: Flake/expression evaluation failures.
  - `FailureClass::DerivationBuild`: Nix build or check derivation failures.
  - `FailureClass::DeployGuardDegraded`: Post-deploy host health or smoke check regression (`MachineDriftState::Degraded` / `MachineConditionKind::Degraded`).
- **Canonical Identity**:
  - Domain tag `"kiln.fleet.remediation-fingerprint.v1"` hashed via BLAKE3 over length-prefixed `(repository, target_attr_or_host, failure_class, normalized_diagnostic_key)`.
  - Diagnostic normalization strips ephemeral timestamps, store-hash build temp paths, and ANSI escapes before hashing so identical root causes across retries map to the same `ContentId` fingerprint.
  - Bounded inputs (`MAX_REPOSITORY_BYTES`, `MAX_DIAGNOSTIC_KEY_BYTES`, `MAX_FAILURE_EXCERPT_BYTES`) fail closed with typed `Diagnostic` errors.

## 2. Retry Budget, Cooldown, and Deduplication State Machine

- **Policy (`RemediationPolicy`)**:
  - `max_retries: u32` (bounded by `MAX_REMEDIATION_RETRIES`)
  - `cooldown_ms: u64` (bounded by `MAX_REMEDIATION_COOLDOWN_MS`)
  - `max_active_per_repo: usize` (bounded by `MAX_ACTIVE_REMEDIATIONS_PER_REPO`)
  - `remediation_budget: WorkBudget` and `permitted_paths: Vec<String>` for emitted repair work.
- **Ledger (`RemediationLedger`)**:
  - Tracks per-fingerprint `RemediationRecord`: `fingerprint: ContentId`, `attempt_count: u32`, `last_attempt_ms: Option<u64>`, `active_work_id: Option<ContentId>`, `escalated_decision_id: Option<ContentId>`, and `terminal_exhausted: bool`.
- **Transition Rules (`plan_remediation`)**:
  1. Validate failure observation bounds and compute `fingerprint`.
  2. If `active_work_id.is_some()` for `fingerprint`, return `RemediationAction::Deduplicated { existing_work_id }` (no duplicate work emitted).
  3. If `escalated_decision_id.is_some()` or `attempt_count >= policy.max_retries`, return `RemediationAction::EscalateToOperator` (or `AlreadyEscalated`), constructing a fleet operator `Decision` prompt identifying the candidate, failure class, fingerprint, and exhausted attempt count.
  4. If `active_repo_count >= policy.max_active_per_repo`, return `RemediationAction::DeferredRepoCapacity`.
  5. If `last_attempt_ms` is within `policy.cooldown_ms` of `now_ms`, return `RemediationAction::CooldownActive { ready_at_ms }`.
  6. Otherwise increment `attempt_count`, record `last_attempt_ms = Some(now_ms)`, bind `base: Some(candidate_rev)` and `permitted_paths`, and emit `RemediationAction::EmitWork(Box<ImplementationWork>)`.

## 3. Deterministic Simulation (`crates/kiln-sim`)

- Extend `SimWorld` and `runner.rs` in `crates/kiln-sim` to inject `NixEval`, `DerivationBuild`, and `DeployGuardDegraded` failures alongside clock advances and work completion/failure outcomes.
- Add global safety invariants checked after every step:
  - Active remediation count per repository never exceeds `policy.max_active_per_repo`.
  - No fingerprint ever emits more than `policy.max_retries` `ImplementationWork` items.
  - No two concurrently active remediation work items share the same failure `fingerprint`.
  - Any fingerprint reaching `max_retries` transitions deterministically to operator escalation with a valid `Decision` prompt.

## 4. Shell Integration & RPC Surface Parity

- **RPC Catalog (`crates/kiln-core/src/fleet/rpc_registry.rs` & `entry_points.rs`)**:
  - Register `fleet.remediate.plan` (`POST /v1/remediate/plan`, `AccessTier::OperatorWrite`, `cli_command: Some("remediate-plan")`, `mcp_tool: Some("kiln_remediate_plan")`, `web_proxy: WebProxyPolicy::ExactPath`, `authority_route: "POST /v1/remediate/plan"`).
  - Add corresponding `operator(FLEET_API, "POST /v1/remediate/plan")` row in `ENTRY_POINTS`.
- **HTTP Handler (`crates/kiln-fleet/src/api.rs`)**:
  - `POST /v1/remediate/plan` accepts a `deny_unknown_fields` JSON payload specifying failure observation, candidate revision, and `dry_run: bool` (defaulting to safe preview or explicit commit).
  - When `dry_run = true`, computes and returns the `RemediationPlan` without mutating `RemediationLedger`, `WorkLedger`, or `DecisionLedger`.
  - When `dry_run = false`, commits the resulting `ImplementationWork` or operator `Decision` and updates `RemediationLedger` inside one atomic store update.
- **CLI, MCP, and Web Proxy**:
  - `crates/kiln-fleet/src/cli.rs`: `kiln-fleet remediate-plan` subcommand forwarding to `POST /v1/remediate/plan`.
  - `crates/kiln-fleet/src/mcp.rs`: `kiln_remediate_plan` tool schema and handler.
  - `crates/kiln-web-service/src/fleet.rs`: allowlist `("POST", ["remediate", "plan"]) if query.is_none() => Some("/v1/remediate/plan".to_owned())` with zero edits to frozen `*.js` files.
