## Incremental Verified BLAKE3 Streaming (`bao-tree 0.17`)

- **Canonical Content Identity**: Kiln retains BLAKE3 (`ContentId::from_blake3_hex`) as its canonical content identity. `bao-tree 0.17.0` operates on BLAKE3 1 KiB leaf chunks (`BlockSize`) and pre-order/post-order outboards without changing `ContentId` semantics in `onix-kiln-core`.
- **NAR Streaming (`crates/kiln-nix-store`)**:
  - Add bounded outboard generation and verified chunk range readers/writers alongside `write_nar` / `observe_path`, capped by `MAX_NAR_TRANSFER_BYTES` and `MAX_BAO_OUTBOARD_BYTES`.
  - Any chunk hash mismatch or truncated outboard aborts the stream immediately with `Diagnostic` before committing a store object or cache product.
- **Cloud-Hypervisor VM Checkpoints (`crates/kiln-fleet/src/guest_move.rs`)**:
  - Extend `GuestMoveProvider` checkpoint transfer paths with `bao-tree` verified chunk streaming and resumable range offsets for large VM memory/disk files while preserving `CHECKPOINT_DIGEST_DOMAIN`, `MAX_CHECKPOINT_BYTES`, symlink refusal, and path containment checks.
  - Only after all chunks and the root BLAKE3 digest verify against the `GuestCheckpointReceipt` does the target host admit the restored checkpoint.

## Typed QUIC RPC & In-Process Channels (`irpc 1.0`)

- **Protocol Upgrade (`kiln-adapter-iroh`, `kiln-hosted`)**:
  - Adopt `irpc = { version = "1.0.0", default-features = false, features = ["rpc", "iroh", "stream", "derive"] }` (and `varint-util` where needed; `noq_endpoint_setup` kept off so `rcgen` is not pulled unnecessarily and Kiln's `iroh::Endpoint` + `Profile` owns TLS/admission).
  - Replace hand-rolled length-prefixed JSON framing over single bi-streams with typed `irpc` service protocols supporting request/response and bidirectional streams over `postcard`, running over the `iroh::protocol::Router` ALPNs introduced in Phase 1.
  - Enforce `Profile::admit_peer`, `Profile::admit_request`, and `maximum_frame_bytes` at the boundary around `irpc` dispatch so untrusted peers or oversized messages fail closed before handler execution.
- **Zero-Network In-Process Channels**:
  - Expose `irpc`'s in-process channel (`irpc::channel::mpsc` / local client) in `kiln-adapter-iroh` and `kiln-hosted` test harnesses so protocol handlers, cancellation, and bidirectional streaming can be tested deterministically without binding UDP sockets.
- **`n0-schema` Deferral**:
  - `n0-schema 0.2.0` requires `blake3 ^1.8.7` and `serde ^1.0.229` and remains pre-1.0 (`0.2.0`). Keep `n0-schema` optional/deferred until wire schemas require automated 32-byte BLAKE3 schema negotiation.

## Opt-In `iroh-blobs` Pilot (`crates/kiln-nix-store`)

- Upstream `iroh-blobs 0.105.0` documents that its `1.x`/`irpc` rewrite is not yet production-ready and its default `fs-store` feature depends on `redb ^4.1.0` (while `Cargo.lock` currently pins `redb 2.6.4` for `verified-logic`).
- Gate `iroh-blobs` in `crates/kiln-nix-store/Cargo.toml` behind an explicit off-by-default Cargo feature (`iroh-blobs-pilot = ["dep:iroh-blobs"]`) using `default-features = false` (`metrics` / `rpc` only as needed, avoiding `redb 4.1` in default workspace builds) to evaluate `HashSeq` NAR bundle transfers over `iroh` without risking default build or storage regressions.
