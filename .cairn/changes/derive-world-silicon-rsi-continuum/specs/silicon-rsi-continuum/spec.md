# Kiln Wave 14 Silicon-to-RSI Continuum Specification

## Purpose

Defines Kiln's orchestration, single-use lockbox gating, and 15-wave master DAG completeness for Wave 14 (`derive-world-silicon-rsi-continuum`).

## ADDED Requirements

### Requirement: Single-Use Lockbox Condition Gate
r[derive.w14.lockbox_single_use_gate] `workflows/derive-world-wave14-silicon-rsi.ncl` MUST gate `Merge(collect)` and `WAVE14_VERDICT=PASS` on a native Lattice `Condition` matching `LOCKBOX_SINGLE_USE=UNCONSUMED_VERIFIED`.

#### Scenario: Lockbox replay refusal blocks Wave 14
- **GIVEN** the environment-lab arm emits `LOCKBOX_SINGLE_USE=REPLAY_REFUSED`
- **WHEN** the Wave 14 Condition node evaluates stdout
- **THEN** execution takes the replay-refused branch and never seals `WAVE14_VERDICT=PASS`.

### Requirement: 15-Wave Master Orchestrator Completeness
r[derive.w14.master_orchestrator_completeness] `workflows/derive-world-master.ncl` MUST audit all 32 Derive-the-World Cairn changes across 11 repositories (`21 kiln + 2 mantle + 1 lattice + 1 cairn + 1 vein + 1 aspen + 1 chaoscontrol + 1 kamacite + 1 basalt + 1 mneme + 1 compiler-lab`), chain Waves 0..14 via native `subworkflow` and `condition` nodes, and seal `DERIVE_WORLD_VERDICT=PASS` with `waves=15/15`.

#### Scenario: All 15 waves and 11 repository audits succeed
- **GIVEN** Waves 0..14 all emit `WAVE<N>_VERDICT=PASS` and all 32 Cairn changes resolve
- **WHEN** Node 32 seals the master manifest
- **THEN** `DERIVE_WORLD_VERDICT.txt` records `DERIVE_WORLD_VERDICT=PASS` and `waves=15/15`.
