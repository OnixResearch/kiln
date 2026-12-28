# Design: Cutover from Legacy `kiln` (68 Crates) to `kiln2` (8 Crates over Aspen + Lattice)

## Context

Legacy `OnixResearch/kiln` accumulated 68 workspace crates spanning SDLC domain models, fleet coordination, SQLite persistence, custom Raft state machines, Nix/microVM orchestration, web/review/cairn servers, and over 30 adapters. Meanwhile, **Aspen** now owns durable Multi-Raft consensus, Preserves dataspaces, capability authority, and WASM policy enforcement, and **Lattice** now owns durable workflow execution, `rising` multi-host promotion, epoch-fenced reconnect, Valence gates, and shift-left pre-commit hygiene.

`OnixResearch/kiln2` collapses Kiln to its true domain boundary: a pure SDLC domain & projection layer plus minimal forge/CLI shells.

## Component Mapping (`kiln` 68 Crates -> `kiln2` 8 Crates + Aspen + Lattice)

| Legacy `kiln` Crates (68 total) | Target Owner | Cutover Disposition |
| --- | --- | --- |
| `kiln-types`, `kiln-core`, `kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`, `onix-fleet-wire-core`, `kiln-codec`, `kiln-build-graph` | **`kiln2/crates/kiln-domain`** (`#![no_std]`) | Consolidated into pure, validated domain types & state machines: claims & fencing (`claims.rs`), zero-downtime drain planning (`drain.rs`), merge-train admission (`merge_train.rs`), capability descriptors (`capabilities.rs`), and canonical Preserves encodings (`preserves.rs`). |
| `kiln-adapter-aspen`, `kiln-aspen-extension`, `kiln-adapter-sqlite`, `kiln-fleet` (Raft/claim authority core), `kiln-adapter-basalt` | **`kiln2/crates/kiln-aspen-actors`** (`#![no_std]`) + **Aspen** | Replaces bespoke SQLite + Raft persistence with pure Preserves dataspace actors over `molten-preserves-core`, `molten-dataspace-core`, `molten-raft-core`, `molten-capability-authority-core`, and `molten-wasm-policy-core`. |
| `kiln-adapter-lattice`, `kiln-implementer`, `kiln-adapter-valence`, `kiln-adapter-cairn`, `kiln-adapter-patchgate`, `kiln-adapter-egglog`, `kiln-adapter-mantle`, `kiln-adapter-herdr`, `kiln-adapter-rex`, `kiln-adapter-celld`, `kiln-microvm`, `kiln-onixos-pilot`, `kiln-onixos-worker`, `onixos-rescue` | **`kiln2/crates/kiln-lattice-compiler`** + **Lattice** | Compiles SDLC events, Vein/Octet/Ban-5 merge-train checks, and 4-stage zero-downtime drain plans into typed `lattice-workflow-contract` / `lattice-core` DAGs; runtime execution, retries, epoch-fenced reconnect, and host/guest mobility run in Lattice + host control planes. |
| `kiln-web-service`, `kiln-review-service`, `kiln-cairn-service`, `kiln-hosted`, `kiln-standalone`, `kiln-observe-core`, `kiln-highlight`, `kiln-adapter-http-observe`, `kiln-adapter-iroh-observe`, `kiln-adapter-opentelemetry`, `kiln-adapter-cdevents` | **`kiln2/crates/kiln-projections`** + **Aspen / Cockpit GUI** | Materializes deterministic read models and BLAKE3-pinned `contracts/cockpit-gui-dto` projections directly from Aspen dataspace assertions; eliminates legacy HTTP monoliths and embedded tree-sitter/SQLite servers. |
| `kiln-adapter-github`, `kiln-http-shell`, `kiln-forge-shell`, `kiln-adapter-webhook` | **`kiln2/crates/kiln-forge-github`** + `bounded-http-core` + `secret-screen-core` | Thin webhook verification (`hmac`/`sha2`/`subtle`) and bounded REST projection adapter using `bounded-http-core` (strict size/timeout/no-redirect policies) and `secret-screen-core`. |
| `kiln-adapter-radicle`, `kiln-radicle-source-contract`, `kiln-radicle-ci`, `kiln-adapter-cob` | **`kiln2/crates/kiln-forge-radicle`** + `content-identity-core` | Thin Radicle patch/COB projection adapter without `git2`, `rusqlite`, or `radicle-crypto` RSA transitive pins. |
| `kiln-cli` | **`kiln2/crates/kiln-cli`** | Thin `clap` operator & agent CLI targeting Aspen/Lattice endpoints and shadow-parity diff commands. |
| `kiln-conformance`, `kiln-sim` | **`kiln2/crates/kiln-conformance`** | Enforces Day-0 repo, supply-chain, hygiene, contract, and Vermilion formal-proof invariants plus deterministic domain conformance tests. |
| `kiln-adapter-nix`, `kiln-adapter-nix-eval`, `kiln-nix-build`, `kiln-nix-store`, `kiln-adapter-git`, `kiln-adapter-jj`, `kiln-adapter-pijul`, `kiln-workspace-branchfs`, `kiln-adapter-gitea`, `kiln-adapter-tangled`, `kiln-adapter-linear`, `kiln-adapter-zulip`, `kiln-adapter-swarm`, `kiln-adapter-animus`, `kiln-adapter-iroh`, `kiln-adapter-remote`, `kiln-adapter-slurm`, `kiln-provider-api` | **Retired / Externalized** | Replaced by Mantle CA store, Lattice workers, Pijul + 1-way Git mirror, or independent Aspen/Lattice connectors outside Kiln's 8-crate boundary. |

## Day-0 Invariants (`kiln-conformance`)

Before any shadow traffic or write authority is admitted, `kiln-conformance` MUST enforce every Day-0 architectural invariant automatically in CI and pre-commit:

1. **8-crate hard ceiling:** Root `Cargo.toml` `workspace.members` contains at most and exactly the 8 authorized crates (`kiln-domain`, `kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-projections`, `kiln-forge-github`, `kiln-forge-radicle`, `kiln-cli`, `kiln-conformance`).
2. **Banned legacy dependency fence:** `Cargo.lock` and all `Cargo.toml` manifests MUST NOT pull in `rusqlite`, `openssl-sys`, `git2`, `libpijul`, `serde_yaml`, or `reqwest`.
3. **Zero advisory debt:** `deny.toml` MUST keep `ignore = []`, `yanked = "deny"`, and `unmaintained = "all"`.
4. **Language & safety hygiene:**
   - Zero `.py` or `.sh` files anywhere outside VCS/cache directories (`.git/`, `.pijul/`, `.mantle/`, `target/`).
   - Zero `unsafe` keywords (`unsafe_code = "forbid"`), zero `std::os::unix`, zero panicking `.split_at(`, zero bug-class `#[allow(clippy::...)]`, and zero `env!("CARGO_MANIFEST_DIR")` in production `crates/*/src/**/*.rs`.
   - `dylint.toml` covers all 4 pure-core crates (`kiln-domain`, `kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-projections`), and each carries its own deterministic `clippy.toml`.
5. **Contracts & formal proofs:**
   - `contracts/cockpit-gui-dto/{schema.json,index.d.ts,manifest.json,test_drift.nu}` exist, parse cleanly, and match their BLAKE3 digests in `manifest.json`.
   - `verification/vermilion/{ClaimExclusivity.lean,FdbAndFinalizers.lean}` exist and contain zero `sorry` or `axiom ` lines.
6. **Repo & toolchain artifacts:**
   - `.pijul/`, `.git/`, `mantle-project.ncl`, `mantle.lock`, `mantle.devshell.ncl` (`nix_invocations_allowed = 0`), `cohort-pins.json`, `scripts/mantle_shell.nu`, `scripts/pijul-git-mirror.nu`, `workflows/pre-commit.ncl`, `workflows/pre-commit-prelude.ncl`, and `AGENTS.md` (with no `GEMINI.md`) exist and pass validation.

## Shadow-Parity Validation Matrix

During Phase 2, `kiln2` consumes a read-only tap of live events/snapshots from legacy `kiln` (and mirrored forge/host inputs) into an isolated Aspen dataspace namespace (`shadow/*`) with all external write effects disabled (dry-run / capture-only forge & Lattice sinks). Promotion to Phase 3 requires **zero unexplained divergence** across all five parity domains:

| Parity Domain | Legacy `kiln` Source | `kiln2` Shadow Subject | Parity Acceptance Criteria |
| --- | --- | --- | --- |
| **1. Dual-Read Projection Parity** | `kiln-fleet` / `kiln-web-service` SQLite & Raft state views | `kiln-aspen-actors` + `kiln-projections` over Aspen dataspace | Canonical Preserves/JSON digest equality on active claims, host inventory, pipeline status, and review state across >= 72 hours of replayed & live dual-read snapshots, including restart/replay recovery. |
| **2. Claim Exclusivity & Atomic Host Transfer Parity** | `kiln-fleet` claim ledger (`kiln_claim`, `kiln_release`, `kiln_renew`, host transfer) | `kiln-domain::claims` + `kiln-aspen-actors` + `ClaimExclusivity.lean` | 100% match on accept/409-conflict decisions, narrow-unit vs `.` whole-repo cap enforcement (`20m` max, `force_whole`), monotonic fencing token increments, and atomic `holder.host` transfer without releasing the scope fence. |
| **3. Zero-Downtime Drain Parity** | `kiln-fleet-core` / `kiln-fleet` `kiln_machine_drain` 4-stage planner | `kiln-domain::drain` + `kiln-lattice-compiler` | Identical 4-stage plan ordering (1: leader transfer -> 2: guest-move -> 3: Rex pour-migrate + atomic claim transfer -> 4: `doctor` gate), identical fail-closed halts on `Uncertain` state, Raft quorum refusal, disruption-budget refusal, and hardware-pinned workload classification. |
| **4. Merge-Train Vein/Octet/Ban-5 Gate Parity** | Legacy CI/review merge-train evaluator (`kiln-ci-core`, `kiln-review-core`, `kiln-adapter-valence`) | `kiln-domain::merge_train` + `kiln-lattice-compiler` | Zero unexplained verdict divergence across PR, main, failed, cancelled, and rebased stacks covering Vein semantic checks, Octet pure-core guards, anti-theater Bans 1–5, and Valence/Cairn receipts, with zero duplicate or leaked forge writes. |
| **5. Cockpit GUI DTO Parity** | Legacy `kiln-web-service` DTO serialization (`OnixResearch/kiln`) | `kiln-projections` + `contracts/cockpit-gui-dto/` | Byte-for-byte / canonical-JSON schema compliance and `nu contracts/cockpit-gui-dto/test_drift.nu` pass across all 21 exported types (`TargetArch` through `RisingTideGateDecision`), preserving `schema_blake3` and `dts_blake3` compatibility for `OnixResearch/kiln-cockpit-gui`. |

Each shadow window produces a signed, content-addressed parity receipt recording input revision hashes, sample counts, categorized diffs (must be `unexplained = 0`), and side-effect audit confirmation (`external_writes = 0`).

## Single-Writer Cutover & Rollback Strategy

### Cutover Order (Per Scope: Claims -> Forge/Merge-Train -> Drain/Deploy -> CLI)

1. **Freeze & checkpoint:** Pause non-urgent writes for the target scope, export a final legacy `kiln` state snapshot with BLAKE3 digest, and verify the shadow Aspen dataspace matches the checkpoint at the cutover sequence number.
2. **Revoke legacy writer first:** Drain in-flight legacy `kiln` workers for the scope and revoke legacy forge/deploy credentials and claim-write endpoints so legacy `kiln` becomes read-only.
3. **Promote `kiln2` single writer:** Enable write authority on `kiln2` (`kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-forge-github`, `kiln-forge-radicle`) under a strictly higher epoch/fencing generation.
4. **Post-cutover smoke verification:** Confirm claim acquire/renew/transfer/release, one end-to-end merge-train check, one dry-run host drain plan, and live Cockpit GUI rendering against `kiln2`.

### Rollback Triggers & Reverse-Order Procedure

Immediate rollback is triggered if any of the following occurs within the soak window (7 days post-cutover):
- Any claim exclusivity breach, duplicate fencing token, or stalled lease expiry.
- Any unrecoverable Aspen/Lattice projection lag exceeding operator SLO or corrupted Cockpit GUI DTO response.
- Any fail-open merge-train verdict or `Uncertain` drain stage not handled fail-closed.

**Rollback procedure (preserves single-writer invariant):**
1. Revoke `kiln2` forge/deploy write credentials and switch `kiln2` actors back to read-only shadow mode; verify zero in-flight Lattice side-effect steps remain active.
2. Reconcile any state mutations committed during the `kiln2` epoch from the Aspen dataspace journal back into the legacy `kiln` checkpoint (or replay idempotent claim/forge state) under an audited operator receipt.
3. Re-enable legacy `kiln` write authority only after step 1 completes and `kiln doctor` confirms clean cluster health.
4. Archive the incident receipt and add a regression test to `kiln2/crates/kiln-conformance` before scheduling any retry.

## Risks / Trade-offs

- **Sibling cohort coupling (`aspen` / `lattice`):** Path-based sibling development requires disciplined `cohort-pins.json` OID binding; mitigated by the `aspen-lattice-oid-bind` Lattice pre-commit gate.
- **Unmigrated legacy adapters:** Specialized legacy adapters (e.g. Gitea, Tangled, Slurm, Linear, Zulip) are intentionally excluded from `kiln2`'s 8 crates; any still-needed integration must live as an external Aspen/Lattice connector rather than expanding `kiln2`.
- **Two-VCS discipline (Pijul -> Git mirror):** Direct Git commits would diverge from canonical Pijul history; mitigated by `scripts/pijul-git-mirror.nu` automation, Lattice pre-commit hooks, and operator policy in `AGENTS.md`.
