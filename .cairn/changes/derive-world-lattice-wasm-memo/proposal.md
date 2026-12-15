## Why

Even with Waves 0–2 in place, shell-script `hermetic_recipe` commits still pay Linux `bwrap` sandbox startup latency, suffer OS/architecture coupling, and sit behind coarse wave-level synchronization barriers in Kiln workflows. Meanwhile, `OnixResearch/lattice` already implements import-free WASM Operation Packs (`lattice:operation-pack/operation@1.0.0`), BLAKE3 bounded DAG `Memoizer`, and Choregraph-verified ready-frontier scheduling (`frontier/planner.rs`).

## What Changes

- Consume upstream `OnixResearch/lattice/.cairn/changes/derive-world-lattice-fabric` inside `kiln-adapter-lattice`, `kiln-adapter-mantle`, and `kiln-adapter-iroh`:
  1. Lower deterministic AST codemods, `onix_egglog` rewrites, Nickel fleet transforms, and Pijul patchers into **import-free WASM Operation-Pack commits (`b3:<64 hex>`)** runnable identically across `aspen1..3`, `britton-desktop`, and `britton-mac-pro` (`aarch64`).
  2. Back Lattice's `Memoizer` with the 5-host Iroh-only Mantle CAS mesh (`/etc/kiln/mantle-cas-peers.json`) and enable output-hash early cutoff across Lattice DAG runs.
  3. Adopt Lattice's `ImmutableTreeSnapshot(tree_id)` resource-alias profile so `kiln-adapter-lattice` dispatches read/verify/replay nodes barrier-free across the ready frontier.

## Impact

- **Upstream**: `OnixResearch/lattice/.cairn/changes/derive-world-lattice-fabric`.
- **Kiln Crates**: `crates/kiln-adapter-lattice`, `crates/kiln-adapter-mantle`, `crates/kiln-adapter-iroh`, `crates/kiln-adapter-egglog`, `crates/kiln-build-graph`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`, `derive-world-kiln-replay-train`, `derive-world-egglog-commutative-commits`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave4-lattice-fabric.ncl`.
