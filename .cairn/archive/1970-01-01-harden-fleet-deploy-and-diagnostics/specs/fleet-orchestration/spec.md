# fleet-orchestration Specification

## Purpose

Scaffolded from explicit request material: Harden onix-deploy against mid-switch caller death (detached systemd-run switch unit, host-side dead-man rollback timer, pre-switch session-unit suicide lint), add single-command kiln doctor host forensics, and add liveness-aware orphan claim detection and grace-window reaping across kiln-fleet-core and kiln-fleet.

## Requirements

### Requirement: Deterministic core behavior
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.core] The system MUST implement the requested behavior through deterministic, reviewable logic.

#### Scenario: Evaluate core behavior
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.core.evaluate]
- GIVEN reviewed inputs for this change
- WHEN Cairn evaluates the core behavior
- THEN the result is stable for equivalent inputs
- AND hidden network, clock, or environment state is not required

### Requirement: Operator CLI surface
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.cli] The system MUST expose the behavior through an operator-visible Cairn surface.

#### Scenario: Use operator surface
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.cli.use]
- GIVEN an operator invokes the documented surface
- WHEN Cairn completes the command
- THEN the command emits a deterministic receipt
- AND the receipt includes stable issue information for invalid input

### Requirement: Verification coverage
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.verification] The system MUST verify the change with positive and negative regression coverage.

#### Scenario: Run verification
r[cairn.developer_experience.harden_fleet_deploy_and_diagnostics.verification.run]
- GIVEN the repository verification suite
- WHEN focused checks for `fleet-orchestration` run
- THEN valid fixtures pass
- AND invalid fixtures fail closed with deterministic issue codes
