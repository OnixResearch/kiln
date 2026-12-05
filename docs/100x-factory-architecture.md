# Kiln 100x AI Software Factory Architecture

This blueprint documents the seven architectural breakthroughs powering Kiln as the
OnixResearch AI Software Factory control plane, and how each crate and host module
composes across the Pure Functional Core / Thin Imperative Shell (FCIS) boundary.

## Architecture Overview

```mermaid
flowchart TB
  subgraph Core["Pure no_std + alloc Functional Cores"]
    KC["kiln-core<br/>(Exact-revision CI, admission, fairness)"]
    KCI["kiln-ci-core<br/>(Speculative merge train, failure triage)"]
    KBG["kiln-build-graph<br/>(Incremental crate/target DAG)"]
    KUI["kiln-ui-core<br/>(OSC 7501/7577/7, MantleStatusSnapshot)"]
    KFC["kiln-fleet-core<br/>(Claim fences, wire types, guard)"]
  end

  subgraph Execution["Adapters & Sandboxed Execution Shells"]
    KM["kiln-adapter-mantle<br/>(Hermetic Mantle builds, CAS, realization)"]
    KBFS["kiln-workspace-branchfs<br/>(Copy-on-write FUSE agent workspaces)"]
    KMVM["kiln-microvm<br/>(Deterministic Firecracker/KVM microVMs)"]
    KWEB["kiln-web-service + kiln-cli<br/>(HTTP/SSR API, cockpit backend, CLI)"]
  end

  subgraph UI_Ops["Operator Cockpit, Verification & Fleet Provisioning"]
    KCG["kiln-cockpit-gui<br/>(Rats/Meteorite desktop & 390px mobile UI)"]
    CC["verification/chaoscontrol<br/>(Deterministic 64-seed + KVM VMM oracle)"]
    LAT["workflows/kiln-test-loop.ncl<br/>(Typed 15-node Lattice CI DAG)"]
    ONIX["onix-core/modules/mantle-fleet<br/>(Tailscale CAS peers, /mantle/store assertions)"]
  end

  KC --> KM
  KCI --> KBG
  KBG --> KM
  KFC --> KBFS
  KFC --> KMVM
  KUI --> KWEB
  KUI --> KCG
  KM --> KWEB
  KWEB --> KCG
  CC --> KC
  CC --> KM
  CC --> KFC
  CC --> KUI
  LAT --> CC
  ONIX --> KM
```

## The Seven Breakthroughs

### 1. Deterministic Exact-Revision CI & Speculative Merge Train (`kiln-core`, `kiln-ci-core`)
- Every gate evaluation binds to one exact BLAKE3 candidate-set identity; stale targets or failed dependencies immediately invalidate and require a fresh candidate.
- `kiln-ci-core` models speculative merge trains, batch ejection on failure, and structured failure triage in a pure functional core without external service dependencies.

### 2. Incremental Content-Addressed Build Graph (`kiln-build-graph`)
- Computes fine-grained dependency slices across Cargo workspaces and Nix/Mantle plans so unchanged crates reuse cached outputs rather than rebuilding full closures.
- Emits deterministic plan identities consumed directly by `kiln-adapter-mantle`.

### 3. Hermetic Mantle Execution & Dual-Host Fleet CAS (`kiln-adapter-mantle`, `onix-core/modules/mantle-fleet`)
- `kiln-adapter-mantle` enforces pinned executable identities, strict `/mantle/store` path containment, and non-`Success` product rejection across build and realization receipts.
- `onix-core/modules/mantle-fleet` provisions `mantle-bin`, the bounded `mantle-rust-cache` Unix-socket daemon, and `/etc/kiln/mantle-cas-peers.json` over Tailscale (`britton-desktop` `100.100.103.95`, `aspen3` `100.108.13.4`) with NixOS evaluation assertions guaranteeing `storePrefix == "/mantle/store"`.

### 4. Instant Copy-on-Write Agent Workspaces (`kiln-workspace-branchfs`, `kiln-fleet-core`)
- `kiln-workspace-branchfs` isolates concurrent swarm workers on copy-on-write FUSE overlays backed by narrow, monotonic-epoch Kiln claim fences (`kiln-fleet-core`).
- Overlapping writes are denied before mutation; expired fences reclaim deterministically while rejecting stale-epoch renewals and releases.

### 5. Sandboxed MicroVM Execution (`kiln-microvm`)
- Runs untrusted or high-blast-radius build and agent execution steps inside bounded microVMs with explicit capability channels and deterministic teardown.

### 6. Shared-Core Operator Cockpit (`kiln-ui-core`, `kiln-web-service`, `kiln-cli`, `kiln-cockpit-gui`)
- `kiln-ui-core` owns `no_std + alloc` protocol decoders (OSC 7501/7577/7) and `MantleStatusSnapshot` (`kiln.mantle-status.v1`), eliminating wire drift between server, CLI, and GUI.
- `kiln-cockpit-gui` renders unified fleet, claim, and `MANTLE EXECUTOR TELEMETRY` views verified at both `390x844` mobile and `1440x900` desktop viewports via `tools/check-cockpit-mobile.py`.

### 7. Always-On ChaosControl & Lattice CI Hardening (`verification/chaoscontrol`, `workflows/kiln-test-loop.ncl`)
- `verification/chaoscontrol` (`kiln-chaos-guest`) exercises fleet liveness reconciliation (`host`/`machine`/`name` aliases + sticky `Draining` state), bounded `MantleStatusSnapshot` adversarial decoding, dual-host BLAKE3 equivalence vs equivocation, and monotonic claim fence epochs under both 64-seed offline campaigns and single-vCPU KVM VMM exploration (`--vcpus 1`) with BLAKE3-sealed Evidence IR receipts.
- `workflows/kiln-test-loop.ncl` chains all 10 verification arms (core/protocols, adapters, fleet service, `kiln-sim`, ChaosControl offline & KVM, Cockpit GUI, live Mantle doctor/build/cache, Cockpit mobile visual gate self-test, and `onix-deploy` unit tests) into a single typed Lattice DAG with a capability-gated `PASS.ok` verdict.

## Key Invariants
- **Compile-time safety**: No silent wildcard fallbacks, no bug-class `#[allow(...)]`, and strict `no_std + alloc` determinism in core crates.
- **Store prefix & equivocation**: All fleet CAS peers pin `/mantle/store`; any dual-host BLAKE3 digest or NAR size mismatch is flagged as `Equivocation` rather than silently cached.
- **Single-trunk host deployment**: Fleet hosts (`britton-desktop`, `aspen3`) deploy via `onix-deploy` from `onix-core` `main` with automatic host claim fencing and rollback on smoke failure.

## Phase 2: Live Production Wiring & Rising-Tide Closures

Phase 2 connects the pure Phase 1 cores directly into live production shells across all four repositories while closing upstream gaps under the Cross-Repo Rising-Tide Mandate:

- **`OnixResearch/kiln`**:
  - `kiln-web-service/src/mantle/`: wires `FleetMantleScheduler`, `CacheMissCausalDiff`, and `DualHostReproducibilityProof` directly into live `MantleService` dispatch, `POST /api/mantle/build`, `GET /api/mantle/diff`, and `/etc/kiln/mantle-cas-peers.json` parsing.
  - `kiln-web-service/src/jobrunner/` & `cockpit/landing/`: wires `kiln-ci-core` failure triage and speculative merge-train batching into live job execution and operator landing views.
  - `kiln-fleet/`: fixes `kiln_claim` MCP multi-scope (`scope: [...]` and `files` + `repo`) decoding fail-closed, wires `verify_fence_for_action` into fleet action/delivery guards, and binds active claim fences + `/run/mantle-rust-cache/daemon.sock` into `branchfs` sandbox creation requests.
  - `kiln-cli` & `tools/onix-deploy`: live operator CLI parity and deploy verification gates.
- **`OnixResearch/mantle`**:
  - `crunch-rust-cache-core` & `crunch-rust-cache`: adds pure, fail-closed `mantle-cas-peers.json` parsing and deterministic Tailscale peer ranking rejecting public IPs, non-`/mantle/store` prefixes, and malformed peer entries.
- **`OnixResearch/kiln-cockpit-gui`**:
  - `src/sse.rs`: adds a pure, zero-panic, bounded SSE parser for `GET /api/cockpit/events` (`mantle_status`, `fleet_summary`, `heartbeat`) with canonical route constants (`/api/cockpit/events`, `/api/mantle/build`, `/api/mantle/diff`).
  - `src/core/data/beta/mantle.rs` & `src/views/machines/mantle.rs`: extends `MantleStatusSnapshot` with backward-compatible `recent_builds`, `last_cache_diff`, `reproducibility` (`VERIFIED 2-HOST` / `SINGLE HOST` / `EQUIVOCATION` / `NONE`), and `provenance` (`commit -> aterm -> nar -> host`) telemetry rendering.
- **`onixcomputer/onix-core`**:
  - `modules/mantle-fleet/default.nix`: aligns live Tailscale CAS peer IPs and pins updated `kiln`, `mantle`, and `kiln-cockpit-gui` revisions for fleet rollout via `onix-deploy`.

## Phase 6: Fleet-Truth Mission Control UI (`kiln.fleet-pulse.v1`)

Phase 6 replaces stale placeholder cockpit readouts with a single authoritative, live fleet-truth stream consumed identically by native desktop and WASM browser builds:

- **Unified Live Pulse Schema (`kiln.fleet-pulse.v1`)**:
  - Served via `GET /api/cockpit/pulse` and streamed continuously over `GET /api/cockpit/events` as SSE `event: fleet_pulse`.
  - Aggregates five live collections in one typed snapshot: `active_agents` (real active fences, tool/host/repo/scope, touched file counts, expiry), `hosts` (per-host active agent count, GPU/VRAM utilization, active KVM microVMs, Tailscale CAS `:7780` reachability, and true config sync state), `swarm_news` (`bots.announce` fleet feed), `deploy_receipts` (persisted `onix-deploy` and `kiln ship` bundle receipts with host, commit, smoke status, and timestamp), and `lattice_runs` (typed workflow DAG verdicts and node counts).
- **Elimination of False `DRIFTED` / `2/2 FREE` Noise & URL Leaks**:
  - Host cards render real active agent counts (`N ACTIVE AGENTS`), GPU/VRAM telemetry, VM counts, and `SYNCED` when `config_synced == true` instead of synthetic `DRIFTED` badges or misleading `omp: 2/2 FREE` slot counters.
  - Rendered cockpit HTML and links are gated against leaking local development URLs (`https://localhost:9443`).
- **`kiln-cockpit-gui` WASM & Native Mission Control Panels**:
  - Shared `FleetPulseSnapshot` decoding in `kiln-cockpit-gui` (`src/sse.rs` + `src/client/`) populates **HAPPENING RIGHT NOW — ACTIVE AGENTS**, **LIVE SWARM FEED (`bots.announce`)**, and **RECENT DEPLOYS & LATTICE RUNS** panels across both `1440x900` desktop and `390x844` mobile layouts.
- **Automated Fleet-Truth & Visual Gate (`tools/check-cockpit-mobile.py`)**:
  - `tools/check-cockpit-mobile.py` enforces fail-closed `validate_fleet_pulse_payload` schema/list/non-empty-`hosts` checks via `--pulse-url <url>`, zero `https://localhost:9443` HTML leaks, zero horizontal overflow, required `MANTLE EXECUTOR TELEMETRY` marker presence, and offline `--self-test --json` contract verification.
