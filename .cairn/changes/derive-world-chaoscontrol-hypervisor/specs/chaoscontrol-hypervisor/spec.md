# Kiln Wave 10 ChaosControl Hypervisor Orchestration Specification

## Purpose

Specifies how `OnixResearch/kiln` orchestrates, gates, and seals Wave 10 (`derive-world-chaoscontrol-hypervisor`) across `brittonr/chaoscontrol` and the 11-wave Derive-the-World master workflow.

## ADDED Requirements

### Requirement: Wave 10 Parallel Hypervisor Verification & Repeatability Condition Gate
r[derive.w10.repeatability_condition_gate] `workflows/derive-world-wave10-chaoscontrol-hypervisor.ncl` MUST execute all 4 ChaosControl verification arms (Static-PVH + chunked overlay snapshots, runtime repeatability + probe-drift gate, differential WASM-vs-KVM equivalence, and 3-node OnixOS fleet cohort + adversarial shell-attack campaigns) and gate merge convergence on a native Lattice `Condition` matching `REPEATABILITY_GATE=PASS`.

#### Scenario: Repeatability failure halts Wave 10 verdict sealing
- **GIVEN** the runtime determinism arm outputs `REPEATABILITY_GATE=FAIL`
- **WHEN** the Wave 10 Lattice `Condition` node evaluates the arm stdout
- **THEN** execution routes to the `drift_detected` branch and never reaches the `Merge(collect)` or `WAVE10_VERDICT=PASS` seal node.

### Requirement: 11-Wave Master Orchestrator Completeness
r[derive.w10.master_orchestrator_completeness] `workflows/derive-world-master.ncl` MUST audit all 24 Derive-the-World Cairn changes across 7 repositories (`17 kiln + 2 mantle + 1 lattice + 1 cairn + 1 vein + 1 aspen + 1 chaoscontrol`), execute Waves 0..10 via native `subworkflow` and `condition` nodes, and seal `DERIVE_WORLD_VERDICT=PASS` with `waves=11/11`.

#### Scenario: All 11 wave verdicts and 7 repo audits pass
- **GIVEN** every wave subworkflow `0..10` emits `WAVE<N>_VERDICT=PASS` and all 24 Cairn changes resolve cleanly
- **WHEN** Node 24 seals the master verdict
- **THEN** `DERIVE_WORLD_VERDICT.txt` records `DERIVE_WORLD_VERDICT=PASS` and `waves=11/11`.

### Requirement: Honest Single-vCPU Boundary Preservation
r[derive.w10.single_vcpu_boundary] Kiln orchestration and merge-train receipts for Wave 10 MUST preserve ChaosControl's `REQUIRED_VCPUS = 1` non-claim and MUST NOT attest portable strict SMP deterministic execution.

#### Scenario: Wave 10 receipt carries explicit single-vCPU scope
- **GIVEN** a passing Wave 10 verification run
- **WHEN** Kiln seals `WAVE10_VERDICT.txt`
- **THEN** the receipt records `required_vcpus=1` alongside `repeatability_gate=PASS`.
