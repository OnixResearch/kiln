## Why

Kiln currently hashes Nix NAR closures (`crates/kiln-nix-store/src/nar.rs`) and Cloud-Hypervisor VM checkpoint snapshot directories (`crates/kiln-fleet/src/guest_move.rs`) as whole-payload or whole-directory BLAKE3 passes after or during transfer, lacking incremental chunk-level Merkle verification, range resume, and outboard proof verification. Meanwhile, `crates/kiln-adapter-iroh` and `crates/kiln-hosted` hand-roll length-prefixed JSON framing over single QUIC bidirectional streams, requiring manual framing boilerplate and offering no zero-network in-process RPC test channels.

## What Changes

- Adopt `bao-tree 0.17.0` (`MIT OR Apache-2.0`) for incremental BLAKE3 Merkle-tree verified chunk streaming, range requests, and outboard generation/verification in:
  - `crates/kiln-nix-store` for Nix NAR transfer and incremental store object verification.
  - `crates/kiln-fleet/src/guest_move.rs` for Cloud-Hypervisor VM checkpoint (`GuestCheckpointReceipt`) chunked streaming and resumable transfer verification.
- Adopt `irpc 1.0.0` (`Apache-2.0/MIT`, with `iroh`, `rpc`, `stream`, `derive` features — superseding `irpc-iroh`) in `crates/kiln-adapter-iroh` and `crates/kiln-hosted` for typed QUIC RPC (`postcard`), bidirectional streaming, and zero-network in-process test channels wrapped inside Kiln `Profile` frame-size and peer-admission bounds. Keep `n0-schema 0.2.0` optional/deferred until post-0.2 stabilization.
- Add an opt-in, off-by-default Cargo feature pilot (`iroh-blobs-pilot`) in `crates/kiln-nix-store` wiring `iroh-blobs 0.105.0` (noting upstream's pre-production warning and `fs-store` -> `redb 4.1` dependency) without altering default workspace builds.

## Impact

- **Crates**: `Cargo.toml`, `crates/kiln-nix-store`, `crates/kiln-fleet` (`guest_move.rs`), `crates/kiln-adapter-iroh`, and `crates/kiln-hosted`.
- **Core/Shell boundary**: `onix-kiln-core` (`#![no_std]` + `alloc`) remains completely untouched; `ContentId` and `GuestMoveState` pure transitions stay in `kiln-core`, while `bao-tree`, `irpc`, and `iroh-blobs` live solely in imperative shells.
- **Compatibility**: `bao-tree 0.17.0` and `irpc 1.0.0` align cleanly with `iroh 1.5.0`, `blake3 1.8.5`, `postcard 1.1.3`, `noq 1.5.0`, and `tokio 1.53.3`. `iroh-blobs 0.105.0` stays feature-gated because its `fs-store` feature introduces `redb 4.1.0` alongside Kiln's existing `redb 2.6.4`.
- **Testing**: Positive and negative tests for `bao-tree` corrupted-chunk rejection mid-stream, outboard digest mismatch rejection, range resume equivalence, `irpc` in-process + QUIC loopback bounded RPCs, and feature-gated `iroh-blobs-pilot` build/transfer verification.
