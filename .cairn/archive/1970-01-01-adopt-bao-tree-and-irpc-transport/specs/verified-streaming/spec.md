# Bao-Tree Verified Streaming & IRPC Transport Specification Delta

## Purpose

Adopt `bao-tree 0.17` for incremental BLAKE3 chunk-verified NAR and Cloud-Hypervisor VM checkpoint streaming, migrate `kiln-adapter-iroh` and `kiln-hosted` onto `irpc 1.0` typed QUIC RPCs with in-process test channels, and pilot `iroh-blobs` behind an opt-in Cargo feature in `kiln-nix-store`.

## ADDED Requirements

### Requirement: Nix NARs and VM checkpoints stream with incremental bao-tree BLAKE3 verification

r[kiln.n0.bao_irpc.bao_nar] `kiln-nix-store` MUST support `bao-tree 0.17` BLAKE3 outboard generation and verified chunk/range streaming for Nix NAR payloads bounded by `MAX_NAR_TRANSFER_BYTES`, rejecting any unverified or corrupted chunk before store publication.

#### Scenario: Corrupted NAR chunk fails closed mid-stream before publication

r[kiln.n0.bao_irpc.bao_nar.corrupt_chunk]
- GIVEN a NAR payload and its verified `bao-tree` BLAKE3 root digest and outboard
- WHEN a single byte in an intermediate chunk is flipped during streaming
- THEN the receiver rejects the corrupted chunk immediately with a verification diagnostic without writing or committing the store object

r[kiln.n0.bao_irpc.bao_checkpoint] `kiln-fleet/src/guest_move.rs` MUST verify Cloud-Hypervisor VM checkpoint transfers incrementally using `bao-tree` chunk verification and resumable range offsets while preserving path containment, symlink refusal, and `GuestCheckpointReceipt` digest equivalence.

#### Scenario: Tampered VM checkpoint slice is rejected prior to guest restore

r[kiln.n0.bao_irpc.bao_checkpoint.tampered]
- GIVEN a Cloud-Hypervisor checkpoint stream bound to a `GuestCheckpointReceipt` BLAKE3 root
- WHEN a resumed checkpoint chunk fails `bao-tree` Merkle proof validation
- THEN `transfer_checkpoint` fails closed with an integrity error and leaves target VM restore state unapplied

### Requirement: Iroh shells use irpc typed RPCs with Profile bounds and in-process testability

r[kiln.n0.bao_irpc.irpc_transport] `kiln-adapter-iroh` and `kiln-hosted` MUST dispatch typed QUIC RPC and bidirectional stream exchanges over `irpc 1.0` (`iroh` + `postcard`) while preserving `Profile::admit_peer`, `Profile::admit_request`, and `maximum_frame_bytes` admission checks.

#### Scenario: Zero-network in-process irpc channel exercises handler parity

r[kiln.n0.bao_irpc.irpc_transport.in_process]
- GIVEN an `irpc` service handler wrapped with Kiln `Profile` admission rules
- WHEN tests invoke request/response and bidirectional streaming methods over an in-process `irpc` channel without binding UDP sockets
- THEN valid requests succeed with deterministic `postcard` roundtrips and oversized frames fail closed with `Error::FrameTooLarge`

### Requirement: iroh-blobs pilot remains strictly opt-in behind a Cargo feature gate

r[kiln.n0.bao_irpc.blobs_pilot] `kiln-nix-store` MAY expose an experimental `iroh-blobs 0.105` NAR transfer pilot ONLY behind an off-by-default Cargo feature (`iroh-blobs-pilot`) without pulling `iroh-blobs` or `redb 4.x` into default workspace builds.

#### Scenario: Default workspace build excludes iroh-blobs pilot dependencies

r[kiln.n0.bao_irpc.blobs_pilot.opt_in]
- GIVEN default Cargo features on `kiln-nix-store`
- WHEN the workspace dependency tree is inspected
- THEN `iroh-blobs` is absent from default builds while `--features iroh-blobs-pilot` enables the pilot module cleanly

### Requirement: Pure core crates remain untouched by streaming and RPC dependencies

r[kiln.n0.bao_irpc.core_isolation] `onix-kiln-core` MUST NOT import `bao-tree`, `irpc`, `iroh-blobs`, `tokio`, or filesystem/socket I/O types as part of verified streaming or RPC adoption.
