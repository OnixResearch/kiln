## Kiln Integration of Wave 7 Mantle Hyper-Store

1. **N-of-M Ed25519 Quorum Gate**: `kiln-ci-core` requires co-signed Ed25519 attestations from distinct builders (`britton-desktop`, `aspen1..3`, `britton-mac-pro`) via `quorum.rs` (`QUORUM_STATUS=ATTESTED`) before advancing trunk; any mismatch fails closed with `repro_diff.rs` diagnostics.
2. **Adversarial Recipe Admission & ABI Early Cutoff**: `.cairn/floating-tips.ncl` changes must pass `perturb-check` + DWARF5 entropy gates; private-body Rust rebases reuse downstream builds via `.rmeta` ABI `LocalHit` (`early_cutoff.rs`).
3. **FastCDC/Bao QUIC Mesh + Warm `eval-daemon`**: Fleet hosts sync commit trees over `ALPN /onix/mantle-delta/1` (`--basis-from-store`), evaluate derivation DAGs via persistent `eval-daemon` + `CatalogLock`, and verify receipts using the `#![no_std]` `mantle-store-contract` trust kernel packaged as both Noble `.npkg` and SpaceWasm/Lattice WASM.
