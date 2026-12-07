# Design: Real-Shell Chaos, Checked Cores, and Full Conformance Benchmarks

## Context

`kiln-sim/src/diff.rs` already integrates `differential-execution-core` (`admit_case`, `admit_independent_backends`, `compare_pairwise`, `validate_replay`), but `run_shadow_backend` currently only re-executes the in-memory `SimWorld` through a JSON roundtrip (`ADAPTER_SHADOW_ID = b"kiln-sim.adapter.json-roundtrip.v1"`). Similarly, `verification/chaoscontrol/Cargo.toml` links `kiln-sim`, `kiln-core`, and `kiln-fleet-core`, leaving SQLite WAL persistence in `kiln-implementer::Implementer`, `kiln-web-service::engine::Engine` / `jobrunner`, and `speculative_train` / `merge_train` outside the VMM chaos loop.

## Goals and Non-Goals

- **Goals**:
  - Prove semantic equivalence between `SimWorld` and real SQLite-backed `Implementer` + `Engine` execution via `differential-execution-core`.
  - Exercise real runtime shells (`Implementer`, `jobrunner`, `speculative_train`, `merge_train`) inside `verification/chaoscontrol/` under deterministic crash/partition/clock faults.
  - Eliminate silent integer wrap/truncation and wildcard enum catch-all regressions in the 4 remaining pure `#![no_std]` cores (`kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`) and align `[workspace.metadata.octet].default_scope` with `default-members`.
  - Orchestrate all verification and `benchmarks/` throughput/latency suites via typed Lattice workflow `workflows/kiln-100x-verify.ncl`, backed by Aspen/Molten distributed dispatch and zero Python/POSIX tooling.
- **Non-Goals**:
  - Allowing `#[allow(clippy::wildcard_enum_match_arm)]` or `#[allow(clippy::arithmetic_side_effects)]` escapes in production modules of the 4 pure `#![no_std]` cores.
  - Using wall-clock-unstable non-deterministic sleep loops inside `verification/chaoscontrol/`.

## Decisions

### Decision: Real SQLite-Backed Implementer + Engine Differential Driver

`crates/kiln-sim/src/diff.rs` introduces a real SQLite-backed shadow driver (`ADAPTER_SQLITE_SHELL_ID`) that opens an ephemeral SQLite WAL store, instantiates `kiln_implementer::Implementer` and `kiln_web_service::engine::Engine`, translates each seeded `SimConfig` workload step into real SQLite-persisted claim, `touched`, finalizer, watch, and workflow-gate mutations, and normalizes resulting state + digests into `differential-execution-core` observations. Any divergence between `SimWorld` and SQLite `Implementer` + `Engine` fails `run_differential_parity` with an exact `MismatchPath`.

### Decision: Real-Shell ChaosControl Coverage

`verification/chaoscontrol/` links `kiln-implementer`, `kiln-ci-core` (`speculative_train`), `kiln-review-core` (`merge_train`), and the `jobrunner` execution shell behind deterministic entropy (`ChaosEntropy`: `SeededEntropy` offline / `VmGuidedEntropy` in KVM). New chaos modules assert safety across SQLite WAL power loss, `speculative_train` batch bisection/ejection, `merge_train` green-freshness invalidation, and Aspen/Molten cross-host coordination failover.

### Decision: Compile-Time Safety Denies & Octet Scope Parity

All 4 missing pure `#![no_std]` cores (`crates/kiln-ci-core/src/lib.rs`, `crates/kiln-review-core/src/lib.rs`, `crates/kiln-impl-core/src/lib.rs`, `crates/kiln-fleet-core/src/lib.rs`) adopt crate-level `#![deny(clippy::wildcard_enum_match_arm, clippy::arithmetic_side_effects, clippy::cast_possible_truncation)]`, enforced by `crates/kiln-conformance/tests/repo_invariants.rs::foundational_crates_keep_compile_time_safety_denies`. `[workspace.metadata.octet].default_scope` in `Cargo.toml` is expanded to match `default-members` so `cargo octet check` covers the full default workspace tier.

### Decision: Lattice-Orchestrated Control-Plane & CI Benchmarks

`benchmarks/` houses deterministic Rust/Nushell/Nickel benchmarks for:
1. Claim + `touched` ops/sec (SQLite WAL + Molten coordination backend);
2. Streaming log-chunk ingest throughput and bounded-ring backpressure;
3. SSE fanout latency across concurrent subscribers;
4. Affected-slice CI discovery and DAG scheduling throughput (`kiln-build-graph` + `kiln-ci-core::ci_scheduler`).

`workflows/kiln-100x-verify.ncl` orchestrates conformance, Octet, ChaosControl, differential parity, Aspen/Molten distributed smoke checks, and benchmark regression checks using Lattice's Nickel workflow contract and pure Nushell/Rust runners. Under the Cross-Repo Rising-Tide Mandate, any upstream issue in `OnixResearch/aspen`, `OnixResearch/lattice`, or `chaoscontrol` is fixed upstream with regression tests.

## Risks / Trade-offs

- **Strict Clippy Arithmetic & Truncation Denies**: Enabling `arithmetic_side_effects` and `cast_possible_truncation` across large `#![no_std]` cores (`kiln-ci-core`, `kiln-review-core`) requires auditing existing `+`/`-`/`as` sites and converting them to `checked_*` / `saturating_*` / `try_from` helpers rather than local `#[allow]`.
- **Benchmark Noise**: Throughput/latency numbers vary by host hardware; `workflows/kiln-100x-verify.ncl` pins repeatable workload sizes and records Nickel contract assertions (`benchmarks/artifact-readiness/contract.ncl` pattern) plus machine-readable JSON summaries without wall-clock flakiness.

## Verification Strategy

- `cargo test -p kiln-sim --locked` proving `run_differential_parity` passes against the real SQLite `Implementer` + `Engine` backend and `detect_synthetic_divergence` still fails closed.
- `cargo test --manifest-path verification/chaoscontrol/Cargo.toml --locked` and `kiln-chaos-guest` offline multi-seed campaign.
- `cargo clippy --workspace --all-targets --locked`, `cargo octet check`, and `cargo test -p kiln-conformance --locked`.
- `nickel typecheck workflows/kiln-100x-verify.ncl` and `lattice import workflows/kiln-100x-verify.ncl`.
