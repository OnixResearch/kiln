# fleet-orchestration Specification

## Purpose

Scaffolded from explicit request material: Extend kiln_machine_drain to orchestrate zero-downtime host evacuation before deploy or reboot: transfer Raft leaders off the draining host, pause/checkpoint/move running Cloud Hypervisor guests via move-running-guest-workloads, migrate remaining bare-metal interactive Rex agent sessions via rex-niri pour --migrate with Kiln claim holder-host handoff, and verify clean evacuation via kiln doctor host before admitting deploy or reboot.

## Requirements

### Requirement: Deterministic core behavior
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.core] The system MUST implement the requested behavior through deterministic, reviewable logic.

#### Scenario: Evaluate core behavior
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.core.evaluate]
- GIVEN reviewed inputs for this change
- WHEN Cairn evaluates the core behavior
- THEN the result is stable for equivalent inputs
- AND hidden network, clock, or environment state is not required

### Requirement: Operator CLI surface
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli] The system MUST expose the behavior through an operator-visible Cairn surface.

#### Scenario: Use operator surface
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.cli.use]
- GIVEN an operator invokes the documented surface
- WHEN Cairn completes the command
- THEN the command emits a deterministic receipt
- AND the receipt includes stable issue information for invalid input

### Requirement: Verification coverage
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.verification] The system MUST verify the change with positive and negative regression coverage.

#### Scenario: Run verification
r[cairn.developer_experience.orchestrate_zero_downtime_host_drain.verification.run]
- GIVEN the repository verification suite
- WHEN focused checks for `fleet-orchestration` run
- THEN valid fixtures pass
- AND invalid fixtures fail closed with deterministic issue codes
