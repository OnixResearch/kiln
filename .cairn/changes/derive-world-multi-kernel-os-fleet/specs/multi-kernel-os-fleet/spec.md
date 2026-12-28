# Kiln Wave 12 Multi-Kernel OS & Fleet Generation Specification

## Purpose

Defines Kiln's orchestration and zero-exclusion generation sealing gate for Wave 12 (`derive-world-multi-kernel-os-fleet`).

## ADDED Requirements

### Requirement: Zero-Exclusion Generation Seal Gate
r[derive.w12.zero_exclusion_seal_gate] `workflows/derive-world-wave12-multi-kernel-os.ncl` MUST gate merge convergence on a native Lattice `Condition` matching `GENERATION_SEAL=ZERO_EXCLUSION`.

#### Scenario: Excluded path or substrate capability mismatch halts Wave 12
- **GIVEN** the OnixOS lowering/sealing arm emits `GENERATION_SEAL=FAIL`
- **WHEN** the Wave 12 Condition node evaluates stdout
- **THEN** execution takes the failure branch and blocks `WAVE12_VERDICT=PASS`.
