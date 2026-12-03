## Why

Before replacing `buildbot/nix-build` on `onix-core` and OnixResearch repos, Kiln must prove semantic parity against live Buildbot/nixbot runs on identical immutable revisions without risking production effects or shared binary cache writes.

## What Changes

- Inventory active Buildbot builders, schedules, required context names (`buildbot/nix-build`), cache writers, GC roots, deploy effects, credentials, consumers, and rollback owner.
- Run Kiln in shadow mode against the exact same immutable revisions using isolated status context names and an isolated GC-root namespace (Buildbot remains authoritative; Kiln performs zero production effects or shared cache writes).
- Compare selected attributes, failures/skips, dependency outcomes, retained roots, and aggregate gate decisions—not raw log text or finish order.
- Exercise coordinator restart, GC during swap, forge rate limiting, and rollback drill before granting cutover readiness.

## Impact

Shadow qualification harness, parity comparison report, and zero-production-impact runbook across `onix-core` and representative OnixResearch repos.
