## Why

Fleet configuration changes across `onixcomputer/OnixOS` and `onixcomputer/onix-core` are frequently intent-shaped: "harden all systemd services", "enable kache on every x86_64 builder", "add the Harmonia substituter to every DGX Spark", or "bump `kiln-fleet` across all enrolled hosts." When encoded as static file diffs, any concurrently added host (`aspen4`, `spark-*`) silently escapes the change during merge, creating configuration drift across the fleet.

With Wave 0 (`derive-world-mantle-vcs-core`), fleet-wide policy mutations can be authored as **typed Nickel record-transform derivations** that re-execute over the full live host inventory whenever rebased, emitting Mantle pre-deploy verification receipts before `onix-deploy` ever touches SSH.

## What Changes

- Define a typed Nickel fleet-intent transform contract (`onixos.intent-recipe.v1`) in `onixcomputer/OnixOS` (`onixos`) and `kiln-onixos-pilot` / `kiln-onixos-worker` matching hosts by typed selectors (arch, tags, role, backend).
- Record fleet-wide changes in `onix-core` as `hermetic_recipe` derivations that evaluate the Nickel record transform against the repository's live host inventory inside Mantle's sandbox.
- Automatically re-apply intent recipes on rebase when new hosts join `main`, producing per-host BLAKE3 closure digests and early-cutoff skips for hosts whose materialized system closure did not change.
- Gate `onix-deploy` rollout plans on matching `mantle-vcs` derivation receipts while preserving single-trunk deploy and automatic `$PREV_GEN` rollback invariants.

## Impact

- **Repos**: `onixcomputer/OnixOS` (intent-recipe CLI/evaluator), `onixcomputer/onix-core` (fleet inventory transforms), `OnixResearch/kiln` (`kiln-onixos-pilot`, `kiln-onixos-worker`).
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave1-platform.ncl` (sandbox dry-run; never runs live `switch-to-configuration`).
