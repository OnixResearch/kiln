## Why

Kiln's existing Nix adapter (`adapt-nix-store-facts`) validates exact derivations and exports static cache metadata, but cannot yet stream large flake evaluations (50k+ outputs) via `nix-eval-jobs` or start ready realizations before evaluation completes. Absorbing Mic92/nixbot's build-plane scale into Kiln requires an order-independent, fail-closed streaming discovery pipeline where each evaluated attribute is a row in a CI run rather than a Fleet work item or Herdr session.

## What Changes

- Add `kiln-core` pure `no_std + alloc` streaming discovery reducer producing a sealed `SealedDiscovery` witness and order-independent BLAKE3 canonical manifest.
- Pin and invoke `nix-eval-jobs` in `kiln-adapter-nix` against an immutable source, lock inputs, and reviewed evaluation profile, streaming bounded attribute success and evaluation-error records.
- Deduplicate realization by admitted `(drv_path, output_name)` while preserving all attribute path aliases and validated input dependency edges.
- Dispatch ready derivations as soon as their admitted input edges clear without waiting for full flake evaluation to finish.
- Fail closed on evaluator crash/EOF, truncated streams, missing dependencies, or conflicting duplicate records—none may produce `SealedDiscovery` or green gates.

## Impact

Crates: `crates/kiln-core`, `crates/kiln-build-graph`, `crates/kiln-adapter-nix`, `crates/kiln-fleet`. Zero provider/I/O imports in `kiln-core`; Vein & Octet clean.
