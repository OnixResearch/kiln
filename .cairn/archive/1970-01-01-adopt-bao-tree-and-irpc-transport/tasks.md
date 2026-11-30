## Phase 1: Workspace Dependency & Feature-Gate Wiring

- [x] [serial] Add `bao-tree = "=0.17.0"` (`features = ["tokio_fsm", "validate", "serde"]`) and `irpc = { version = "=1.0.0", default-features = false, features = ["rpc", "iroh", "stream", "derive"] }` to `[workspace.dependencies]` in `Cargo.toml`, and add optional `iroh-blobs = { version = "=0.105.0", default-features = false, optional = true }` behind `iroh-blobs-pilot` in `crates/kiln-nix-store/Cargo.toml`. r[kiln.n0.bao_irpc.bao_nar] r[kiln.n0.bao_irpc.irpc_transport] r[kiln.n0.bao_irpc.blobs_pilot]

## Phase 2: `bao-tree` Verified Chunk Streaming (NARs & VM Checkpoints)

- [x] [parallel] Implement `bao-tree` outboard generation, range-resumable chunk streaming, and fail-closed verification in `crates/kiln-nix-store` for Nix NAR transfers with positive and corrupted-chunk negative tests. r[kiln.n0.bao_irpc.bao_nar] r[kiln.n0.bao_irpc.bao_nar.corrupt_chunk]
- [x] [parallel] Implement `bao-tree` verified chunk streaming and resumable checkpoint transfer in `crates/kiln-fleet/src/guest_move.rs` preserving symlink refusal, path containment, `MAX_CHECKPOINT_BYTES`, and `GuestCheckpointReceipt` digest checks. r[kiln.n0.bao_irpc.bao_checkpoint] r[kiln.n0.bao_irpc.bao_checkpoint.tampered]

## Phase 3: `irpc 1.0` Transport & `iroh-blobs` Pilot

- [x] [serial] Migrate `crates/kiln-adapter-iroh` and `crates/kiln-hosted` exchange framing onto `irpc 1.0` typed QUIC RPC + bidirectional streaming wrapped by `Profile` admission and frame limits, plus zero-network in-process test channels. r[kiln.n0.bao_irpc.irpc_transport] r[kiln.n0.bao_irpc.irpc_transport.in_process]
- [x] [parallel] Implement the opt-in `iroh-blobs-pilot` NAR transfer adapter in `crates/kiln-nix-store` behind `--features iroh-blobs-pilot` and verify default builds exclude `iroh-blobs` and `redb 4.x`. r[kiln.n0.bao_irpc.blobs_pilot] r[kiln.n0.bao_irpc.blobs_pilot.opt_in]

## Phase 4: Verification

- [x] [serial] Verify `cargo check -p onix-kiln-core --no-default-features` passes untouched and run full positive/negative test suites for `kiln-nix-store`, `kiln-fleet`, `kiln-adapter-iroh`, and `kiln-hosted` (both default and `--features iroh-blobs-pilot`). r[kiln.n0.bao_irpc.core_isolation]
