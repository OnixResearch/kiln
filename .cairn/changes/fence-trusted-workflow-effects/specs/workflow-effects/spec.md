# Fence Trusted Workflow Effects Specification Delta

## Purpose

Hercules-CI-style *effects* (adopted by `Mic92/nixbot` and `buildbot-nix`) let CI safely run impure deploys, releases, and artifact publications with named locks and dependency ordering. In Kiln, impure effects must never be modeled as cacheable build outputs and must compose directly with Kiln's fenced claims, approvals, and workload identity—without building a second deploy mutex or relying on `trusted: bool` flags.

## ADDED Requirements

### Requirement: Impure effects require sealed AuthorizedEffect witness and atomic resource leases

r[kiln.ci.effects.witness] Every impure deploy, release, or publish step MUST obtain a sealed `AuthorizedEffect` proving green exact dependencies, trusted ref, policy/approval, scoped workload identity, and atomic named/counting resource leases.

#### Scenario: Fork PR, stale fence, or exhausted counting lock denies effect before external side effect

r[kiln.ci.effects.witness.scenario]
- GIVEN a fork PR, an expired/stale fence, or an exhausted counting permit
- WHEN `authorize_effect` runs
- THEN authorization fails with a typed denial and zero credentials or remote calls are issued

### Requirement: Reserve-before-send with target-enforced fencing and read-back reconciliation

r[kiln.ci.effects.fenced_reconcile] Effect shells MUST reserve operations durably before send, pass fence and operation identity to the target/gateway, and reconcile ambiguous completions via read-back without blind retry.

#### Scenario: Crash after send reconciles via target read-back without duplicate deploy

r[kiln.ci.effects.fenced_reconcile.scenario]
- GIVEN a simulated crash immediately after dispatching an effect to a nonproduction target
- WHEN recovery runs
- THEN Kiln queries target read-back and converges without issuing a conflicting duplicate mutation
