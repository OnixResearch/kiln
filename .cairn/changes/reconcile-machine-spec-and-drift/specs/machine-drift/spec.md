# Machine Spec, Status, and Drift Reconciliation Specification Delta

## Purpose

Track desired vs observed NixOS host state with Kubernetes-style `spec`/`status`/`observedGeneration` semantics inside pure `kiln-core`.

## ADDED Requirements

### Requirement: Pure core classifies machine drift from spec and observed status

r[kiln.fleet.machine_drift.classify] `kiln-core::fleet` MUST deterministically classify every machine as `InSync`, `Drifted`, `Degraded`, or `Unknown` from `(MachineSpec, MachineObservedStatus, now_ms)` without performing I/O or reading system clocks.

#### Scenario: Lagging observed generation or mismatched rev reports Drifted

r[kiln.fleet.machine_drift.drifted]
- GIVEN a machine has `spec.target_rev = rev_b` at `spec_generation = 4` and `status.observed_rev = rev_a` at `observed_generation = 3`
- WHEN `classify_machine_drift` evaluates the machine
- THEN it returns `Drifted` with the exact expected and observed revisions

#### Scenario: Failed smoke or Degraded condition overrides revision match

r[kiln.fleet.machine_drift.degraded]
- GIVEN a machine matches `spec.target_rev` but carries condition `SmokePassed = False` or `Degraded = True`
- WHEN `classify_machine_drift` evaluates the machine
- THEN it returns `Degraded` rather than `InSync`

### Requirement: Machine spec updates enforce optimistic concurrency

r[kiln.fleet.machine_drift.cas] `POST /v1/machines/{host}/spec` MUST increment `spec_generation` monotonically and reject updates carrying a stale `expected_generation` with HTTP `409 Conflict`.

#### Scenario: Stale spec writer is rejected without mutating state

r[kiln.fleet.machine_drift.cas.conflict]
- GIVEN machine `aspen3` is at `spec_generation = 2`
- WHEN a caller submits `POST /v1/machines/aspen3/spec` with `expected_generation = 1`
- THEN `kiln-fleet` returns HTTP `409` and leaves `spec_generation = 2` unchanged
