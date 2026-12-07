# Real-Shell Chaos, Checked Cores, and Full Conformance Specification Delta

## Purpose

Close the remaining verification soundness gaps in Kiln by replacing `kiln-sim`'s self-referential differential backend with a real SQLite-backed `Implementer` + `Engine` backend, linking real runtime shells and merge/speculative trains into `verification/chaoscontrol/`, enforcing compile-time safety denies and `[workspace.metadata.octet]` coverage across all pure `#![no_std]` cores and `default-members`, and orchestrating reproducible control-plane/CI benchmarks through a typed Lattice workflow (`workflows/kiln-100x-verify.ncl`).

## ADDED Requirements

### Requirement: Differential verification executes against real SQLite Implementer and Engine shells

r[kiln.assurance.diff_real_sqlite_backend] `crates/kiln-sim/src/diff.rs` MUST execute its differential shadow backend against real SQLite-backed `kiln_implementer::Implementer` and `kiln_web_service::engine::Engine` instances rather than a JSON-roundtripped in-memory `SimWorld`, comparing normalized state and observations through `differential-execution-core`.

#### Scenario: Seeded claim, finalizer, and gate mutations match between SimWorld and SQLite Implementer plus Engine

r[kiln.assurance.diff_real_sqlite_backend.scenario]
- GIVEN a seeded `SimConfig` workload containing claim grants, `touched` updates, expirations, finalizer clearings, and workflow gate transitions
- WHEN `run_differential_parity` executes Backend A (`SimWorld`) and Backend B (SQLite-backed `Implementer` + `Engine`)
- THEN `differential-execution-core::compare_pairwise` yields `ComparisonVerdict::Agreement` with matching canonical final state digests, and any injected SQLite state divergence triggers `ComparisonVerdict::Divergence`

### Requirement: ChaosControl links real runtime shells, speculative_train, merge_train, and jobrunner

r[kiln.assurance.chaoscontrol_real_shells] `verification/chaoscontrol/` MUST link real runtime shells (`kiln-implementer`, `kiln-web-service` `jobrunner`) together with `kiln_ci_core::speculative_train` and `kiln_review_core::merge_train` under deterministic VMM chaos schedules, resolving any upstream `OnixResearch/aspen`, `OnixResearch/lattice`, or `chaoscontrol` defects upstream under the Cross-Repo Rising-Tide Mandate.

#### Scenario: Crash and partition injection across real shells preserves train and claim safety

r[kiln.assurance.chaoscontrol_real_shells.scenario]
- GIVEN a deterministic multi-seed ChaosControl campaign driving `Implementer` SQLite WAL, `jobrunner`, `speculative_train`, and `merge_train` alongside Aspen/Molten coordination checks
- WHEN ChaosControl injects abrupt crash/recovery, speculative batch conflict ejection, and clock-skew faults
- THEN all `ALWAYS` safety invariants hold, `SOMETIMES` recovery/ejection paths trigger across seeds, and any failing seed replays identically

### Requirement: Pure no_std cores and default-members enforce Octet and compile-time safety denies

r[kiln.assurance.core_safety_denies] `crates/kiln-ci-core`, `crates/kiln-review-core`, `crates/kiln-impl-core`, and `crates/kiln-fleet-core` MUST deny `clippy::wildcard_enum_match_arm`, `clippy::arithmetic_side_effects`, and `clippy::cast_possible_truncation` at crate level, `crates/kiln-conformance/tests/repo_invariants.rs` MUST enforce them, and `[workspace.metadata.octet].default_scope` in `Cargo.toml` MUST cover all workspace `default-members`.

#### Scenario: Conformance and Octet checks reject wildcard match, unchecked arithmetic, or uncovered default-members

r[kiln.assurance.core_safety_denies.scenario]
- GIVEN the workspace `Cargo.toml` and the four pure `#![no_std]` cores (`kiln-ci-core`, `kiln-review-core`, `kiln-impl-core`, `kiln-fleet-core`)
- WHEN `cargo octet check` and `cargo test -p kiln-conformance --test repo_invariants` run
- THEN all `default-members` pass Octet checking and `foundational_crates_keep_compile_time_safety_denies` fails closed if any of the four cores drops a required deny lint

### Requirement: Reproducible benchmarks measure control-plane and CI throughput via Lattice workflow

r[kiln.assurance.control_plane_benchmarks] `benchmarks/` MUST provide reproducible Rust/Nushell/Nickel benchmarks (zero Python or POSIX) measuring claim/`touched` ops/sec, log-chunk ingest, SSE fanout, and affected-slice CI, orchestrated by the typed Lattice workflow `workflows/kiln-100x-verify.ncl` and covering Aspen/Molten distributed execution.

#### Scenario: Lattice verification workflow runs benchmarks and full conformance without Python or POSIX

r[kiln.assurance.control_plane_benchmarks.scenario]
- GIVEN `workflows/kiln-100x-verify.ncl` imported via `lattice import` and benchmark suites under `benchmarks/`
- WHEN the workflow executes its verification and benchmark DAG nodes
- THEN all conformance, ChaosControl, Octet, and benchmark nodes emit deterministic structured JSON/Nickel receipts with zero Python or POSIX dependencies
