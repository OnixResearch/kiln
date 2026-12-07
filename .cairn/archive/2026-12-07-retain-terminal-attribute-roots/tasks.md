## Implementation Tasks

- [x] [serial] Implement pure `RetentionKey`, `RetentionSlot::{LastGreen, LastFailed}`, generation CAS transition rules, and `RetainedArtifactSet` in `crates/kiln-core`. r[kiln.ci.roots.cas_order]
- [x] [parallel] Implement store-local root install/verify/release and restart reconciliation in `crates/kiln-adapter-nix` and `crates/kiln-fleet` (store-local `GcRootStorePort`/`FsGcRootStore`/`SqliteRetentionPointerStore`/`GcRootManager` shell in `crates/kiln-implementer/src/gc_roots.rs`). r[kiln.ci.roots.gc_crash_safe]
- [x] [serial] Add positive/negative tests covering out-of-order finishes, failed realizations with no output path, GC during swap, and post-crash reconciliation. r[kiln.ci.roots.cas_order] r[kiln.ci.roots.gc_crash_safe]
