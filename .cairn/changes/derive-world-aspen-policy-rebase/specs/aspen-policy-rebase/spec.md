# Aspen/Molten Policy-Rebaseable World History Specification Delta

## Purpose

Turn Molten deterministic playback logs into policy-rebaseable Mantle derivations so Basalt/UCAN and Nickel security policy upgrades can be audited deterministically against historical actor traces.

## ADDED Requirements

### Requirement: Molten vat traces encode as pure derivations parameterized by policy

r[derive.aspen.trace_drv] Every Molten replayable vat trace MUST pin `(initial_state_hash, policy_tree_hash, handler_profile_hash, effect_log_hash)` so identical inputs reproduce identical Preserves traces and final BLAKE3 state hashes.

#### Scenario: Rebasing an effect log onto a stricter Basalt/UCAN policy flags exact newly denied turns

r[derive.aspen.policy_rebase] r[derive.aspen.fail_closed]
- GIVEN a recorded Molten vat effect log accepted under `policy_v1`
- WHEN rebased onto `policy_v2` that revokes a delegated UCAN ability used at turn `k`
- THEN deterministic replay MUST deny turn `k` fail-closed and record the exact turn index, capability ref, and state-hash divergence in `aspen.policy-audit-diff.v1`

### Requirement: Unchanged vat capability surfaces short-circuit via early cutoff

r[derive.aspen.early_cutoff]
- GIVEN a multi-vat trace rebased onto a policy update that affects only vat `A` and leaves vat `B`'s policy projection hash identical
- WHEN replaying the multi-vat derivation
- THEN vat `B` MUST reuse its cached BLAKE3 final state hash without re-execution
