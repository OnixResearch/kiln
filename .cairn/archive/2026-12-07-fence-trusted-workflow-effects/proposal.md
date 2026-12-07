## Why

Hercules-CI-style *effects* (adopted by `Mic92/nixbot` and `buildbot-nix`) let CI safely run impure deploys, releases, and artifact publications with named locks and dependency ordering. In Kiln, impure effects must never be modeled as cacheable build outputs and must compose directly with Kiln's fenced claims, approvals, and workload identity—without building a second deploy mutex or relying on `trusted: bool` flags.

## What Changes

- Extend `kiln-fleet-core` claims to support named resource leases and bounded counting permits (atomic multi-resource acquisition: all-or-nothing), covering both exclusive deploy targets and shared capacity pools.
- Add `authorize_effect(...) -> Result<AuthorizedEffect, EffectDenial>` in `kiln-core` requiring green exact-candidate dependencies, trusted canonical ref + reviewed policy, approval where configured, scoped workload identity, and active fenced lease.
- Reserve every effect operation durably before dispatch, enforce fence + operation identity at the destination (or sole authorized gateway), and reconcile ambiguous outcomes via read-back (blocking unattended retry when read-back/fencing is unavailable).
- Keep effect secrets strictly out of Nix evaluation, step properties, and persisted logs.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-fleet-core`, `crates/kiln-fleet`, `crates/kiln-implementer`. Zero separate lock service; sealed `AuthorizedEffect` witness.
