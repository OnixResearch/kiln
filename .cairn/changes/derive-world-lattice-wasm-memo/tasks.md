## Phase 1: WASM Operation-Pack Commit Integration

- [x] [serial] Wire `mantle.vcs.wasm-pack-recipe.v1` execution into `kiln-adapter-lattice` and `kiln-adapter-mantle` and verify byte-identical `x86_64`/`aarch64` replay (`aspen3` vs `britton-mac-pro`). r[derive.w4.wasm_commits]
- [x] [parallel] Package `onix_egglog` rewrite execution and Pijul residual application as locked import-free WASM Operation Packs (`b3:<64 hex>`). r[derive.w4.wasm_egglog_pijul]

## Phase 2: Iroh-CAS Memoizer & Immutable Ready-Frontier Dispatch

- [x] [parallel] Connect Lattice's `Memoizer` + output-hash early cutoff to Kiln's 5-host Iroh CAS mesh (`/etc/kiln/mantle-cas-peers.json`). r[derive.w4.iroh_memo_cutoff]
- [x] [serial] Enable `ImmutableTreeSnapshot(tree_id)` conflict-free ready-frontier scheduling in `kiln-adapter-lattice` and pass `workflows/derive-world-wave4-lattice-fabric.ncl`. r[derive.w4.barrier_free_frontier] (Verified: `ImmutableTreeSnapshot`, `ReadyFrontierDispatcher`, `next_ready_frontier`, `next_ready_frontier_with_memo` + Kahn cycle rejection, same-branch mutator serialization, and Iroh-CAS memo early-cutoff tests in `crates/kiln-adapter-lattice/src/wave4_fabric.rs`, `nickel typecheck` PASS on `workflows/derive-world-wave4-lattice-fabric.ncl`.)
