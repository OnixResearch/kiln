## Implementation Tasks

- [x] [serial] Define unchecked wire DTOs, bounded `DiscoveryReducer`, canonical BLAKE3 manifest, and sealed `SealedDiscovery` witness in `crates/kiln-core` (`no_std + alloc`). r[kiln.ci.discovery.sealed] r[kiln.ci.discovery.canonical]
- [x] [parallel] Implement pinned `nix-eval-jobs` streaming runner in `crates/kiln-adapter-nix` emitting normalized success and eval-error records with `.drv`/output validation. r[kiln.ci.discovery.sealed]
- [x] [parallel] Wire incremental ready-node emission into `kiln-build-graph` / `kiln-fleet` so ready builds start before discovery completes while deduplicating `(drv_path, output_name)`. r[kiln.ci.discovery.canonical]
- [x] [serial] Add 50k+ shuffled fixture replay test + negative tests (SIGKILL EOF, duplicate conflicting records, missing dep edges, oversized records) recording peak RSS and time-to-first-ready-build. r[kiln.ci.discovery.sealed] r[kiln.ci.discovery.canonical]
