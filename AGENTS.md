# Agent Notes

Read `README.md` before changing this repository.

## Product boundary

Kiln owns provider-neutral CI domain semantics. Keep Aspen, Mantle, Lattice,
GitHub, Radicle, Git, Pijul, and Jujutsu behind versioned adapter ports.
Treat Jujutsu as a source provider, not a forge or collaboration provider.

Core crates must not import provider implementations. Provider identifiers must
not become primary Kiln identifiers. Unsupported capabilities must fail before
external effects.

## Core and shell

Use a pure functional core and thin imperative shells. Pure functions decide
state transitions, admission, ordering, retry classification, and requested
effects. Shells own files, databases, clocks, networks, processes, credentials,
and provider calls.

Every non-trivial function must keep this split. A test must exercise core logic
without starting an external service.

## Configuration and identity

Use typed Nickel for human-authored configuration. Use BLAKE3 for Kiln-owned
content identities and deterministic identifiers. Preserve protocol-mandated
algorithms and provider-native identities where interoperability requires them.

Do not hard-code unexplained numeric values. Use named limits, windows, bounds,
and retry policies.

## Gating and interchange

Bind every gate result to one exact candidate-set identity. A moved target or
failed dependency requires a new candidate and evaluation. Keep merge authority
in collaboration-provider shells.

Keep Remote Execution API, SLSA, in-toto, CDEvents, CloudEvents, and
OpenTelemetry types out of core crates. Their adapters preserve native
algorithms and identities without replacing canonical Kiln state.

Use Kueue and DRF only as fairness references. Kiln owns global tenant ordering,
while execution providers retain placement and preemption.

## Radicle hosting

Radicle is the planned canonical repository host. This choice must not add a
Radicle dependency to core crates, standalone builds, source archives, or local
core tests.

Do not run Radicle initialization, signing, push, synchronization,
announcement, delegate mutation, threshold mutation, or mirror publication
without an explicit operator request. Planning and validation grant no remote
mutation authority.

Treat GitHub, HTTPS, and other mirrors as declared projections. Preserve exact
RID, revision, archive, signed-ref, delegate, threshold, and acquisition
evidence after publication.

## Tests

Write positive and negative tests together. Adapter conformance must test valid
operations, malformed inputs, unsupported capabilities, stale identities,
replayed triggers, timeouts, cancellation, ambiguous outcomes, and provider
failure.

## Lifecycle and VCS

Use native `.cairn/` lifecycle packages. Validate proposal, design, and task
gates before implementation. Use `jj` for version-control operations.

Do not edit `flake.lock` manually. Do not push without an explicit request.

## Path A Factory OS and adapter tiers

Kiln is the OnixResearch AI Software Factory control plane: multi-machine agent
fleet coordination (`kiln-fleet` + Herdr + swarms), deterministic exact-revision
CI gating (`kiln-core` + Nix/Lattice/Aspen), and `jj`/Cairn/Code-Review
delivery backed by one pure `no_std + alloc` state machine.

`Cargo.toml` `default-members` selects the live Factory crates and excludes four
experimental/off-by-default adapters (`kiln-adapter-slurm`,
`kiln-adapter-tangled`, `kiln-adapter-pijul`, and `kiln-adapter-gitea`). Keep
all 52 crates in `workspace.members` and exercise excluded adapters explicitly
via `-p <crate>` or `--workspace`.

## Vanilla-JS frontend freeze

`crates/kiln-web-service/src/*.js` is frozen to bug-fixes-only while `#67`/`#68`
(Rats/Meteorite) remains the target UI architecture (see
`docs/console-port-inventory.md`). Do not add new JS features or pages; RSS/Atom
repository feeds remain opt-in and hidden from default console navigation
unless explicitly configured.

## Engineering & Code-Quality Invariants

- **Move bug classes to compile-time errors**: Whenever fixing a runtime bug caused by a silent fallback (`sentinel_fallback`), wildcard catch-all (`_ =>`), implicit placeholder default (`explicit_defaults`), ignored `Result` / `#[must_use]` return value (`ignored_result`), unbounded buffer/collection growth (`unbounded_collection_growth`), stringly-typed dispatch, or swapped primitive arguments (`ambiguous_params`, `numeric_units`), encode the invariant in the type system so the bug class cannot compile again (exhaustive `match` over typed enums without silent wildcards, `const` invariant assertions, `#[must_use]` on fallible APIs, domain newtypes, explicit constructors, and bounded capacities).
- **Never paper over safety lints with suppressions**: Do not add new `#[allow(...)]` suppressions for bug-class lints (`catch_all_on_enum`, `foreign_enum_catch_all`, `state_machine_exhaustiveness`, `sentinel_fallback`, `ignored_result`, `unbounded_collection_growth`, `explicit_defaults`, `no_unwrap`, `no_panic`, `unchecked_narrowing`, `raw_arithmetic_overflow`). When touching a file with legacy suppressions, burn them down by fixing the root cause; once a lint reaches zero across a workspace, add it to the repo's CI / Octet forbidden-suppression ban list with a negative self-test.
- **Extract toward hexagonal / FCIS & share pure cores**: Whenever fixing a bug or editing a file, look for pure domain logic, state transitions, wire/data facts, or policies that can be extracted into a framework-free Functional Core behind explicit hexagonal ports/adapters (checked with Vein structural seams and Octet `core_source_scopes`). Share pure cores across components (e.g., server & client) instead of duplicating wire constants or rules, and keep the base runtime a composable engine with domain features built as plugins over engine ports.
- **Ratchet structural & concurrency bounds downward**: Treat schedule/concurrency ceilings (exclusive systems, sync barriers), structural seam ceilings (Vein), and file-size god-module boundaries as one-way ratchets — never raise a ceiling to work around a feature; instead convert to typed/parallel boundaries or decompose into cohesive submodules and tighten the ceiling constant when lowered.
- **Determinism at the core, effects at the shell**: Keep wall-clock time (`ambient_clock`), randomness (`ambient_random`), environment variables (`ambient_env`), and I/O at the imperative shell behind explicit ports/resources so pure cores remain deterministic and unit-testable without mocks, sockets, or GPUs.
## Cross-Repo Rising-Tide Mandate

- **Never work around upstream bugs locally — fix them upstream:** Whenever an experiment, workflow, or integration uncovers a bug, missing primitive, performance bottleneck, or ergonomic gap in any of our repositories (`OnixResearch/*`, `onixcomputer/*`, `brittonr/*` — including `lattice`, `kiln`, `mneme`, `cairn`, `vein`, `octet`, `noble-lang`, `onix-core`, `OnixOS`, `rsi-lab`, and all `*-lab` repos), spawn a dedicated swarm worker (with a narrow Kiln claim) to fix it upstream in that repository with regression tests and merge to `main`, then immediately update the consuming repository and verify end-to-end.
- **No silent local workarounds:** Do not leave permanent monkey-patches or copy-pasted fallbacks in one repo for defects that belong in another owned repo; every improvement compounds across the entire ecosystem (*rising tides raise all ships*).

## Lattice-First Orchestration Mandate

- **Orchestrate multi-step & multi-lab workflows in Lattice (`*.ncl`), not Python or Bash glue:** Whenever a workflow chains two or more stages, invokes multiple `OnixResearch/*-lab` or fleet binaries, fans out parallel checks/arms, or branches on pass/fail/promotion gates, author and run it as a typed **Lattice Nickel DAG (`*.ncl`)** via `lattice` (calling compiled Rust CLIs directly from Lattice nodes, using native `Condition`, `Merge(All)`, and `Merge(First)` edges) rather than writing sequential Python or Bash orchestrator scripts.
- **Keep leaf helpers thin and atomic:** Python or shell scripts are strictly for single-node atomic compute/adapters (e.g., thin JSON formatting, GPU worker kernels, or single-stage unit logic), never for multi-stage pipeline orchestration, ad-hoc retry loops, or stringing together multiple lab tools.
- **Fix Lattice upstream when orchestration hits a gap:** If a workflow cannot be expressed cleanly in Lattice (e.g., missing node policy, timeout/resume behavior, or conditional merge edge case), apply the **Cross-Repo Rising-Tide Mandate** — fix it upstream in `OnixResearch/lattice` with regression tests and merge to `main` instead of falling back to Python/Bash orchestration.

## Host deployment

Whenever deploying Kiln control-plane or client updates from `onix-core` `main`,
always deploy the Kiln client to `aspen3` (`onix-deploy aspen3`) in addition to
the coordinator (`onix-deploy britton-desktop`) so `kiln-fleet` and
`kiln-branchfs-fuse` stay in lockstep across the fleet.

## Onix Ecosystem Co-Evolution Mandate

Kiln co-evolves with **Mantle** and **OnixOS** to replace monolithic NixOS rebuilds in the hot path with Mantle unit builds (`/mantle/store`, Tailscale CAS `:7780`), atomic `kiln ship` service bundles (`kiln.onixos-service-bundle.v1`), and Nix-free OnixOS worker images (`nix_required = false`, `OnixosWorkerVmSpec`).

- **Preflight & ship verification**: Run `kiln doctor --json`, `kiln microvm-gate`, and `kiln ship` against the typed Lattice DAGs `workflows/kiln-ship-mantle.ncl` (Nix-free ship loop) and `workflows/kiln-coevolution-gate.ncl` (full 6-arm ecosystem seam gate).
- **Co-evolving sibling repo groups**:
  1. **`aspen`**: Replicated Merkle/Prolly CAS & receipt storage under Mantle, Kiln, and OnixOS.
  2. **`chaoscontrol` + `openvmm`**: Boot-before-ship deterministic KVM fault-injection proofs for OnixOS images and service bundles.
  3. **`lattice` + `cairn`**: Typed Nickel workflow DAGs (`workflows/*.ncl`) and Cairn spec-to-ship authority gates.
  4. **`mneme`**: Failure-triage & repair precedent recall (`mneme_recall` in `kiln_work`, winning repairs persisted via `mneme_record`).
  5. **`cap-root` + `native-sandbox-core` + `credential-broker` + `octet` + `vein`**: OS-enforced capability-fenced sandboxes (`branchfs` + claim fences), zero raw credentials, and compile-time lint/seam ratchets.
  6. **`onixpkgs`**: Mantle-native minimal base OS & toolchain layers replacing `nixpkgs`.
  7. **`kiln-cockpit-gui` + `rats` + `docking-layout` + `meshtop`**: Homogeneous 60 FPS SSE-driven Rust desktop/WASM/mobile glass UI retiring frozen legacy JS.
  8. **`hardened-wasmtime-runtime` + `noble-lang` + `rsi-lab`**: Deterministic WASM policy plugins inside Kiln and unified Mantle/OnixOS/Kiln pipelines for Noble OS & GPU research fleets.
