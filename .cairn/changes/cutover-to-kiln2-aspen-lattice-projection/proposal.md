# Cut Over Legacy `kiln` to Net-New `OnixResearch/kiln2` (Aspen + Lattice Projection Architecture)

## Problem

Legacy `OnixResearch/kiln` has grown into a monolithic 68-crate workspace (`Cargo.toml` members) carrying heavy operational, supply-chain, and architectural debt:

- **Workspace & adapter sprawl:** 68 workspace crates plus 25+ vendored trees (`vendor/*`) and runtime shells (`runtime/*`) couple SDLC domain logic directly to bespoke storage, consensus, HTTP, Nix, Radicle, microVM, and UI service implementations.
- **Supply-chain advisory debt:** `deny.toml` currently carries more than 25 ignored security, unsound, and unmaintained advisories (28 active ignores at RFC authoring time) driven by transitive legacy pins including `rusqlite`/`libsqlite3-sys`, `git2`, `libpijul`/`sanakirja`, `iroh`/`irpc`/`heapless`, `radicle-crypto`/`rsa`, `rustix`, and `serde_yaml`.
- **Duplicated infrastructure engines:** Legacy `kiln` re-implements its own SQLite authority stores (`kiln-adapter-sqlite`, `.authority`), bespoke Raft coordination (`kiln-fleet`), custom polling and workflow execution loops (`kiln-implementer`, `kiln-hosted`, `kiln-standalone`), and duplicated HTTP/service stacks (`kiln-web-service`, `kiln-review-service`, `kiln-cairn-service`) even though **Aspen** now provides Multi-Raft Preserves dataspaces, capability authority, and WASM policy, and **Lattice** now provides durable workflow execution, `rising` multi-host promotion, epoch-fenced reconnect, Valence gates, and shift-left pre-commit hygiene.
- **Toolchain & VCS drift:** Legacy `kiln` still relies on Nix-coupled build paths and Git/jj-first workflows rather than the OnixResearch zero-Nix Mantle CA store, Pijul canonical history, and Lattice pre-commit verification DAG.

Incremental refactoring inside the 68-crate repository cannot cleanly shed the transitive dependency graph, supply-chain ignores, or duplicated runtime loops without protracted churn and regressions.

## Solution

Establish a net-new, strictly bounded repository — **`OnixResearch/kiln2`** — as a thin SDLC Domain Authority & Projection Layer over **Aspen** and **Lattice**, and execute a gated, shadow-parity cutover from legacy `OnixResearch/kiln`:

1. **8-crate projection architecture (hard ceiling):**
   - Pure `#![no_std]` / pure-core domain & projection crates (`kiln-domain`, `kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-projections`) plus thin imperative shells (`kiln-forge-github`, `kiln-forge-radicle`, `kiln-cli`) and a Day-0 architectural enforcement suite (`kiln-conformance`).
   - All durable state, Multi-Raft replication, Preserves dataspace assertions, capability authority, and WASM policy delegate directly to Aspen (`molten-preserves-core`, `molten-dataspace-core`, `molten-raft-core`, `molten-capability-authority-core`, `molten-wasm-policy-core`).
   - All durable CI, merge-train, drain, and multi-host rollout execution delegates directly to Lattice (`lattice-workflow-contract`, `lattice-core`).
   - Outbound HTTP admission, content addressing, and secret redaction delegate to shared Onix pure kernels (`bounded-http-core`, `content-identity-core`, `secret-screen-core`), achieving **zero** `deny.toml` advisory ignores (`ignore = []`) and **zero** legacy database/TLS/VCS C-bindings (`rusqlite`, `openssl-sys`, `git2`, `libpijul`, `serde_yaml`, `reqwest`).
2. **Pijul canonical VCS + 1-way Git mirror:**
   - `.pijul/` is the canonical change-graph repository; `.git/` is synchronized strictly one-way from recorded Pijul changes via `nu scripts/pijul-git-mirror.nu`.
3. **Mantle zero-Nix DevShell & CA store:**
   - Declarative `mantle-project.ncl`, `mantle.lock`, `mantle.devshell.ncl` (`nix_invocations_allowed = 0`, `store_prefix = "/mantle/store"`), `cohort-pins.json`, and `scripts/mantle_shell.nu` (with optional `mantle-rustc-wrapper` against the local Mantle Rust cache CAS) replace Nix evaluation in daily development and CI.
4. **Lattice pre-commit hygiene:**
   - `workflows/pre-commit.ncl` and `workflows/pre-commit-prelude.ncl` run diff-routed concurrent gates on every mirror commit: fail-closed secret/vault/host-path/SSH-lock hygiene, Nickel contract checks, `rustfmt --edition 2024`, Octet pure-core guards, anti-theater bans, Cockpit GUI DTO drift (`contracts/cockpit-gui-dto/test_drift.nu`), and Aspen/Lattice sibling OID binding.
5. **Shadow-parity cutover with single-writer transfer:**
   - Run `kiln2` in dual-read shadow mode with zero external side effects until parity is proven across projections, claims & atomic host transfer, zero-downtime host drain, merge-train Vein/Octet/Ban-5 gates, and Cockpit GUI DTOs; then execute a single-writer forge/CLI cutover with deterministic rollback before archiving legacy `OnixResearch/kiln`.

## Impact

- **Repositories:** Introduces `OnixResearch/kiln2` as the successor authority and places `OnixResearch/kiln` on an explicit shadow -> cutover -> read-only archive lifecycle.
- **Platform dependencies:** Pins exact sibling revisions of `aspen`, `lattice`, `bounded-http`, `content-identity-core`, and `secret-screen-core` in `kiln2/cohort-pins.json`.
- **Downstream consumers:** `OnixResearch/kiln-cockpit-gui` retains wire-compatible DTOs via `contracts/cockpit-gui-dto/{schema.json,index.d.ts,manifest.json}` (`kamacite.cockpit-gui-dto-contract.v1`), and operator/agent CLIs transition cleanly from legacy `kiln`/`kiln-fleet` commands to `kiln2`'s `kiln-cli` surface.
- **Verification & formal proofs:** Carries Day-0 Rust conformance invariants (`kiln-conformance`) alongside sorry-free, axiom-free Vermilion Lean 4 proofs (`verification/vermilion/ClaimExclusivity.lean` and `verification/vermilion/FdbAndFinalizers.lean`).

## Non-Goals

- **No in-place rewrite of legacy `kiln`:** Legacy `OnixResearch/kiln` will only receive minimal maintenance or shadow-export shims during transition; its 68-crate workspace will not be refactored into `kiln2`.
- **No dual-writer / active-active authority:** Legacy `kiln` and `kiln2` MUST never simultaneously hold write authority for the same claim namespace, forge status/merge context, or host drain/deploy target.
- **No re-implementation of Aspen or Lattice primitives:** `kiln2` will not embed custom Raft state machines, SQLite persistence engines, or polling workflow runners.
- **No bidirectional Git <-> Pijul mirroring:** Git remains a strictly one-way mirror derived from recorded Pijul patches.
- **No Nix flake dependency in `kiln2`:** `kiln2` development and verification execute under Mantle DevShell with zero `nix` binary invocations.
- **No breaking Cockpit GUI DTO schema changes during cutover:** Wire compatibility for all 21 exported DTO types is preserved across the transition.
