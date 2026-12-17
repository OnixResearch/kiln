# OnixOS Rebaseable Fleet-Intent Recipes Specification

## Purpose

Turn fleet-wide Nix/Nickel configuration changes into typed, rebaseable Mantle derivations that automatically cover newly admitted hosts and short-circuit unaffected hosts via BLAKE3 early cutoff.

## Requirements

### Requirement: Fleet mutations declare typed Nickel selectors and pure host transforms

r[derive.onixos.intent_contract] `onixos.intent-recipe.v1` MUST reject untyped host mutations and evaluate selector predicates and transforms purely inside a Mantle sandbox without SSH or network access.

#### Scenario: Newly added host automatically receives rebased fleet hardening recipe

r[derive.onixos.rebase_coverage]
- GIVEN an intent recipe hardening systemd units for all hosts tagged `"fleet"`
- WHEN rebased onto a trunk inventory that added a new host `aspen4` tagged `"fleet"`
- THEN replaying the recipe transforms `aspen4` automatically and emits updated per-host closure digests

### Requirement: Unchanged host closures short-circuit rollout via early cutoff

r[derive.onixos.per_host_cutoff]
- GIVEN a replayed fleet-intent derivation where 3 of 4 hosts produce identical BLAKE3 closure digests to trunk
- WHEN generating the rollout plan
- THEN rollout planning MUST schedule only the 1 changed host for deployment and record `early_cutoff_noop` for the 3 unchanged hosts
