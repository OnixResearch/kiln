# Kiln Wave 13 Epistemic Memory, Compositor & Op-Braked Agents Specification

## Purpose

Defines Kiln's orchestration and op-brake enforcement gate for Wave 13 (`derive-world-epistemic-agent-shell`).

## ADDED Requirements

### Requirement: Op-Brake Enforcement Condition Gate
r[derive.w13.op_brake_gate] `workflows/derive-world-wave13-epistemic-agents.ncl` MUST gate `Merge(collect)` and `WAVE13_VERDICT=PASS` on a native Lattice `Condition` matching `OP_BRAKE_GUARD=ENFORCED`.

#### Scenario: Bypassed op-brake or silent skill-cache shift halts Wave 13
- **GIVEN** the Animus guardrail arm emits `OP_BRAKE_GUARD=BYPASSED`
- **WHEN** the Wave 13 Condition node evaluates stdout
- **THEN** execution takes the failure branch and never seals `WAVE13_VERDICT=PASS`.
