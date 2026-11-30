## Context

`kiln-microvm::bridge::admit_bridge` already binds one migration plan: operation, session, execution, VM, attempt/fence, checkpoint, placements, endpoint keys, protected sockets, protocol generation, precopy, one connection and stream/deadline bounds. `kiln-adapter-iroh::migration` paired it with a Kiln-owned relay-disabled Iroh endpoint, a fixed header and an unframed pump. Nothing calls it: a search of the Kiln workspace crates, runtimes, `flake.nix`, Nix checks and docs on 2026-11-29 found references only in its own file, `docs/migration-bridge.md`, the archived `import-basalt-attenuable-cohort` change and `integrate-retained-mobility` review evidence.

Aspen's direct-stream profile (`molten::fabric_transport::direct`) owns the transport semantics Kiln would otherwise duplicate, and keeps Iroh types on Aspen's side of the boundary.

## Goals and Success Contract

- One admitted plan maps deterministically onto Aspen's profile, protocol, bounds, peer bindings and request on both hosts; a crossed plan fails Aspen's operation-binding exchange or endpoint import before any consumption.
- The operation is consumed exactly once, in `authorize`, before the first protected-socket use. Afterwards every failure is uncertain and never replayed.
- Each protected socket is in a private service-owned directory, and its Unix peer is the exact admitted VMM uid/pid.
- A delivered receipt requires Aspen `clean`/`delivered`, observed transport cleanup and (target) observed listener closure. It never commits placement, resumes the destination or retires the source.
- Positive and negative tests run real Aspen endpoints and real Unix sockets.

## Decisions

### Decision: Replace Kiln's own Iroh migration endpoint

**Choice:** Delete `kiln-adapter-iroh::migration` and carry the bytes only through Aspen's direct-stream profile. Kiln's bounded workflow exchange stays in `kiln-adapter-iroh`.

**Rationale:** Kiln #54 and #55 require the admitted Aspen/Molten stream. Keeping a second, unselected transport would leave two conventions, one of them unqualified, with no caller. Aspen's profile already provides actual-peer binding, the preface, per-frame digest and acknowledgement, cancellation and evidence. Its limits (1 MiB frames, 300 s deadline, per-direction byte bound) are recorded and enforced: a longer plan deadline is refused, not shortened.

### Decision: A standalone runtime with one Molten pin

**Choice:** `runtime/kiln-migration-bridge` is its own Cargo workspace and lock, like the other runtimes. Its `Cargo.toml` holds the only Molten pin for the bridge; Kiln's `kiln-microvm` comes from published Radicle revision `09326e92`, whose `bridge` module equals the workspace copy.

**Rationale:** Moving `runtime/kiln-aspen-host` to Molten `9065a4fa8` does not compile: about 60 native-host, content-store and fabric items it uses were renamed or removed, and its extension protocol is pinned through `kiln-adapter-aspen` at `69afc269`. That port is tracked in `port-aspen-host-to-current-molten`. The root workspace stays free of Molten's closure.

### Decision: Target listens, source dials

**Choice:** The target host runs `direct::Acceptor` and connects to the destination VMM's `receive-migration` socket. The source binds a fresh protected listener before the operation, accepts the source VMM only in `open` after consumption, and dials the published handoff.

**Rationale:** CH's receiver waits first and the sender connects to a Unix socket immediately, so the source socket must exist before `send-migration`. Binding exposes no migration bytes. Existing sockets are never unlinked; each plan names a fresh path.

### Decision: Map Kiln bounds onto Aspen bounds

**Choice:** `max_stream_bytes` becomes Aspen's per-direction byte bound and `deadline_ms` its total deadline; frames are 1 MiB, with one frame slot per byte plus FIN, a 30 s idle bound and a 10 s cleanup bound. Rate pacing is dropped: Aspen's one-unacknowledged-frame window and QUIC flow control bound throughput.

**Rationale:** Aspen's bounds are symmetric and enforced in its pump. Kiln's old aggregate budget and pacing have no hook on the returned `UnixStream`.

### Decision: An explicit qualification reservation

**Choice:** The CLI uses `qualification::OperatorReservation`: an operator expectation file, a create-only fsynced consumption marker, a `revoked` file and a check that the VMM pid still runs the admitted executable. Its records carry non-claims.

**Rationale:** The byte-stream qualification needs single use, revocation and peer binding, but no placement authority exists yet (Aspen `fence-guest-placement-ownership`). It is a real ledger, labelled as such, not a substitute authority.

### Decision: Qualified cohort

**Choice:** Iroh 1.1.0 with `iroh-base`/`iroh-relay` 1.1.0 and `noq`/`noq-proto`/`noq-udp` 1.2.0 (pinned with `cargo update --precise`, the same cohort as Aspen `7d1cbbb9f` and `runtime/kiln-aspen-host`), Molten `7d1cbbb9f08895742bd7b82598a4148010e99913`, CH v54.0.0 from the Kiln flake's nixpkgs, `kiln-microvm` at `09326e92`. Kiln's root lock keeps 1.5.0 for the workflow adapter.

The two-host run is **aspen1 (source, 192.168.1.239) → aspen3 (target, 192.168.1.132)** on UDP 47923, the port onix-core declares for Aspen's direct streams on both hosts.

- Both hosts are AMD Ryzen AI MAX+ 395 (family 26, model 112, stepping 0) with microcode `0xb700037` and identical `/proc/cpuinfo` flags.
- Their kernels differ: aspen1 runs 7.3.0, aspen3 runs 6.18.60. KVM's supported CPUID set may differ with the kernel, so the run records each host's CPUID digest. The destination's restore state is an observation, not a homogeneous-restore claim.
- This replaces decision 5's britton-desktop → aspen3 pair, which is not run. It was a heterogeneous Zen 5 pair that could only qualify the byte stream.

The Molten pin moved from `6bda6255` to `7d1cbbb9f` before the run: `git diff 6bda6255 7d1cbbb9f -- src/fabric_transport` is not empty (`cross_process/iroh/parts/shell/p000,p001,p004` and tests), so a run at `6bda6255` would not cover the Aspen revision under qualification. The lock change is the Molten source revision only.

**Rationale:** Kiln binds a gate result to one exact candidate, so the pair, port and pin are recorded before the run. A same-model, same-microcode pair is the closest available to a homogeneous restore, and the declared port needs no ad hoc host firewall change.

## Risks / Trade-offs

- The hosts share CPU model and microcode but run different kernels (7.3.0, 6.18.60). The run qualifies the byte stream; a destination restore result is recorded, not claimed.
- Per-frame acknowledgement limits throughput to roughly one frame per round trip; a 768 MiB guest fits the 300 s deadline on a LAN.
- A lost final CH acknowledgement remains Kiln #55 / CH #9208 territory; the runbook pauses the source so the destination is never resumed.
- Aspen's NOQ endpoint-wide unauthenticated handshake bounds are not configurable; no pre-TLS DoS claim.

## Verification Strategy

`cargo test --locked`, Clippy `-D warnings` and fmt in the new runtime; the Kiln workspace migration rails; `checks.x86_64-linux.kiln-migration-bridge-package` and `-octet-deny-all`; Cairn gates. The two-host CH v54 run follows `docs/migration-bridge.md` and is executed by the operator.
