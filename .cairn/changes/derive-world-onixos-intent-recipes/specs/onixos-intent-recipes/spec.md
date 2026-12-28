# OnixOS Rebaseable Fleet-Intent Recipes Specification Delta

## Purpose

Turn fleet-wide Nix/Nickel configuration changes into typed, rebaseable Mantle derivations that automatically cover newly admitted hosts and short-circuit unaffected hosts via BLAKE3 early cutoff.

## ADDED Requirements

### Requirement: Fleet mutations declare typed Nickel selectors and pure host transforms

r[derive.onixos.intent_contract] `onixos.intent-recipe.v1` MUST reject untyped host mutations and evaluate selector predicates and transforms purely inside a Mantle sandbox without SSH or network access.

#### Scenario: Newly added host automatically receives rebased fleet hardening recipe

r[derive.onixos.rebase_coverage]
- GIVEN an intent recipe hardening systemd units for all hosts tagged `"fleet"`
- WHEN rebased onto a trunk inventory that added a new host `aspen4` tagged `"fleet"`
- THEN replaying the recipe transforms `aspen4` automatically and emits updated per-host closure digests

### Requirement: Unchanged host closures short-circuit rollout via early cutoff

r[derive.onixos.per_host_cutoff] Rollout planning MUST compare per-host BLAKE3 closure digests against trunk and MUST record `early_cutoff_noop` for every unchanged host without scheduling a deployment.

#### Scenario: Only hosts with modified closure digests are scheduled for deployment

- GIVEN a replayed fleet-intent derivation where 3 of 4 hosts produce identical BLAKE3 closure digests to trunk
- WHEN generating the rollout plan
- THEN only the 1 changed host is scheduled for deployment and the 3 unchanged hosts record `early_cutoff_noop`
