# Kiln Wave 7: Mantle Hyper-Store Integration Specification Delta

## Purpose

Fuse Mantle's multi-builder Ed25519 quorum receipts, adversarial `perturb-check` + DWARF5 entropy gates, `.rmeta` ABI early cutoff, 5-format `#![no_std]` canonicalizers, Ed25519 QUIC FastCDC/Bao sync, persistent Nickel `eval-daemon`, and `#![no_std]` Noble/SpaceWasm trust kernel into Kiln's fleet control plane.

## ADDED Requirements

### Requirement: Kiln enforces N-of-M Ed25519 builder quorum and adversarial recipe hermeticity

r[derive.w7.quorum_promotion] Critical trunk promotions MUST require `QUORUM_STATUS=ATTESTED` from N-of-M independent Ed25519 builders (`quorum.rs`) and fail closed with `repro_diff.rs` output on any mismatch.

r[derive.w7.perturb_gate] Floating-tip recipe updates MUST pass Mantle's adversarial `perturb-check` oracle and fail-closed DWARF5 entropy gate before admission.

### Requirement: Replay Train leverages `.rmeta` ABI early cutoff, 5-format canonicalization, FastCDC QUIC sync, and warm `eval-daemon`

r[derive.w7.abi_and_canon] Private-body Rust rebases MUST reuse downstream crates via verified `.rmeta` ABI `LocalHit` (`early_cutoff.rs`), and binary/archive commits MUST normalize identically across `x86_64-linux`, `aarch64-linux`, and macOS via Mantle's 5-format `#![no_std]` canonicalizer.

r[derive.w7.fastcdc_eval_daemon] Fleet peers MUST sync commit trees over Ed25519 QUIC FastCDC + Bao (`ALPN /onix/mantle-delta/1`, `--basis-from-store`) and evaluate multi-commit Nickel graphs via persistent `eval-daemon` + `IncrementalEvalCache` + `CatalogLock`.

### Requirement: Verification runs on the proof-carrying `#![no_std]` Mantle trust kernel

r[derive.w7.nostd_kernel] Kiln and Lattice MUST consume the `#![no_std]` `mantle-store-contract` + `crunch-delta-core` + `crunch-rust-cache-core` trust kernel packaged as both a Noble `.npkg` and a `spacewasm-molten-abi-bundle` / Lattice WASM Operation Pack.

#### Scenario: Hyperstore verification consumes the pinned no_std trust kernel

- GIVEN a fleet verification run consuming commit trees over FastCDC + Bao
- WHEN Kiln evaluates the Mantle trust kernel package
- THEN verification executes exclusively against the pinned `#![no_std]` bundle and rejects unpinned ambient inputs
