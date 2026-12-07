# Real-Shell Chaos, Checked Cores, and Full Conformance Benchmarks

## Why

Kiln's verification stack still has three critical soundness gaps:
1. `crates/kiln-sim/src/diff.rs` currently compares `SimWorld` against a self-referential JSON-roundtrip shadow re-execution (`ADAPTER_SHADOW_ID = "kiln-sim.adapter.json-roundtrip.v1"`) rather than a real SQLite-backed `Implementer` (`crates/kiln-implementer`) + `Engine` (`crates/kiln-web-service/src/engine`) differential backend.
2. `verification/chaoscontrol/` exercises pure core models but does not yet link the live runtime shells (`kiln-implementer`, `kiln-web-service/src/jobrunner`) together with `kiln_ci_core::speculative_train` and `kiln_review_core::merge_train` under deterministic VMM fault injection.
3. Four pure `#![no_std]` core crates (`crates/kiln-ci-core`, `crates/kiln-review-core`, `crates/kiln-impl-core`, `crates/kiln-fleet-core`) are not yet enforced in `crates/kiln-conformance/tests/repo_invariants.rs::foundational_crates_keep_compile_time_safety_denies` with `clippy::wildcard_enum_match_arm`, `clippy::arithmetic_side_effects`, and `clippy::cast_possible_truncation`, `[workspace.metadata.octet].default_scope` omits crates from `default-members`, and `benchmarks/` lacks control-plane and CI throughput/latency suites orchestrated by Lattice.

## What Changes

- **Real SQLite Differential Backend (`crates/kiln-sim/src/diff.rs`)**: Replace the self-referential JSON-roundtrip shadow backend with a real SQLite-backed `Implementer` + `Engine` differential backend checked through `differential-execution-core` (`admit_independent_backends`, `compare_pairwise`, `validate_replay`), while also qualifying Aspen/Molten distributed state parity where applicable.
- **Real-Shell ChaosControl Integration (`verification/chaoscontrol/`)**: Link real runtime shells (`kiln-implementer`, `kiln-web-service` `jobrunner`) alongside `kiln_ci_core::speculative_train` and `kiln_review_core::merge_train` into `verification/chaoscontrol/` for deterministic single-vCPU KVM chaos verification across crash, partition, clock-skew, and merge-train ejection schedules.
- **Full Octet & Compile-Time Safety Denies**: Add `clippy::wildcard_enum_match_arm`, `clippy::arithmetic_side_effects`, and `clippy::cast_possible_truncation` denies to `crates/kiln-ci-core/src/lib.rs`, `crates/kiln-review-core/src/lib.rs`, `crates/kiln-impl-core/src/lib.rs`, and `crates/kiln-fleet-core/src/lib.rs`, enforce them in `crates/kiln-conformance/tests/repo_invariants.rs`, and expand `[workspace.metadata.octet].default_scope` in `Cargo.toml` to cover all workspace `default-members`.
- **Reproducible Control-Plane & CI Benchmarks (`benchmarks/` + `workflows/kiln-100x-verify.ncl`)**: Add reproducible throughput and tail-latency benchmarks under `benchmarks/` measuring claim/`touched` ops/sec, log-chunk ingest, SSE fanout, and affected-slice CI, orchestrated by the typed Lattice workflow `workflows/kiln-100x-verify.ncl` (pure Rust, Nushell, Nickel, and Nix; zero Python or POSIX) with multi-host distributed dispatch verified over Aspen/Molten.
- **Cross-Repo Rising-Tide Mandate**: If real-shell ChaosControl, differential execution, or `workflows/kiln-100x-verify.ncl` exposes an upstream bug or missing primitive in `OnixResearch/aspen`, `OnixResearch/lattice`, or `brittonr/chaoscontrol`, fix it upstream with regression tests rather than working around it in Kiln.

## Impact

- Crates & Verification: `crates/kiln-sim/src/diff.rs`, `crates/kiln-implementer`, `crates/kiln-web-service`, `verification/chaoscontrol/`, `crates/kiln-ci-core`, `crates/kiln-review-core`, `crates/kiln-impl-core`, `crates/kiln-fleet-core`, `crates/kiln-conformance/tests/repo_invariants.rs`, `Cargo.toml`.
- Benchmarks & Workflows: `benchmarks/`, `workflows/kiln-100x-verify.ncl`.
- Upstream Coordination: `OnixResearch/aspen`, `OnixResearch/lattice`, and `brittonr/chaoscontrol` under the Cross-Repo Rising-Tide Mandate.
