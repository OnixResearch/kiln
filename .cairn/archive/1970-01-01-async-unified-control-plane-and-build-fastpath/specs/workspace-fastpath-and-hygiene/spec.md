# Workspace Fastpath and Hygiene Specification Delta

## Purpose

Eliminate dead vendored code (`vendor/ucan/vendor/`, `vendor/detect-coding-agent`, `vendor/cairn-kiln-core`), migrate downstream crates off the `onix-kiln-core` facade onto narrow split cores, remove hardcoded `/home/brittonr/...` paths, and modularize `flake.nix` with shared artifact caching.

## ADDED Requirements

### Requirement: Dead and duplicate vendored trees are amputated from the workspace

r[kiln.build.vendor_amputation] The repository MUST remove unused `vendor/ucan/vendor/` (~239K LOC `verified-logic`), obsolete `vendor/detect-coding-agent`, and duplicate `vendor/cairn-kiln-core` from `vendor/` and `Cargo.toml`, resolving any required upstream capabilities directly in canonical `OnixResearch/*` crates under the Cross-Repo Rising-Tide Mandate.

#### Scenario: Workspace builds and passes repo invariants after vendor amputation

r[kiln.build.vendor_amputation.scenario]
- GIVEN `vendor/ucan/vendor/`, `vendor/detect-coding-agent`, and `vendor/cairn-kiln-core` removed from disk and workspace manifests
- WHEN `cargo check --workspace --locked` and `kiln-conformance` repo invariants execute
- THEN all workspace crates resolve without broken path dependencies and zero duplicate `kiln-core` or dead UCAN proof trees remain

### Requirement: Downstream crates depend directly on narrow split cores instead of onix-kiln-core

r[kiln.arch.split_core_migration] Downstream workspace crates (`kiln-fleet`, `kiln-implementer`, `kiln-web-service`, `kiln-cli`, `kiln-cairn-service`, `kiln-review-service`, `kiln-adapter-*`, etc.) MUST import directly from the narrow `#![no_std]` domain cores (`kiln-fleet-core`, `kiln-ci-core`, `kiln-impl-core`, `kiln-review-core`, `kiln-types`) rather than depending on the monolithic `onix-kiln-core` re-export facade.

#### Scenario: Editing kiln-ci-core does not trigger rebuild of kiln-fleet or kiln-adapter-herdr

r[kiln.arch.split_core_migration.scenario]
- GIVEN all workspace crates migrated off `onix-kiln-core` onto their exact domain split cores
- WHEN a change is made solely to `crates/kiln-ci-core`
- THEN `cargo check -p kiln-fleet` does not recompile `kiln-ci-core` or `onix-kiln-core`, and `cargo tree` shows zero unintended dependency edges between `kiln-fleet` and `kiln-ci-core`

### Requirement: Runtime and CLI tools resolve paths portably without hardcoded user home directories

r[kiln.build.portable_paths] `crates/kiln-web-service/src/pulse/mod.rs` (`DEFAULT_DEPLOY_RECEIPT_FALLBACK`, `DEFAULT_LATTICE_BIN_FALLBACK`, `DEFAULT_WORKFLOWS_DIR_FALLBACK`) and `crates/kiln-cli/src/ops_tools/` (`worktree_gc.rs`, `hot_ship.rs`, `deploy_scripts.rs`) MUST NOT hardcode `/home/brittonr/...` paths, resolving runtime directories and binaries via XDG state/config directories, explicit CLI flags/environment variables, `PATH`, and repository-root discovery.

#### Scenario: Pulse and ops_tools resolve cleanly under a non-brittonr user account

r[kiln.build.portable_paths.scenario]
- GIVEN a service or CLI invocation running under an unprivileged user account with `XDG_STATE_HOME` and `PATH` configured and zero `/home/brittonr` directories present
- WHEN `pulse` telemetry collection and `kiln-cli` ops tools resolve receipt directories, `lattice` binary, workflows directory, and worktree roots
- THEN resolution succeeds via XDG/env/`PATH`/workspace discovery without referencing `/home/brittonr`

### Requirement: Modular flake.nix caches shared Rust artifacts and integrates Lattice build gates

r[kiln.build.modular_flake_cache] `flake.nix` MUST be decomposed into focused Nix modules (`nix/*.nix`) sharing compiled `cargoArtifacts` dependency derivations across packages and checks, eliminating redundant cold `buildRustPackage` dependency compilations while orchestrating verification waves through Lattice workflows (`workflows/kiln-wave-gate.ncl`, `workflows/kiln-factory-loop.ncl`).

#### Scenario: Incremental check or package build reuses shared cargoArtifacts

r[kiln.build.modular_flake_cache.scenario]
- GIVEN a modularized `flake.nix` importing `nix/*.nix` with a pre-built shared `cargoArtifacts` derivation
- WHEN a single workspace binary or check (`kiln-web-service`, `kiln-fleet`, or `clippy`) rebuilds after a leaf crate edit
- THEN Nix reuses the cached third-party and core `cargoArtifacts` store path instead of recompiling the full dependency closure from scratch
