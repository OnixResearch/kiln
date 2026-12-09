# kiln-fleet Specification

## Purpose

Scaffolded from explicit request material: Expose tick_ms, leadership_transfers_sent, and leadership_transfers_accepted in ClusterTelemetry (/v1/health) with unit tests in crates/kiln-fleet/src/orchestrate/plane/cluster.

## Requirements

### Requirement: Deterministic core behavior
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.core] The system MUST implement the requested behavior through deterministic, reviewable logic.

#### Scenario: Evaluate core behavior
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.core.evaluate]
- GIVEN reviewed inputs for this change
- WHEN Cairn evaluates the core behavior
- THEN the result is stable for equivalent inputs
- AND hidden network, clock, or environment state is not required

### Requirement: Operator CLI surface
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.cli] The system MUST expose the behavior through an operator-visible Cairn surface.

#### Scenario: Use operator surface
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.cli.use]
- GIVEN an operator invokes the documented surface
- WHEN Cairn completes the command
- THEN the command emits a deterministic receipt
- AND the receipt includes stable issue information for invalid input

### Requirement: Verification coverage
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.verification] The system MUST verify the change with positive and negative regression coverage.

#### Scenario: Run verification
r[cairn.developer_experience.expose_cluster_tick_and_transfer_telemetry.verification.run]
- GIVEN the repository verification suite
- WHEN focused checks for `kiln-fleet` run
- THEN valid fixtures pass
- AND invalid fixtures fail closed with deterministic issue codes
