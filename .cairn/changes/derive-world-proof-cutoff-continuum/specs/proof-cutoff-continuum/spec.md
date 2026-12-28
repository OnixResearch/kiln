# Kiln Wave 11 Proof-Carrying Semantic Cutoff Specification

## Purpose

Defines Kiln's orchestration and merge-train gating for Wave 11 (`derive-world-proof-cutoff-continuum`).

## ADDED Requirements

### Requirement: Semantic Cutoff Proof Condition Gate
r[derive.w11.semantic_cutoff_gate] `workflows/derive-world-wave11-proof-cutoff.ncl` MUST gate `Merge(collect)` and `WAVE11_VERDICT=PASS` on a native Lattice `Condition` matching `SEMANTIC_CUTOFF_PROOF=PASS`.

#### Scenario: Failed semantic cutoff proof halts Wave 11
- **GIVEN** the Kamacite/Noble cutoff verification arm emits `SEMANTIC_CUTOFF_PROOF=FAIL`
- **WHEN** the Wave 11 Condition node evaluates stdout
- **THEN** execution takes the failure branch and never seals `WAVE11_VERDICT=PASS`.
