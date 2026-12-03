## Implementation Tasks

- [ ] [serial] Model `BuildProfile`, `LogicalStoreEndpoint`, `CacheReadPolicy`, and `RealizationProvenance` in `kiln-core` and `kiln-adapter-nix`. r[kiln.ci.realize.store_boundary]
- [ ] [parallel] Implement daemon realization + closure transfer + substituter observation in `kiln-adapter-nix`, separating cache read verification from signing/upload ports. r[kiln.ci.realize.store_boundary]
- [ ] [serial] Add positive and negative conformance tests proving cold remote builds, warm cache substitutions, and fail-closed unavailable-arch behavior across `x86_64-linux`, `aarch64-linux`, and Darwin. r[kiln.ci.realize.multiarch]
