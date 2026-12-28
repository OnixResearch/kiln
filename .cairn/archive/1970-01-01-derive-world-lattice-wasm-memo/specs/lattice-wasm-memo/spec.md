# Kiln Wave 4A: WASM Operation-Pack Commits & Iroh-CAS Memoized Frontier Specification Delta

## Purpose

Replace shell-script commit recipes and coarse wave barriers with import-free WASM Operation Packs, fleet-wide Iroh-CAS DAG memoization with early cutoff, and immutable `tree_id` ready-frontier dispatch.

## ADDED Requirements

### Requirement: Deterministic recipes execute as locked WASM Operation Packs across architectures

r[derive.w4.wasm_commits] `kiln-adapter-lattice` MUST execute locked `lattice:operation-pack/operation@1.0.0` WASM commits (`b3:<64 hex>`) with zero host imports and identical BLAKE3 `tree_id` outputs across `x86_64-linux` and `aarch64-linux`.

### Requirement: Egglog rewrites and Pijul residuals package as import-free WASM Operation Packs

r[derive.w4.wasm_egglog_pijul] `onix_egglog` rewrite execution and Pijul residual application MUST execute as locked import-free `b3:<64 hex>` WASM Operation Packs with deterministic cross-architecture replay parity.

### Requirement: Fleet-wide Iroh-CAS Memoizer applies early cutoff and barrier-free ready-frontier dispatch

r[derive.w4.iroh_memo_cutoff] Lattice DAG runs dispatched by Kiln MUST share BLAKE3 node memoization over `/etc/kiln/mantle-cas-peers.json` and skip downstream nodes whenever an upstream output hash converges.

r[derive.w4.barrier_free_frontier] Nodes reading immutable `mantle-vcs` `tree_id`s MUST schedule via `ImmutableTreeSnapshot(tree_id)` aliases so ready children launch immediately without waiting for unrelated wave siblings.

#### Scenario: Convergent upstream hash skips downstream recomputation

- GIVEN two Lattice DAG runs sharing `/etc/kiln/mantle-cas-peers.json`
- WHEN an upstream node produces an identical BLAKE3 output hash
- THEN downstream consumers hit memoized early cutoff and skip redundant execution
