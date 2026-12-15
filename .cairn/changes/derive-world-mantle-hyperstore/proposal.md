## Why

Across Waves 0–6, Kiln orchestrates purely functional derivations, proof-carrying commits, WASM operation packs, formal Cairn governance, and Vein self-convergence — yet the underlying transport, build-cache cutoff, and single-host replay boundary still leave massive headroom on the table: single-builder compromise isn't defeated by multi-host Ed25519 quorum, floating recipes aren't adversarially attacked by `perturb-check`, private-body Rust edits still trigger downstream recompiles, binary/archive commits risk UUID/timestamp drift, Git packfiles waste bandwidth, and cold Nickel eval limits large commit graphs.

`OnixResearch/mantle` (`ff3e06f3`) ALREADY ships every one of these capabilities as pure `#![no_std]` Rust (`quorum.rs`, `perturb-check`, `repro_diff.rs`, `early_cutoff.rs`, 5-format `canonical_*.rs`, `ALPN /onix/mantle-delta/1` FastCDC+Bao QUIC sync, persistent `eval-daemon`, `mantle-store-contract`, `crunch-spacewasm`). Wiring them into Kiln completes **Wave 7: Adversarially-Proved Quorum-Attested FastCDC/ABI Hyper-Store**.

## What Changes

- Consume upstream `OnixResearch/mantle/.cairn/changes/derive-world-mantle-hyperstore` across `kiln-adapter-mantle`, `kiln-ci-core`, `kiln-adapter-iroh`, `kiln-adapter-lattice`, and `kiln-fleet`:
  1. Require N-of-M Ed25519 builder quorum receipts (`mantle-rust-cache-quorum`) across `britton-desktop`, `aspen1..3`, and `britton-mac-pro` before trunk promotion (`QUORUM_STATUS=ATTESTED`).
  2. Gate new floating-tip recipes on Mantle's adversarial `perturb-check` oracle + DWARF5 entropy leak gate + `repro_diff.rs` diagnostics.
  3. Wire `.rmeta` Rust ABI early cutoff (`early_cutoff.rs`) into Kiln's Derivation Replay Train for zero-compile `LocalHit` on private-body rebases, and apply Mantle's 5-format `#![no_std]` canonicalizer to binary/archive derivations.
  4. Replace Git packfile fleet sync with `mantle store delta sync --basis-from-store` over Ed25519 QUIC (`ALPN /onix/mantle-delta/1`), evaluate multi-commit Nickel graphs via persistent `eval-daemon` + `IncrementalEvalCache`, and run the `#![no_std]` trust kernel as both a Noble `.npkg` and a SpaceWasm / Lattice WASM Operation Pack.

## Impact

- **Upstream**: `OnixResearch/mantle/.cairn/changes/derive-world-mantle-hyperstore`.
- **Kiln Crates & Workflows**: `crates/kiln-adapter-mantle`, `crates/kiln-ci-core`, `crates/kiln-adapter-iroh`, `crates/kiln-adapter-lattice`, `workflows/derive-world-wave7-mantle-hyperstore.ncl`, `workflows/derive-world-master.ncl`.
- **Dependencies**: Depends on `derive-world-mantle-vcs-core`, `derive-world-kiln-replay-train`, `derive-world-noble-proof-commits`, `derive-world-lattice-wasm-memo`, `derive-world-vein-convergence`.
- **Workflow Gate**: Validated by `workflows/derive-world-wave7-mantle-hyperstore.ncl` and `workflows/derive-world-master.ncl`.
