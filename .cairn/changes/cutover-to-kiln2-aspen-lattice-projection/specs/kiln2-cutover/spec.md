# Kiln2 Aspen + Lattice Projection Cutover Specification Delta

## Purpose

Define the formal architectural invariants, repository toolchain requirements, shadow-parity acceptance criteria, single-writer cutover protocol, rollback guarantees, and legacy archival requirements governing the migration from legacy `OnixResearch/kiln` (68 crates) to net-new `OnixResearch/kiln2` (8 crates over Aspen Multi-Raft Dataspace and Lattice durable workflows).

## ADDED Requirements

### Requirement: Net-new `kiln2` enforces an 8-crate ceiling, banned-crate fence, and Day-0 conformance invariants

r[kiln.kiln2_cutover.architecture_invariants] `OnixResearch/kiln2` MUST restrict its workspace to at most 8 crates (`kiln-domain`, `kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-projections`, `kiln-forge-github`, `kiln-forge-radicle`, `kiln-cli`, `kiln-conformance`), delegate state/consensus/policy to Aspen and durable workflow execution to Lattice, forbid legacy database/TLS/VCS C-bindings (`rusqlite`, `openssl-sys`, `git2`, `libpijul`, `serde_yaml`, `reqwest`), maintain `ignore = []` in `deny.toml`, and enforce all pure-core hygiene and Vermilion formal-proof invariants via `kiln-conformance`.

#### Scenario: Workspace crate ceiling or banned dependency violation fails conformance

r[kiln.kiln2_cutover.architecture_invariants.crate_and_dep_fence]
- GIVEN a candidate change to `OnixResearch/kiln2` that adds a 9th workspace member, introduces a banned crate (`rusqlite`, `openssl-sys`, `git2`, `libpijul`, `serde_yaml`, or `reqwest`) into `Cargo.toml`/`Cargo.lock`, or adds an entry to `deny.toml` `ignore`
- WHEN `cargo test -p kiln-conformance --locked` executes
- THEN the conformance suite fails closed with an explicit invariant diagnostic naming the offending crate or advisory ignore

#### Scenario: Production hygiene, pure-core guards, and Vermilion proofs are verified at Day-0

r[kiln.kiln2_cutover.architecture_invariants.hygiene_and_proofs]
- GIVEN the `OnixResearch/kiln2` repository tree
- WHEN `kiln-conformance` inspects production `crates/*/src/**/*.rs`, `dylint.toml`, per-crate `clippy.toml`, and `verification/vermilion/{ClaimExclusivity,FdbAndFinalizers}.lean`
- THEN zero `.py`/`.sh` files, zero `unsafe` keywords, zero `std::os::unix` imports, zero `.split_at(` calls, zero bug-class `#[allow(clippy::...)]` attributes, zero `env!("CARGO_MANIFEST_DIR")` usages, and zero `sorry` or `axiom ` declarations are present
- AND all 4 pure-core crates (`kiln-domain`, `kiln-aspen-actors`, `kiln-lattice-compiler`, `kiln-projections`) are listed in `dylint.toml` with matching `clippy.toml` files

### Requirement: `kiln2` uses Pijul canonical VCS with 1-way Git mirror, zero-Nix Mantle DevShell, and Lattice pre-commit hygiene

r[kiln.kiln2_cutover.repo_toolchain] `OnixResearch/kiln2` MUST treat Pijul (`.pijul/`) as canonical with strictly one-way Git mirror synchronization via `scripts/pijul-git-mirror.nu`, execute developer and CI builds through the zero-Nix Mantle DevShell (`mantle.devshell.ncl`, `mantle-project.ncl`, `mantle.lock`, `scripts/mantle_shell.nu` with `nix_invocations_allowed = 0` and `/mantle/store` CA store support), pin sibling cohorts in `cohort-pins.json`, and gate every mirror commit with the Lattice pre-commit DAG (`workflows/pre-commit.ncl`).

#### Scenario: Mantle DevShell validates with zero `nix` invocations

r[kiln.kiln2_cutover.repo_toolchain.mantle_zero_nix]
- GIVEN an operator or CI runner invoking `nu scripts/mantle_shell.nu --check` in `OnixResearch/kiln2`
- WHEN `mantle.devshell.ncl` is evaluated and required tools are resolved from `/mantle/store`
- THEN validation succeeds with zero `nix` binary invocations and enforces `CARGO_INCREMENTAL = "0"` and optional Mantle Rust cache CAS wrapper policy

#### Scenario: One-way Pijul-to-Git mirror rejects unrecorded Git divergence

r[kiln.kiln2_cutover.repo_toolchain.pijul_mirror]
- GIVEN a working tree where commits were authored directly in `.git/` without corresponding recorded Pijul patches or where staged files fail `workflows/pre-commit.ncl` hygiene checks
- WHEN `scripts/pijul-git-mirror.nu` or `lattice pre-commit --no-daemon` runs
- THEN synchronization or commit admission fails closed before any divergent Git mirror commit is produced

### Requirement: Dual-read shadow parity proves projection equivalence with zero external side effects

r[kiln.kiln2_cutover.shadow_parity] Prior to granting write authority to `OnixResearch/kiln2`, `kiln2` MUST run in isolated shadow mode (`shadow/*` Aspen dataspace namespace) over live and replayed legacy `kiln` inputs, achieving zero unexplained divergence across projected state while issuing zero external forge, claim-write, or host-deploy side effects.

#### Scenario: Shadow run emits zero external side effects

r[kiln.kiln2_cutover.shadow_parity.zero_side_effects]
- GIVEN `kiln2` executing in Phase 2 shadow mode against live legacy `kiln` event streams
- WHEN forge webhooks, claim mutations, merge-train triggers, and drain plans are processed by shadow actors and Lattice workflows
- THEN all external write sinks operate in dry-run/capture-only mode and the signed shadow receipt records `external_writes = 0`

#### Scenario: Dual-read projections match legacy state across steady-state and restart replay

r[kiln.kiln2_cutover.shadow_parity.projection_equality]
- GIVEN >= 72 hours of dual-read snapshots and a forced restart/replay of `kiln-aspen-actors` and `kiln-projections`
- WHEN the parity comparator diffs projected claims, host inventory, pipeline statuses, and review records against legacy `kiln` snapshots
- THEN canonical digests match with `unexplained_divergences = 0`

### Requirement: Claim exclusivity, atomic host transfer, and zero-downtime host drain achieve semantic parity

r[kiln.kiln2_cutover.claims_and_drain] `kiln2` (`kiln-domain::claims`, `kiln-domain::drain`, `kiln-aspen-actors`, `kiln-lattice-compiler`) MUST preserve strict claim exclusivity, hardened narrow-unit vs whole-repo `.` lease caps, atomic `holder.host` transfer under a strictly higher fencing token, and ordered 4-stage fail-closed zero-downtime host drain planning matching legacy `kiln`.

#### Scenario: Overlapping claims fail closed and live host transfer preserves the scope fence

r[kiln.kiln2_cutover.claims_and_drain.claim_transfer]
- GIVEN an active exclusive claim held by an agent on `<host-a>` at fencing token `N`
- WHEN a second agent requests an overlapping scope, or when an operator initiates atomic `holder.host` transfer to `<host-b>`
- THEN the overlapping request is rejected with a conflict diagnostic naming the holder
- AND the atomic host transfer updates `holder.host` to `<host-b>` at fencing token `N + 1` without ever releasing the scope fence to competing claimants

#### Scenario: Zero-downtime drain enforces 4-stage ordering and fail-closed halts

r[kiln.kiln2_cutover.claims_and_drain.drain_parity]
- GIVEN a host drain request evaluated by both legacy `kiln_machine_drain` and shadow `kiln2` across happy-path, quorum-violating, disruption-budget-exceeding, hardware-pinned, and `Uncertain` guest-move fixtures
- WHEN each fixture is planned and transitioned
- THEN `kiln2` emits the identical 4-stage order (leader transfer -> guest-move -> Rex pour-migrate + atomic claim transfer -> `doctor` gate)
- AND refuses to advance to deploy or reboot whenever any stage enters `Uncertain` or violates quorum or disruption budgets

### Requirement: Merge-train Vein/Octet/Ban-5 gates and Cockpit GUI DTO contracts preserve full parity

r[kiln.kiln2_cutover.gates_and_dto] `kiln2` MUST match legacy merge-train admission verdicts across Vein, Octet, anti-theater Bans 1–5, and Valence/Cairn checks, and MUST preserve byte-compatible `kamacite.cockpit-gui-dto-contract.v1` serialization across all 21 exported Cockpit GUI DTO types.

#### Scenario: Merge-train gate evaluator matches legacy verdicts across representative stacks

r[kiln.kiln2_cutover.gates_and_dto.merge_train_parity]
- GIVEN representative PR, default-branch, failed, cancelled, and rebased stacks containing both clean changes and Vein/Octet/Ban-5 policy violations
- WHEN both legacy `kiln` and shadow `kiln2` evaluate merge-train admission
- THEN aggregate verdicts and deterministic failure codes match with zero fail-open regressions

#### Scenario: Cockpit GUI DTO projections pass drift and round-trip contract verification

r[kiln.kiln2_cutover.gates_and_dto.cockpit_dto_parity]
- GIVEN `contracts/cockpit-gui-dto/{schema.json,index.d.ts,manifest.json}` and sample payloads emitted by `kiln-projections`
- WHEN `nu contracts/cockpit-gui-dto/test_drift.nu` and DTO serialization round-trip checks execute
- THEN all 21 exported types validate against `schema.json` and preserve the pinned `schema_blake3` and `dts_blake3` digests required by `OnixResearch/kiln-cockpit-gui`

### Requirement: Single-writer authority transfer enforces revoke-before-grant cutover, verified rollback, and clean legacy archival

r[kiln.kiln2_cutover.single_writer_cutover] Production cutover from legacy `OnixResearch/kiln` to `OnixResearch/kiln2` MUST enforce a strict single-writer invariant per authority scope (claims, forge status/merge writers, drain/deploy orchestration), MUST verify a reverse-order rollback drill prior to cutover, and MUST decommission and archive legacy `OnixResearch/kiln` only after a clean soak window.

#### Scenario: Legacy writer is drained and revoked before `kiln2` receives write authority

r[kiln.kiln2_cutover.single_writer_cutover.no_dual_writer]
- GIVEN a Phase 3 cutover for a claim namespace or repository forge scope with a signed Phase 2 parity receipt
- WHEN authority transfers from legacy `kiln` to `kiln2`
- THEN legacy writers are drained and their credentials/endpoints are revoked before `kiln2` write authority is enabled at a strictly higher epoch/fencing generation
- AND no dual-writer window occurs

#### Scenario: Rollback revokes `kiln2` before re-enabling legacy `kiln`

r[kiln.kiln2_cutover.single_writer_cutover.rollback_order]
- GIVEN a rollback trigger during the staging drill or 7-day production soak window
- WHEN the operator executes the rollback procedure
- THEN `kiln2` write credentials are revoked and in-flight Lattice side-effect steps are drained first, Aspen state mutations are reconciled under an audited receipt, and legacy `kiln` write authority is re-enabled only after `kiln doctor` verifies clean health

#### Scenario: Legacy `kiln` is decommissioned and archived after clean soak

r[kiln.kiln2_cutover.single_writer_cutover.legacy_archival]
- GIVEN a completed 7-day production soak on `OnixResearch/kiln2` with zero rollback triggers
- WHEN Phase 4 archival executes
- THEN all legacy `kiln` host services, SQLite `.authority` writers, and forge webhooks are removed via `onix-deploy`, final cutover receipts are preserved, and `OnixResearch/kiln` is marked read-only/archived pointing to `OnixResearch/kiln2`
