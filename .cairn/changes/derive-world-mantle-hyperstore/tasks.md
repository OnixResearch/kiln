## Phase 1: Ed25519 Quorum Promotion & Adversarial `perturb-check` Gate

- [ ] [serial] Enforce N-of-M Ed25519 builder quorum receipts (`mantle-rust-cache-quorum`, `QUORUM_STATUS=ATTESTED`) in `kiln-ci-core` / `kiln-adapter-mantle` promotion gates with `repro_diff.rs` divergence diagnostics. r[derive.w7.quorum_promotion]
- [ ] [parallel] Gate `.cairn/floating-tips.ncl` admission on Mantle's adversarial `perturb-check` oracle and fail-closed DWARF5 entropy gate. r[derive.w7.perturb_gate]

## Phase 2: `.rmeta` ABI Cutoff, 5-Format Canonicalizer, FastCDC QUIC Mesh & `#![no_std]` Trust Kernel

- [ ] [parallel] Wire `.rmeta` ABI early cutoff (`early_cutoff.rs`) and 5-format `#![no_std]` canonicalization into Kiln's Derivation Replay Train across `x86_64-linux` and `aarch64-linux` (`britton-mac-pro`). r[derive.w7.abi_and_canon]
- [ ] [parallel] Switch fleet commit-tree sync to Ed25519 QUIC FastCDC + Bao (`ALPN /onix/mantle-delta/1`, `--basis-from-store`) and route multi-commit Nickel evaluation through persistent `eval-daemon` + `CatalogLock`. r[derive.w7.fastcdc_eval_daemon]
- [ ] [serial] Consume the `#![no_std]` `mantle-store-contract` trust kernel as both a Noble `.npkg` and a SpaceWasm / Lattice WASM Operation Pack, then pass `workflows/derive-world-wave7-mantle-hyperstore.ncl` and `workflows/derive-world-master.ncl`. r[derive.w7.nostd_kernel]
