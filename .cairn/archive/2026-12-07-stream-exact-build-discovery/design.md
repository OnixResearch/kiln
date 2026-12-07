## Context

Kiln replaces Buildbot's responsibilities without copying its Python master: `kiln-core` admits normalized discovery records and decides readiness/gate reduction; `kiln-adapter-nix` runs pinned `nix-eval-jobs` and validates `.drv` + output names.

## Decisions

- **Sealed Witness (`SealedDiscovery`)**: Only `kiln-core` can construct `SealedDiscovery` after receiving an explicit terminal completion marker with zero unresolved edges or conflicts. Wire DTOs deserialize into unchecked structs and must pass admission.
- **Order-Independent Canonical Manifest**: Sort admitted records by `(attr_path, system, output_name)` before computing the BLAKE3 manifest digest; exclude live progress counters from identity.
- **Attribute Alias Preservation**: Map many `(attr_path, system)` aliases onto one deduplicated `(drv_path, output_name)` realization key so 50k+ alias-heavy flakes realize each derivation once.
- **Bounded Streaming**: Enforce explicit upper bounds on record count, path depth, and error payload bytes.
