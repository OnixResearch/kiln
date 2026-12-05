# Co-Evolution Specification: The Onix Triad (Kiln + Mantle + OnixOS)

This specification defines the three-phase engineering roadmap for co-evolving
**Kiln** (deterministic control plane, claim authority, and exact-revision CI),
**Mantle** (hermetic content-addressed builder and `/mantle/store` CAS), and
**OnixOS** (declarative immutable service & worker OS) toward a zero-Nix,
self-hosting AI Software Factory.

## Architectural Boundary & Invariants

```mermaid
flowchart LR
  subgraph Control["Kiln (Control Plane)"]
    FENCE["Claim Authority & Monotonic Fences"]
    DAG["Lattice Ship DAG (workflows/kiln-ship-mantle.ncl)"]
    REPRO["Dual-Host Repro & Causal-Diff Oracle"]
  end

  subgraph Build["Mantle (Hermetic Builder & CAS)"]
    PLAN["Typed Nickel Build Plans (*.ncl)"]
    STORE["/mantle/store (BLAKE3-addressed)"]
    CAS["Tailscale HTTP CAS (:7780, 100.64.0.0/10)"]
  end

  subgraph Runtime["OnixOS (Immutable Service & Worker Host)"]
    PILOT["kiln-onixos-pilot / kiln-onixos-worker"]
    BUNDLE["Atomic Service Bundle Store<br/>(generations/ + current.next -> current)"]
    CC["ChaosControl KVM VMM (--vcpus 1)"]
  end

  DAG --> PLAN
  PLAN --> STORE
  STORE <--> CAS
  REPRO --> STORE
  FENCE --> PILOT
  CAS --> PILOT
  PILOT --> BUNDLE
  CC --> BUNDLE
  CC --> FENCE
```

Every phase preserves four non-negotiable invariants enforced by compile-time
types and ChaosControl (`verification/chaoscontrol`):

1. **Atomic Service Generation Swaps**: Active service bundles resolve through
   `current -> generations/<id>`. Staging occurs in `staging/<id>`, fsynced into
   immutable `generations/<id>`, linked at `current.next`, and promoted via
   atomic `rename(current.next, current)`. Any `SIGKILL` or power cut leaves
   `current` pointing strictly to a complete, fsynced, BLAKE3-verified old or
   new generation — never dangling or half-written.
2. **Fail-Closed Tailscale CAS Integrity**: Every artifact fetched over
   Tailscale HTTP CAS (`:7780`) is verified against its expected `b3:<64-hex>`
   BLAKE3 digest before staging. A single-bit flip rejects fail-closed with zero
   store mutation.
3. **Monotonic Kiln Claim Fence Promotion Guards**: Bundle promotion requires an
   unexpired, non-superseded Kiln claim fence matching both the active holder
   and target unit. Expired, superseded, or mismatched fences abort before any
   filesystem write.
4. **Tailscale-Only CAS Listener Isolation**: Fleet CAS peer listeners bind
   strictly to Tailscale CGNAT IPv4 (`100.64.0.0/10`) or Tailscale ULA IPv6
   (`fd7a:115c:a1e0::/48`) on a non-zero port (`7780` default). Wildcard
   (`0.0.0.0`, `::`), loopback (`127.0.0.1`, `::1`), RFC1918 LAN, and public
   IPs (`8.8.8.8`) are rejected at startup.

---

## Phase 3A: Nix-Free Service Ship + Tailscale HTTP CAS + Atomic Bundles

**Goal**: Ship Kiln and OnixOS services across `britton-desktop`
(`100.100.103.95`) and `aspen3` (`100.108.13.4`) without invoking `nix` on the
hot ship path, while retaining NixOS only as the outer host boot substrate.

### Concrete Components
- **Orchestration (`workflows/kiln-ship-mantle.ncl`)**: Typed 8-node Lattice
  Nickel DAG chaining:
  - Node 0: Affected-slice & workspace health (`kiln doctor --json`)
  - Nodes 1–4 (parallel): Mantle unit build & cache-hit check, dual-host
    reproducibility & causal-diff (`kiln-adapter-mantle`), atomic service bundle
    & fence tests (`kiln-onixos-pilot`, `kiln-onixos-worker`,
    `kiln-workspace-branchfs`), and Cockpit mobile/desktop visual gate self-test
    (`tools/check-cockpit-mobile.py --self-test --json`)
  - Node 5: `Merge(collect)` across all 4 verification arms
  - Node 6–7: Dry-run / staged `kiln ship` verdict (`SHIP_VERDICT=PASS`) and
    typed `Condition` gate
- **Fleet CAS Sharing (`crunch-rust-cache` + `/etc/kiln/mantle-cas-peers.json`)**:
  - Tailscale-bound HTTP CAS listener on `:7780` serving `/mantle/store`
    artifacts and NAR/BLAKE3 receipts between `britton-desktop` and `aspen3`.
  - Dual-host builds compare BLAKE3 digests; mismatches emit `Equivocation` and
    halt promotion rather than polluting the shared cache.
- **Atomic Bundle Pilot (`kiln-onixos-pilot`, `kiln-onixos-worker`)**:
  - Stages verified Mantle service closures under immutable generation
    directories and swaps active symlinks atomically under an active Kiln claim
    fence.
- **Adversarial Verification (`verification/chaoscontrol/src/service_bundle_chaos.rs`)**:
  - Exercises all 7 `SIGKILL` / power-cut cutpoints, 1-bit CAS payload flips,
    expired/superseded/mismatched claim fences, and Tailscale bind rejection
    across both offline multi-seed campaigns and single-vCPU KVM exploration.

### Exit Criteria (Phase 3A -> 3B)
- `lattice import workflows/kiln-ship-mantle.ncl` succeeds with exit `0`.
- Dual-host Mantle build produces matching `b3:` digests on `britton-desktop`
  and `aspen3` with `local_hit` / Tailscale CAS reuse on repeat builds.
- `kiln-chaos-guest` offline campaign and `cargo clippy --all-targets -- -D warnings`
  pass with zero unsatisfied properties.
- Live service bundle promotion and rollback succeed on `britton-desktop` and
  `aspen3` without running `nix build` or `nix-store`.

---

## Phase 3B: Pure Nix-Free OnixOS Worker Node (ChaosControl KVM + `aspen3`)

**Goal**: Boot and operate an OnixOS worker node whose entire runtime closure
(init, supervisor, `kiln-onixos-worker`, `kiln-branchfs-fuse`, `mantle`, and
workload sandboxes) is assembled from `/mantle/store` with zero `/nix/store`
paths present on the worker rootfs.

### Concrete Milestones
1. **Mantle Rootfs & Initrd Assembly**:
   - Author typed Nickel OS closure plans in `onixcomputer/onix-modules` that
     materialize a minimal Linux kernel + Mantle-built initrd/rootfs directly
     into `/mantle/store` with deterministic BLAKE3 closure manifests.
2. **ChaosControl KVM Qualification (`--vcpus 1`)**:
   - Boot the pure Nix-free OnixOS worker image inside `chaoscontrol-explore`
     with guided fault injection (network partitions on Tailscale CAS `:7780`,
     disk full during staging, abrupt VM reset mid-swap, claim lease expiry).
   - Gate promotion on `chaoscontrol-explore repeatability-gate` emitting a
     deterministic BLAKE3 Evidence IR receipt.
3. **Production Worker Cutover on `aspen3`**:
   - Deploy the verified Nix-free OnixOS worker profile to `aspen3` (retaining
     boot-generation rollback to the previous generation on smoke-check
     failure).
   - Verify `aspen3` accepts Kiln-dispatched Lattice/Mantle builds, isolates
     agent workspaces via `kiln-workspace-branchfs`, and serves verified CAS
     objects back to `britton-desktop` over `:7780`.

### Exit Criteria (Phase 3B -> 3C)
- Zero `/nix/store` references in the running OnixOS worker process tree (`ldd`
  and `/proc/*/maps` audit passes with 0 Nix paths).
- ChaosControl KVM exploration + repeatability gate pass on the Nix-free worker
  image.
- `aspen3` executes end-to-end Kiln CI and Mantle build slices for 72h with zero
  unrecovered drift or equivocation events.

### Phase 3B Implementation Components
- **Tailscale HTTP CAS Transport (`mantle rust-cache cas-serve` / `cas-fetch`)**:
  - `mantle rust-cache cas-serve --bind <tailscale-ip>:7780 --store /var/lib/kiln-mantle/cas`
    serves BLAKE3-addressed CAS objects strictly over Tailscale CGNAT/loopback
    addresses with fail-closed digest verification.
  - `mantle rust-cache cas-fetch` pulls verified CAS artifacts from peer
    endpoints declared in `/etc/kiln/mantle-cas-peers.json`, rejecting any
    digest mismatch before mutating the local store.
- **Live Ship & Atomic Bundle Swap (`kiln ship --execute`, `kiln-onixos-pilot swap-bundle`)**:
  - `kiln ship --execute` executes the staged Mantle ship plan under an active
    Kiln claim fence, transferring verified service closures and invoking
    `kiln-onixos-pilot swap-bundle` to promote `current.next -> current`
    atomically with rollback on health-check failure.
- **OnixOS Worker MicroVM Specification & Boot Audit (`OnixosWorkerVmSpec`, `OnixosWorkerBootAudit`)**:
  - `kiln-microvm` defines typed `OnixosWorkerVmSpec` launch descriptors and
    `OnixosWorkerBootAudit` verification checks asserting zero `/nix/store`
    runtime paths and healthy worker supervision inside single-vCPU KVM guests.
- **OnixOS VM Nickel Contracts (`onixcomputer/onix-modules`)**:
  - Typed Nickel contracts declare the pure Nix-free OnixOS worker closure,
    initrd/rootfs layout, and `/mantle/store` runtime invariants consumed by
    both Mantle builds and `kiln-microvm`.
- **Declarative Fleet CAS Service (`onixcomputer/onix-core`, `mantle-cas-http.service`)**:
  - `modules/mantle-fleet/default.nix` exposes opt-in
    `onix.mantleFleet.casHttp.{enable,bindAddress,port}` (defaulting
    `enable = false`, `port = 7780`, and host Tailscale IP from `casPeers`),
    provisions `mantle-cas-http.service` with a Tailscale-only firewall rule on
    `tailscale0`, asserts `bindAddress` starts with `100.` or equals
    `127.0.0.1` (never `0.0.0.0`), and declares `KILN_SHIP_BUNDLE_DIR`
    (`/var/lib/kiln-mantle/bundles`), `KILN_SHIP_ACTIVE_DIR`
    (`/run/kiln-ship/active`), and `/var/lib/kiln-mantle/{bundles,cas}` via
    `systemd.tmpfiles.rules`.

---

## Phase 3C: Self-Hosting Fixed Point

**Goal**: Achieve a reproducible, Nix-free self-hosting fixed point where the
Onix Triad builds, verifies, and upgrades itself end-to-end.

### Fixed-Point Contract
1. **Bootstrap Closure Verification (Stage 0 -> Stage 1 -> Stage 2)**:
   - Stage 1 builds `kiln`, `mantle`, `lattice`, and the OnixOS base closure
     using the current fleet Mantle store.
   - Stage 2 rebuilds the exact same revision using Stage 1's outputs inside
     hermetic Mantle sandboxes on both `britton-desktop` and `aspen3`.
   - Fixed-point invariant: `blake3(Stage 1 outputs) == blake3(Stage 2 outputs)`
     across both hosts (`VERIFIED 2-HOST`). Any divergence emits a causal diff
     (`CacheMissCausalDiff`) and blocks promotion.
2. **Zero-Nix Trusted Computing Base**:
   - Remove Nix from the CI, build, and deployment critical paths; Nix remains
     only as an optional foreign-input importer (`mantle-foreign-realize`) when
     explicitly requested for external ecosystems.
3. **Continuous Autonomous Ship Loop**:
   - Every change to `kiln`, `mantle`, or `onix-modules` passes through
     `workflows/kiln-ship-mantle.ncl`, ChaosControl KVM verification, dual-host
     reproducibility checks, and claim-fenced atomic generation swaps with
     automatic rollback on health-check regression.
